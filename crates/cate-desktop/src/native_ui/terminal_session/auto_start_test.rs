use super::*;

mod phase2_panel_host;
use cate_client::ReconnectState;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{Batch, ClientId, DockId, Operation, Panel, PanelKind, PlacementTarget, WindowId};
use cate_protocol::ClientDeclaration;
use cate_test_support::TestRun;
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Stdio};
use tokio::{
    process::{Child, Command},
    time::timeout,
};

struct Fresh {
    fixture: TestRun,
    child: Child,
    client: LocalReconnectSession,
    panel: PanelId,
}

/// A fresh trusted workspace with one new terminal panel, its runtime given
/// a fixture shell or (`shell: false`) none.
async fn fresh(shell: bool) -> Fresh {
    fresh_with(shell.then_some("printf 'fresh-shell-ready\\n'; exec /bin/cat")).await
}

/// As [`fresh`], with the fixture shell running `script`.
async fn fresh_with(script: Option<&str>) -> Fresh {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let home = fixture.root().join("h");
    fs::create_dir(&home).unwrap();
    let data = DataPaths::new(&fixture.root().join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject the current fixture engine");
    // The open file limit macOS gives an app it starts.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "ulimit -S -n 256; exec \"$0\" \"$@\""])
        .arg(engine)
        .arg("serve")
        .arg(paths.workspace())
        .arg("--data-root")
        .arg(&data.root);
    if let Some(script) = script {
        command
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(&home)
            .args(["--shell-arg", "-c", "--shell-arg", script]);
    }
    let child = command
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let mut client = LocalReconnectSession::new(
        cate_desktop::LocalDocumentSession::new(ClientId::new("fresh-terminal").unwrap()),
        paths.socket(),
        ClientDeclaration {
            public_key: vec![22],
            name: "desktop fresh terminal fixture".into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    while !matches!(client.state(), ReconnectState::Live { .. }) {
        if client.session().core().state() == DocumentConnectionState::Live
            && client
                .session()
                .trust()
                .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
        {
            client.decide_trust(true).unwrap();
        }
        client.step().await.unwrap();
    }

    let panel = PanelId::new("fresh-terminal").unwrap();
    client
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "Terminal".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    Fresh {
        fixture,
        child,
        client,
        panel,
    }
}

impl Fresh {
    async fn step(&mut self, refresh: &mut tokio::time::Interval) {
        tokio::select! {
            step = self.client.step() => { step.unwrap(); }
            _ = refresh.tick() => TerminalViews::refresh(&mut self.client),
        }
    }

    async fn stop(mut self) {
        drop(self.client);
        kill_process(
            Pid::from_raw(self.child.id().unwrap() as i32).unwrap(),
            Signal::TERM,
        )
        .unwrap();
        assert!(self.child.wait().await.unwrap().success());
    }
}

/// A terminal created in a fresh workspace starts its shell on its own,
/// driven the way the desktop worker drives it, and accepts input.
#[tokio::test]
async fn desktop_fresh_workspace_terminal_auto_starts_and_accepts_input() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh(true).await;
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let mut typed = false;
        let mut saw_starting = false;
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
            }
            views.reconcile(&mut fresh.client, &wanted);
            if let Some(pane) = views.panes().get(&fresh.panel)
                && pane.awaits_start()
            {
                assert!(pane.session.terminal.is_none());
                assert!(pane.frame.is_none());
                assert!(!views.views.contains_key(&fresh.panel));
                saw_starting = true;
            }
            let notice = views.auto_start(&mut fresh.client, &wanted, &[]);
            assert_eq!(notice, None, "auto start reported a notice");
            if let Some(pane) = views.panes().get(&fresh.panel)
                && let Some(frame) = &pane.frame
                && pane.writable
            {
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                if text.contains("fresh-input-echo") {
                    break;
                }
                if !typed && text.contains("fresh-shell-ready") {
                    fresh
                        .client
                        .terminal_input(frame.cursor.terminal, b"fresh-input-echo\n".to_vec())
                        .unwrap();
                    typed = true;
                }
            }
            fresh.step(&mut refresh).await;
        }
        assert!(saw_starting, "the view skipped the unstarted projection");
        fresh.stop().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn workspace_scrollback_changes_reach_the_same_live_desktop_terminal() {
    let [initial, expanded, shrunk] = workspace_scrollback_history_limits().await;
    assert!(initial > shrunk);
    assert!(expanded >= initial);
    assert_eq!(shrunk, 500);
}

#[tokio::test]
async fn workspace_scrollback_keeps_the_exact_configured_history_limits() {
    assert_eq!(
        workspace_scrollback_history_limits().await,
        [2000, 10_000, 500]
    );
}

async fn workspace_scrollback_history_limits() -> [u16; 3] {
    use cate_protocol::runtime_rpc::{WorkspaceSettingChange, WorkspaceSettingsFeed};
    use serde_json::json;

    async fn change_limit(fresh: &mut Fresh, limit: u16) {
        let value = json!(limit);
        assert!(fresh.client.set_workspace_setting(&WorkspaceSettingChange {
            key: "terminalScrollback".into(),
            value: value.clone(),
        }));
        loop {
            if let Some((reply, _)) = fresh.client.take_workspace_settings_reply() {
                let WorkspaceSettingsFeed::Change { patch, .. } = reply.unwrap() else {
                    panic!("a new limit must return a settings change");
                };
                assert_eq!(patch["terminalScrollback"], value);
                break;
            }
            fresh.client.step().await.unwrap();
        }
    }

    async fn visible_frame(
        fresh: &mut Fresh,
        views: &mut TerminalViews,
        refresh: &mut tokio::time::Interval,
        marker: &str,
        history_lines: Option<u16>,
    ) -> Arc<Frame> {
        let wanted = [fresh.panel.clone()];
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            if let Some(pane) = views.panes().get(&fresh.panel)
                && pane.writable
                && let Some(frame) = &pane.frame
                && history_lines.is_none_or(|limit| frame.metadata.history_lines == limit)
            {
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                if text.contains(marker) {
                    return Arc::clone(frame);
                }
            }
            fresh.step(refresh).await;
        }
    }

    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh_with(Some(
            "i=0; while [ \"$i\" -lt 2100 ]; do printf 'initial\\n'; i=$((i + 1)); done; \
             printf 'first-history-ready\\n'; read -r _; \
             i=0; while [ \"$i\" -lt 10100 ]; do printf 'expanded\\n'; i=$((i + 1)); done; \
             printf 'second-history-ready\\n'; exec /bin/cat",
        ))
        .await;
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let first = visible_frame(
            &mut fresh,
            &mut views,
            &mut refresh,
            "first-history-ready",
            None,
        )
        .await;
        let terminal = first.cursor.terminal;
        let attachment = views.views[&fresh.panel].id;

        change_limit(&mut fresh, 10_000).await;
        fresh
            .client
            .terminal_input(terminal, b"continue\n".to_vec())
            .unwrap();
        let expanded = visible_frame(
            &mut fresh,
            &mut views,
            &mut refresh,
            "second-history-ready",
            None,
        )
        .await;
        assert_eq!(expanded.cursor.terminal, terminal);
        assert_eq!(views.views[&fresh.panel].id, attachment);

        change_limit(&mut fresh, 500).await;
        let shrunk = visible_frame(
            &mut fresh,
            &mut views,
            &mut refresh,
            "second-history-ready",
            Some(500),
        )
        .await;
        assert_eq!(shrunk.cursor.terminal, terminal);
        assert_eq!(views.views[&fresh.panel].id, attachment);
        assert_eq!(shrunk.size, first.size);
        assert_eq!(shrunk.cells, expanded.cells);
        fresh.stop().await;
        [
            first.metadata.history_lines,
            expanded.metadata.history_lines,
            shrunk.metadata.history_lines,
        ]
    })
    .await
    .expect("the native terminal did not settle with its workspace scrollback limit")
}

#[tokio::test]
async fn desktop_terminal_drop_imports_an_external_file_into_the_destination_workspace() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh(true).await;
        let root = fresh.fixture.root().canonicalize().unwrap();
        let source_folder = root.join("source");
        fs::create_dir(&source_folder).unwrap();
        let source = source_folder.join("drop with space.txt");
        let contents = b"terminal drop fixture\n";
        fs::write(&source, contents).unwrap();

        let destination_root = root.join("p");
        let pasted = crate::native_ui::terminal_paths::import_for_paste(
            &mut fresh.client,
            destination_root.to_str(),
            vec![source.clone()],
        )
        .await
        .unwrap();
        let destination = destination_root.join(".cate/tmp/drop with space.txt");
        assert_eq!(pasted, format!("'{}'", destination.display()));
        assert_eq!(fs::read(destination).unwrap(), contents);
        assert_eq!(fs::read(source).unwrap(), contents);
        fresh.stop().await;
    })
    .await
    .unwrap();
}

/// Every terminal a workspace can hold runs and is shown at the same time,
/// and each of them takes input.
#[tokio::test]
async fn desktop_shows_sixty_four_running_terminals_at_once() {
    const COUNT: usize = 64;
    timeout(Duration::from_secs(120), async {
        let mut fresh = fresh(true).await;
        let mut wanted = vec![fresh.panel.clone()];
        for index in 1..COUNT {
            let id = PanelId::new(format!("terminal-{index}")).unwrap();
            fresh
                .client
                .submit(Batch {
                    operations: vec![Operation::CreatePanel {
                        id: id.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "Terminal".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::Tab {
                            stack: DockId::new("main").unwrap(),
                            index,
                        },
                    }],
                    discard: Default::default(),
                })
                .unwrap();
            wanted.push(id);
        }
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let mut typed = std::collections::BTreeSet::new();
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
            }
            while fresh.client.take_terminal_result().is_some() {}
            views.reconcile(&mut fresh.client, &wanted);
            views.auto_start(&mut fresh.client, &wanted, &[]);
            let mut answered = 0;
            for (index, panel) in wanted.iter().enumerate() {
                let Some(pane) = views.panes().get(panel) else {
                    continue;
                };
                assert!(!pane.failed, "terminal {index} failed");
                let Some(frame) = pane.frame.as_ref().filter(|_| pane.writable) else {
                    continue;
                };
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                let echo = format!("echo-{index}-end");
                if text.contains(&echo) {
                    answered += 1;
                } else if text.contains("fresh-shell-ready")
                    && !typed.contains(&index)
                    && fresh
                        .client
                        .terminal_input(frame.cursor.terminal, format!("{echo}\n").into_bytes())
                        .is_ok()
                {
                    typed.insert(index);
                }
            }
            if answered == COUNT {
                break;
            }
            fresh.step(&mut refresh).await;
        }
        fresh.stop().await;
    })
    .await
    .expect("sixty-four terminals did not all run and show their output");
}

/// A runtime without a shell answers the start with an error: the terminal
/// shows that it failed (with Retry) instead of "Starting terminal…", the
/// client does not retry on its own, and the failed launch does not hold the
/// runtime's single terminal action slot.
#[tokio::test]
async fn desktop_failed_auto_start_shows_the_failure_and_frees_the_action_slot() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh(false).await;
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let mut failures = 0;
        let mut settled = 0;
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(
                    result.result.is_err(),
                    "a runtime without a shell started one"
                );
                assert!(views.launch_failed(&mut fresh.client, &result));
                failures += 1;
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            if let Some(pane) = views.panes().get(&fresh.panel)
                && pane.start_failed()
            {
                assert!(!pane.awaits_start());
                assert_eq!(fresh.client.session().terminal_sessions().recovery(), None);
                // Keep stepping: the failed start must stay failed, not loop.
                settled += 1;
                if settled == 8 {
                    break;
                }
            }
            fresh.step(&mut refresh).await;
        }
        assert_eq!(failures, 1);
        // Retry starts the shell again (directly, or through auto start once
        // a catalog refresh in flight settles): no recovery holds the slot.
        let session = views.panes()[&fresh.panel].session.id.clone();
        views
            .start(&mut fresh.client, &wanted, session.clone())
            .unwrap();
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert_eq!(result.session, session);
                assert!(views.launch_failed(&mut fresh.client, &result));
                break;
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            fresh.step(&mut refresh).await;
        }
        fresh.stop().await;
    })
    .await
    .unwrap();
}

/// A shell launched after the theme palette is set answers an OSC 11
/// background query with the theme's background, not the xterm default.
#[tokio::test]
async fn desktop_launch_answers_color_queries_with_the_theme_palette() {
    timeout(Duration::from_secs(20), async {
        // Raw mode so the 24-byte reply reaches dd unechoed; dd strips the
        // ESC/BEL framing so the reply shows as text.
        let mut fresh = fresh_with(Some(
            "/bin/stty raw -echo; printf '\\033]11;?\\007'; \
             /bin/dd bs=1 count=24 2>/dev/null | /usr/bin/tr -d '\\033\\007'; \
             printf '\\r\\nqueried\\r\\n'; exec /bin/cat",
        ))
        .await;
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut palette = default_palette();
        palette.background = [0x12, 0x34, 0x56];
        views.set_launch_palette(palette);
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            if let Some(pane) = views.panes().get(&fresh.panel)
                && let Some(frame) = &pane.frame
            {
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                if text.contains("queried") {
                    assert!(text.contains("]11;rgb:1212/3434/5656"), "reply: {text}");
                    break;
                }
            }
            fresh.step(&mut refresh).await;
        }
        fresh.stop().await;
    })
    .await
    .unwrap();
}

/// A theme change reaches a running shell: its next OSC 11 query answers the
/// new background, sent before the input that triggers the query.
#[tokio::test]
async fn theme_change_updates_color_query_answers_in_a_running_shell() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh_with(Some(
            "/bin/stty raw -echo; printf 'palette-ready\\r\\n'; \
             /bin/dd bs=1 count=1 >/dev/null 2>&1; printf '\\033]11;?\\007'; \
             /bin/dd bs=1 count=24 2>/dev/null | /usr/bin/tr -d '\\033\\007'; \
             printf '\\r\\nqueried\\r\\n'; exec /bin/cat",
        ))
        .await;
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut palette = default_palette();
        palette.background = [0x12, 0x34, 0x56];
        views.set_launch_palette(palette.clone());
        palette.background = [0x65, 0x43, 0x21];
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let mut changed = false;
        let mut sent = false;
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            if let Some(pane) = views.panes().get(&fresh.panel)
                && let Some(frame) = &pane.frame
            {
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                if text.contains("queried") {
                    assert!(text.contains("]11;rgb:6565/4343/2121"), "reply: {text}");
                    break;
                }
                if text.contains("palette-ready") && !changed {
                    views.set_launch_palette(palette.clone());
                    changed = true;
                }
            }
            // The palette intent is queued; input queued after it follows it.
            if changed && !sent && views.views[&fresh.panel].palette.as_ref() == Some(&palette) {
                let terminal = views.views[&fresh.panel].terminal;
                fresh
                    .client
                    .terminal_input(terminal, b"x".to_vec())
                    .unwrap();
                sent = true;
            }
            fresh.step(&mut refresh).await;
        }
        fresh.stop().await;
    })
    .await
    .unwrap();
}

impl Fresh {
    /// Closes the terminal as the desktop's Close Panel does (`discard` is
    /// the person's "Close" answer to what the runtime reports) and waits for the runtime's verdict:
    /// true when the panel is gone, false when the close was refused.
    async fn close(
        &mut self,
        discard: bool,
        views: &mut TerminalViews,
        refresh: &mut tokio::time::Interval,
    ) -> bool {
        let blockers = match discard {
            true => self
                .client
                .prepare_close(vec![self.panel.clone()])
                .await
                .unwrap(),
            false => Vec::new(),
        };
        let edit = self
            .client
            .submit_held(Batch {
                operations: vec![Operation::RemovePanel {
                    id: self.panel.clone(),
                }],
                discard: blockers
                    .into_iter()
                    .map(|blocker| (blocker.panel, cate_model::Discard::Work(blocker.stamp)))
                    .collect(),
            })
            .unwrap();
        self.closed(edit, views, refresh).await
    }

    /// Waits for the runtime's verdict on close `edit`: true when the panel
    /// is gone, false when the close was refused.
    async fn closed(
        &mut self,
        edit: cate_client::LocalEditId,
        views: &mut TerminalViews,
        refresh: &mut tokio::time::Interval,
    ) -> bool {
        let wanted = [self.panel.clone()];
        loop {
            let _ = self.client.take_terminal_action_result();
            views.reconcile(&mut self.client, &wanted);
            let projection = self.client.session().core().projection().unwrap();
            let pending = projection.pending().find(|pending| pending.id == edit);
            if pending.is_some_and(|pending| pending.issue.is_some()) {
                // As the worker settles a refused layout edit.
                self.client.withdraw(edit).unwrap();
                return false;
            }
            if pending.is_none() {
                return !projection
                    .confirmed()
                    .document
                    .panels
                    .contains_key(&self.panel);
            }
            self.step(refresh).await;
        }
    }
}

/// Command-W right after a terminal is created (its shell still starting,
/// or just at its prompt) closes it at once, as legacy did: no question and
/// no discard.
#[tokio::test]
async fn desktop_closes_a_just_created_terminal_without_discard() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh(true).await;
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        // Close as soon as auto start has asked for the shell.
        loop {
            views.reconcile(&mut fresh.client, &wanted);
            let shown = views
                .panes()
                .get(&fresh.panel)
                .is_some_and(TerminalPane::awaits_start);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            if shown {
                break;
            }
            fresh.step(&mut refresh).await;
        }
        assert!(
            fresh.close(false, &mut views, &mut refresh).await,
            "the runtime refused to close a just-created terminal"
        );
        fresh.stop().await;
    })
    .await
    .unwrap();
}

/// A terminal running a program refuses a close without discard (the
/// desktop asks first, from the catalog's foreground program) and closes
/// with the person's discard.
#[tokio::test]
async fn desktop_closes_a_busy_terminal_only_with_discard() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh_with(Some("printf 'busy-shell-ready\\n'; exec /bin/sh -i")).await;
        let mut views = start_busy_terminal(&mut fresh).await;
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        assert!(
            !fresh.close(false, &mut views, &mut refresh).await,
            "a running program closed without discard"
        );
        assert!(
            fresh.close(true, &mut views, &mut refresh).await,
            "the person's discard did not close the busy terminal"
        );
        fresh.stop().await;
    })
    .await
    .unwrap();
}

async fn start_busy_terminal(fresh: &mut Fresh) -> TerminalViews {
    let wanted = [fresh.panel.clone()];
    let mut views = TerminalViews::default();
    let mut refresh = tokio::time::interval(Duration::from_millis(250));
    let mut typed = false;
    loop {
        if let Some(result) = fresh.client.take_terminal_action_result() {
            assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
        }
        views.reconcile(&mut fresh.client, &wanted);
        assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
        if let Some(pane) = views.panes().get(&fresh.panel)
            && let Some(frame) = &pane.frame
            && pane.writable
        {
            if pane.foreground.is_some() {
                return views;
            }
            let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
            if !typed && text.contains("busy-shell-ready") {
                fresh
                    .client
                    .terminal_input(frame.cursor.terminal, b"/bin/sleep 30\n".to_vec())
                    .unwrap();
                typed = true;
            }
        }
        fresh.step(&mut refresh).await;
    }
}

#[tokio::test]
async fn a_new_terminal_attachment_cannot_close_a_busy_process_before_observing_it() {
    use crate::native_ui::{canvas::terminal_close_asks, layout_session::editable_epoch};

    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh_with(Some("printf 'busy-shell-ready\\n'; exec /bin/sh -i")).await;
        let existing_views = start_busy_terminal(&mut fresh).await;
        let existing = &existing_views.panes()[&fresh.panel];
        assert!(terminal_close_asks(Some(existing)).is_some());
        let root = fresh.fixture.root();
        let paths = WorkspacePaths::new(&root.join("p"), &DataPaths::new(&root.join("d")).unwrap())
            .unwrap();
        let mut newcomer = LocalReconnectSession::new(
            cate_desktop::LocalDocumentSession::new(ClientId::new("closing-terminal").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![23],
                name: "Desktop close observer fixture".into(),
                features: vec![],
            },
        );
        newcomer.enable_trust().unwrap();
        while editable_epoch(&newcomer).is_none() {
            newcomer.step().await.unwrap();
        }
        let original = std::mem::replace(&mut fresh.client, newcomer);
        let mut closing_views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let wanted = [fresh.panel.clone()];
        closing_views.reconcile(&mut fresh.client, &wanted);
        assert!(closing_views.panes().get(&fresh.panel).is_none());
        assert!(terminal_close_asks(closing_views.panes().get(&fresh.panel)).is_none());
        assert!(
            !fresh.close(false, &mut closing_views, &mut refresh).await,
            "an unconfirmed close removed an unobserved busy terminal"
        );
        loop {
            closing_views.reconcile(&mut fresh.client, &wanted);
            if let Some(observed) = closing_views.panes().get(&fresh.panel)
                && terminal_close_asks(Some(observed)).and_then(|program| program.name.as_deref())
                    == Some("sleep")
            {
                assert_eq!(observed.session.id, existing.session.id);
                assert_eq!(observed.session.terminal, existing.session.terminal);
                break;
            }
            fresh.step(&mut refresh).await;
        }
        assert!(fresh.close(true, &mut closing_views, &mut refresh).await);
        drop(original);
        fresh.stop().await;
    })
    .await
    .unwrap();
}

/// A terminal whose shell failed to start closes on Command-W or Close Panel
/// without a question, as legacy does. Close removes it: the recoverable
/// close Close Panel used to send for it is refused (the runtime retains
/// only a finished process), so the panel stayed open
/// (`--desktop-shell` run-2cbaa96458016564, run-9137b95f89ec6f50).
#[tokio::test]
async fn desktop_closes_a_terminal_whose_launch_failed_without_discard() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh(false).await;
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        // Until the catalog lists it, a new terminal closes as unstarted.
        assert!(!crate::native_ui::canvas::terminal_closes_recoverably(None));
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(views.launch_failed(&mut fresh.client, &result));
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            if views
                .panes()
                .get(&fresh.panel)
                .is_some_and(TerminalPane::start_failed)
            {
                break;
            }
            fresh.step(&mut refresh).await;
        }
        let pane = &views.panes()[&fresh.panel];
        assert!(pane.foreground.is_none(), "a failed terminal asks first");
        assert!(!crate::native_ui::canvas::terminal_closes_recoverably(
            Some(pane)
        ));
        let recoverable = fresh
            .client
            .submit(Batch {
                operations: vec![Operation::CloseRecoverableTerminal {
                    id: fresh.panel.clone(),
                }],
                discard: Default::default(),
            })
            .unwrap();
        assert!(
            !fresh.closed(recoverable, &mut views, &mut refresh).await,
            "the runtime retained a terminal that never started"
        );
        assert!(
            fresh.close(false, &mut views, &mut refresh).await,
            "the runtime refused to close a terminal whose launch failed"
        );
        fresh.stop().await;
    })
    .await
    .unwrap();
}

/// A terminal whose launch failed stays failed while it is out of view and
/// when it scrolls back: it is not started again until Retry, as in legacy.
/// It used to start again each time it came back into view, showing "The
/// terminal could not start." again. Removing the panel forgets the failure.
#[tokio::test]
async fn desktop_failed_launch_out_of_view_is_not_started_again() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh(false).await;
        let shown = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let mut failures = 0;
        // Auto start asks for the shell, then the terminal leaves the view
        // before the runtime answers.
        while views.auto_started.is_empty() {
            views.reconcile(&mut fresh.client, &shown);
            assert_eq!(views.auto_start(&mut fresh.client, &shown, &[]), None);
            fresh.step(&mut refresh).await;
        }
        let mut hidden_steps = 0;
        while failures == 0 || hidden_steps < 8 {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(views.launch_failed(&mut fresh.client, &result));
                failures += 1;
            }
            views.reconcile(&mut fresh.client, &[]);
            assert_eq!(views.auto_start(&mut fresh.client, &[], &[]), None);
            hidden_steps += 1;
            fresh.step(&mut refresh).await;
        }
        // Back in view (twice): it shows the failure and launches nothing.
        for _ in 0..2 {
            let mut settled = 0;
            while settled < 8 {
                if let Some(result) = fresh.client.take_terminal_action_result() {
                    panic!("the failed terminal started again: {:?}", result.result);
                }
                views.reconcile(&mut fresh.client, &shown);
                assert_eq!(views.auto_start(&mut fresh.client, &shown, &[]), None);
                if let Some(pane) = views.panes().get(&fresh.panel) {
                    assert!(pane.start_failed(), "the failure was forgotten");
                    assert!(!pane.awaits_start());
                    settled += 1;
                }
                fresh.step(&mut refresh).await;
            }
            for _ in 0..4 {
                views.reconcile(&mut fresh.client, &[]);
                assert_eq!(views.auto_start(&mut fresh.client, &[], &[]), None);
                fresh.step(&mut refresh).await;
            }
        }
        assert_eq!(failures, 1);
        assert!(fresh.close(false, &mut views, &mut refresh).await);
        views.reconcile(&mut fresh.client, &[]);
        assert_eq!(views.auto_start(&mut fresh.client, &[], &[]), None);
        assert!(views.auto_started.is_empty() && views.failed_starts.is_empty());
        fresh.stop().await;
    })
    .await
    .unwrap();
}

/// Launching a second terminal keeps the first one mounted: its screen view
/// and pane stay while the launch is pending, so it does not blank, and a
/// close of its running program still asks first. A launch used to clear the
/// session catalog until the next refresh, which closed every screen view
/// and dropped every pane.
#[tokio::test]
async fn desktop_launch_keeps_other_terminals_mounted() {
    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh_with(Some("printf 'busy-shell-ready\\n'; exec /bin/sh -i")).await;
        let first = fresh.panel.clone();
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(250));
        let mut typed = false;
        // The first terminal runs a program the close would ask about.
        loop {
            let _ = fresh.client.take_terminal_action_result();
            views.reconcile(&mut fresh.client, std::slice::from_ref(&first));
            assert_eq!(
                views.auto_start(&mut fresh.client, std::slice::from_ref(&first), &[]),
                None
            );
            if let Some(pane) = views.panes().get(&first)
                && let Some(frame) = &pane.frame
                && pane.writable
            {
                if pane.foreground.is_some() {
                    break;
                }
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                if !typed && text.contains("busy-shell-ready") {
                    fresh
                        .client
                        .terminal_input(frame.cursor.terminal, b"/bin/sleep 30\n".to_vec())
                        .unwrap();
                    typed = true;
                }
            }
            fresh.step(&mut refresh).await;
        }
        let mut view = Some(views.views[&first].id);
        let second = PanelId::new("second-terminal").unwrap();
        fresh
            .client
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: second.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Tab {
                        stack: DockId::new("main").unwrap(),
                        index: 1,
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let wanted = [first.clone(), second.clone()];
        let mut launched = false;
        let mut dropped = 0;
        let mut remounted = 0;
        let mut unasked = 0;
        loop {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
                assert_eq!(result.session.panel, second);
                launched = true;
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            let pane = views.panes().get(&first);
            if pane.is_none_or(|pane| pane.frame.is_none()) {
                dropped += 1;
            }
            if crate::native_ui::canvas::terminal_close_asks(pane).is_none() {
                unasked += 1;
            }
            let mounted = views.views.get(&first).map(|mounted| mounted.id);
            if mounted != view {
                remounted += 1;
                view = mounted;
            }
            if launched
                && views
                    .panes()
                    .get(&second)
                    .is_some_and(|pane| pane.frame.is_some())
            {
                break;
            }
            fresh.step(&mut refresh).await;
        }
        assert_eq!(
            (dropped, remounted, unasked),
            (0, 0, 0),
            "the second launch dropped the first terminal (steps without a \
             frame, view changes, steps whose close would not ask)"
        );
        fresh.stop().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_native_terminal_pastes_the_local_path_and_the_imported_copy_into_a_live_pty() {
    use crate::native_ui::terminal_paths::{import_for_paste, shell_words};

    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh_with(Some(
            "mkdir terminal-cwd && cd terminal-cwd && /bin/stty raw -echo && printf 'paste-ready' && exec /bin/cat > captured",
        ))
        .await;
        let root = fresh.fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let local = workspace.join("local file.txt");
        fs::write(&local, b"local fixture").unwrap();
        let source_folder = root.join("another-workspace");
        fs::create_dir(&source_folder).unwrap();
        let source = source_folder.join("external file.txt");
        fs::write(&source, b"external fixture").unwrap();

        let local_text = shell_words([local.to_str().unwrap()]).unwrap();
        assert_eq!(local_text, format!("'{}'", local.display()));
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(25));
        let capture = workspace.join("terminal-cwd/captured");
        while !capture.is_file()
            || !views.panes().get(&fresh.panel).is_some_and(|pane| pane.writable)
        {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            fresh.step(&mut refresh).await;
        }

        let pane = &views.panes()[&fresh.panel];
        let cursor = pane.frame.as_ref().unwrap().cursor.clone();
        let input = TerminalInput::paste_text(local_text.clone()).unwrap();
        views.input(&mut fresh.client, &wanted, &fresh.panel, &cursor, input);
        let mut captured;
        loop {
            captured = fs::read(&capture).unwrap();
            if captured.len() >= local_text.len() {
                break;
            }
            fresh.step(&mut refresh).await;
        }
        assert_eq!(captured, local_text.as_bytes());
        assert!(!workspace.join(".cate/tmp/local file.txt").exists());

        let imported_text = import_for_paste(
            &mut fresh.client,
            workspace.to_str(),
            vec![source.clone()],
        )
        .await
        .unwrap();
        let copied = workspace.join(".cate/tmp/external file.txt");
        assert_eq!(imported_text, format!("'{}'", copied.display()));
        views.reconcile(&mut fresh.client, &wanted);
        let pane = &views.panes()[&fresh.panel];
        let cursor = pane.frame.as_ref().unwrap().cursor.clone();
        let input = TerminalInput::paste_text(imported_text.clone()).unwrap();
        views.input(&mut fresh.client, &wanted, &fresh.panel, &cursor, input);
        let expected = format!("{local_text}{imported_text}");
        loop {
            captured = fs::read(&capture).unwrap();
            if captured.len() >= expected.len() {
                break;
            }
            fresh.step(&mut refresh).await;
        }
        assert_eq!(captured, expected.as_bytes());
        assert_eq!(fs::read(copied).unwrap(), b"external fixture");
        assert_eq!(fs::read(source).unwrap(), b"external fixture");
        assert_eq!(fs::read(local).unwrap(), b"local fixture");
        fresh.stop().await;
    })
    .await
    .expect("native terminal drop paste deadline");
}

/// More keys than the connection takes at once, all typed on a screen that
/// has changed since.
#[tokio::test]
async fn keys_typed_faster_than_the_runtime_answers_all_arrive() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut fresh = fresh_with(Some(
            "/bin/stty raw && printf 'ready' && exec /bin/cat > captured",
        ))
        .await;
        let capture = fresh
            .fixture
            .root()
            .canonicalize()
            .unwrap()
            .join("p/captured");
        let wanted = [fresh.panel.clone()];
        let mut views = TerminalViews::default();
        let mut refresh = tokio::time::interval(Duration::from_millis(25));
        while !capture.is_file()
            || !views
                .panes()
                .get(&fresh.panel)
                .is_some_and(|pane| pane.writable)
        {
            if let Some(result) = fresh.client.take_terminal_action_result() {
                assert!(result.result.is_ok(), "launch failed: {:?}", result.result);
            }
            views.reconcile(&mut fresh.client, &wanted);
            assert_eq!(views.auto_start(&mut fresh.client, &wanted, &[]), None);
            fresh.step(&mut refresh).await;
        }
        let frame = views.panes()[&fresh.panel].frame.clone().unwrap();
        let mut seen = frame.cursor.clone();
        seen.revision = u64::MAX;
        let typed: String = ('a'..='z').cycle().take(100).collect();
        for key in typed.chars() {
            let input = TerminalInput::committed_text(&key.to_string()).unwrap();
            views.input(&mut fresh.client, &wanted, &fresh.panel, &seen, input);
        }
        while fs::read(&capture).unwrap().len() < typed.len() {
            while fresh.client.take_terminal_result().is_some() {}
            views.reconcile(&mut fresh.client, &wanted);
            fresh.step(&mut refresh).await;
        }
        assert_eq!(fs::read_to_string(&capture).unwrap(), typed);
        fresh.stop().await;
    })
    .await
    .expect("typing deadline");
}

#[tokio::test]
#[ignore = "gap: desktop-terminal-import-relative-path-misses-nested-cwd"]
async fn a_terminal_import_without_a_workspace_root_produces_a_path_usable_from_its_cwd() {
    use crate::native_ui::terminal_paths::import_for_paste;

    timeout(Duration::from_secs(20), async {
        let mut fresh = fresh(true).await;
        let root = fresh.fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let cwd = workspace.join("src");
        fs::create_dir(&cwd).unwrap();
        let source_root = root.join("another-workspace");
        fs::create_dir(&source_root).unwrap();
        let source = source_root.join("external.txt");
        fs::write(&source, b"external fixture").unwrap();

        let pasted = import_for_paste(&mut fresh.client, None, vec![source.clone()])
            .await
            .unwrap();
        let copy = workspace
            .join(".cate/tmp/external.txt")
            .canonicalize()
            .unwrap();
        assert_eq!(fs::read(&copy).unwrap(), b"external fixture");
        assert_eq!(fs::read(source).unwrap(), b"external fixture");
        let resolved = cwd.join(&pasted).canonicalize();
        fresh.stop().await;
        assert_eq!(
            resolved.ok(),
            Some(copy),
            "the pasted path {pasted:?} must name the imported copy from the shell's cwd"
        );
    })
    .await
    .expect("terminal file import deadline");
}
