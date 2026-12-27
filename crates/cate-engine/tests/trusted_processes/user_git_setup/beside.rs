//! What goes on in a workspace while its Git waits for the user's hook.
use super::{
    NOTES, Workspace, call,
    commits::install_hook,
    refused, run,
    worktree_merges::{HOOKED, Topic, commit, primary_state},
    worktrees::{checkout, open, request, shell_refused, summary, type_into_shell},
};
use crate::{ScreenPeer, screen_offer, session_catalog, terminal_command};
use cate_model::{PanelId, PanelKind, TextEdit};
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod,
    file_rpc::{self, FilePath, text},
    repository_rpc::{
        Branches, DiscardWorktree, FetchRemote, FetchRemoteRequest, MergeWorktree, StartWorktree,
        StartWorktreeRequest, Status, WorktreeBase, Worktrees,
    },
    screen_rpc::ScreenNext,
    terminal_rpc::{SessionState, TerminalAction, TerminalCommand},
    trust_rpc,
};
use std::{fs, path::Path, process::Command, time::Duration};
use tokio::time::{sleep, timeout};

/// Names its process and waits for the test.
const HELD: &str = "echo $$ > \"$HOME/held\"; while [ ! -e \"$HOME/go\" ]; do sleep 0.1; done";

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    timeout(Duration::from_secs(15), async {
        while !done() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

async fn hook_waits(workspace: &Workspace) -> String {
    let note = workspace.home.join("held");
    let read = || fs::read_to_string(&note).unwrap_or_default();
    until("the hook starts", || read().ends_with('\n')).await;
    read().trim().to_owned()
}

fn runs(process: &str) -> bool {
    let probe = Command::new("/bin/kill").args(["-0", process]).output();
    probe.unwrap().status.success()
}

async fn answer<M: RpcMethod>(peer: &mut ScreenPeer, request: u64) -> M::Output {
    match peer.receive(request).await {
        Reply::Ok(value) => M::decode_output(value).unwrap(),
        Reply::Error(error) => panic!("{}: {error:?}", M::SPEC.name),
    }
}

/// Types a command that leaves `note` in the home folder, and sees it printed.
async fn use_terminal(workspace: &mut Workspace, terminal: u64, sequence: u64, note: &str) {
    let mut view = ScreenNext {
        viewer: 1,
        told: Default::default(),
        measured_at: None,
        view: 1,
        terminal,
        history_offset: 0,
        after: None,
        hidden: false,
        vt: None,
    };
    let (before, _, _) = screen_offer(workspace.peer.update(&view).await);
    let sessions = session_catalog(&mut workspace.peer).await.sessions;
    let input = TerminalCommand {
        epoch: sessions[0].id.epoch.clone(),
        sequence,
        terminal,
        action: TerminalAction::Input {
            bytes: format!("echo seen; : > \"$HOME/{note}\"\n").into_bytes(),
        },
    };
    let sent = terminal_command(&mut workspace.peer, &input).await;
    assert!(matches!(sent, Reply::Ok(_)), "{sent:?}");
    let file = workspace.home.join(note);
    until("the shell runs what was typed", || file.exists()).await;
    view.after = Some(before.clone());
    let printed = timeout(Duration::from_secs(5), workspace.peer.update(&view)).await;
    let (after, _, exit) = screen_offer(printed.expect("the screen shows what was printed"));
    assert!(exit.is_none() && after.revision > before.revision);
}

/// Opens `draft.txt` and types at its start, without saving.
async fn edit_draft(workspace: &mut Workspace) -> text::PrepareSave {
    let path = FilePath::Utf8("draft.txt".into());
    let opened = call::<file_rpc::OpenText>(&mut workspace.peer, &text::Open { path }).await;
    let edit = text::Edit {
        buffer: opened.buffer,
        edit: TextEdit {
            expected: opened.version,
            start: 0,
            delete_bytes: 0,
            insert: "saved ".into(),
        },
    };
    let edited = call::<file_rpc::EditText>(&mut workspace.peer, &edit).await;
    text::PrepareSave {
        buffer: opened.buffer,
        operation: 1,
        expected: edited.version,
        baseline: edited.baseline,
        create_parents: false,
        overwrite: None,
        destination: None,
        recreate: false,
    }
}

async fn save_draft(workspace: &mut Workspace) {
    let prepare = edit_draft(workspace).await;
    call::<file_rpc::PrepareTextSave>(&mut workspace.peer, &prepare).await;
    let save = text::Save {
        buffer: prepare.buffer,
        operation: 1,
    };
    let saved = call::<file_rpc::SaveText>(&mut workspace.peer, &save).await;
    assert_eq!(saved.info.status, text::SaveStatus::Saved);
}

/// A terminal that runs, and a merge that waits in the user's hook.
async fn merging() -> (Workspace, Topic, u64, u64) {
    let mut workspace = Workspace::start(HOOKED, true).await;
    let topic = Topic::start(&mut workspace).await;
    commit(&workspace, "draft.txt", "draft\n");
    topic.commit(&workspace, "topic.txt", "topic\n");
    install_hook(&workspace, "pre-merge-commit", HELD);
    let first = open(&mut workspace, 1, "first", PanelKind::Terminal, None).await;
    let shell = type_into_shell(&mut workspace, 1, &first, ": > \"$HOME/ready\"\n").await;
    let ready = workspace.home.join("ready");
    until("the shell is ready", || ready.exists()).await;
    let request = topic.merge(&workspace);
    let merge = workspace.peer.send::<MergeWorktree>(&request).await;
    (workspace, topic, shell, merge)
}

/// The worktree menu fetches by itself each time it opens.
#[test]
fn a_worktree_starts_while_a_fetch_waits_for_the_server() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let server = workspace._fixture.root().join("server.git");
        let server = server.to_str().unwrap();
        workspace.git(&["init", "--quiet", "--bare", "-b", "main", server]);
        workspace.git(&["remote", "add", "origin", server]);
        workspace.git(&["push", "--quiet", "origin", "main"]);
        let slow = format!("{HELD}; git-upload-pack");
        workspace.git(&["config", "remote.origin.uploadpack", &slow]);
        let origin = FetchRemoteRequest { remote: None };
        let fetch = workspace.peer.send::<FetchRemote>(&origin).await;
        hook_waits(&workspace).await;

        let request = StartWorktreeRequest {
            name: "topic".into(),
            from: WorktreeBase::Head,
        };
        let started = timeout(
            Duration::from_secs(6),
            call::<StartWorktree>(&mut workspace.peer, &request),
        );
        started.await.expect("nothing waits for the fetch");
        fs::write(workspace.home.join("go"), "").unwrap();
        answer::<FetchRemote>(&mut workspace.peer, fetch).await;
        workspace.stop().await;
    });
}

#[test]
fn a_waiting_hook_stops_nothing_else() {
    run(async {
        let (mut workspace, _topic, shell, merge) = merging().await;
        hook_waits(&workspace).await;

        use_terminal(&mut workspace, shell, 2, "typed").await;
        let second = open(&mut workspace, 2, "second", PanelKind::Terminal, None).await;
        type_into_shell(&mut workspace, 3, &second, ": > \"$HOME/second\"\n").await;
        let started = workspace.home.join("second");
        until("a second terminal starts", || started.exists()).await;
        save_draft(&mut workspace).await;
        let text = fs::read_to_string(workspace.root.join("draft.txt")).unwrap();
        assert_eq!(text, "saved draft\n");
        call::<Status>(&mut workspace.peer, &()).await;
        call::<Branches>(&mut workspace.peer, &()).await;
        call::<Worktrees>(&mut workspace.peer, &()).await;

        // Another change waits for this one, then says why it did not run.
        let error = refused::<cate_protocol::repository_rpc::PrepareIndexEdit>(
            &mut workspace.peer,
            &Workspace::request(),
        )
        .await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert!(error.message.contains("still running"), "{error:?}");
        assert!(workspace.root.join("topic.txt").exists());
        assert!(runs(&hook_waits(&workspace).await), "Git still waits");

        fs::write(workspace.home.join("go"), "").unwrap();
        answer::<MergeWorktree>(&mut workspace.peer, merge).await;
        let merged = workspace.git(&["log", "--format=%s", "-1"]);
        assert!(merged.starts_with("Merge branch"), "{merged}");
        workspace.stop().await;
    });
}

#[test]
fn withdrawing_trust_ends_the_hook_and_runs_no_more_git() {
    run(async {
        let (mut workspace, _topic, _shell, merge) = merging().await;
        let before = primary_state(&workspace);
        let hook = hook_waits(&workspace).await;
        // A later Git would leave this note.
        install_hook(&workspace, "reference-transaction", ": > \"$HOME/later\"");
        let current = call::<trust_rpc::Snapshot>(&mut workspace.peer, &()).await;
        let withdraw = trust_rpc::TrustChange {
            expected: current.cursor,
            trusted: false,
        };
        let after = call::<trust_rpc::Change>(&mut workspace.peer, &withdraw).await;
        assert!(!after.trusted);
        assert!(!runs(&hook), "the hook ended before the answer");
        let Reply::Error(error) = workspace.peer.receive(merge).await else {
            panic!("the merge cannot have finished");
        };
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        assert!(error.message.contains("no longer trusted"), "{error:?}");
        assert!(!workspace.home.join("later").exists());
        // What Git had merged stays, and the person can take it back.
        assert!(workspace.root.join("topic.txt").exists());
        workspace.git(&["reset", "--quiet", "--merge"]);
        assert_eq!(primary_state(&workspace), before);
        workspace.stop().await;
    });
}

#[test]
fn a_new_worktree_waits_for_its_hook_without_stopping_terminals_in_others() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        let start = |name: &str| StartWorktreeRequest {
            name: name.into(),
            from: WorktreeBase::Head,
        };
        call::<StartWorktree>(&mut workspace.peer, &start("ready")).await;
        let snapshot = crate::caption_snapshot(&mut workspace.peer).await;
        let (id, ready) = snapshot.document.worktrees.into_iter().next().unwrap();
        install_hook(&workspace, "post-checkout", HELD);
        let slow = workspace.peer.send::<StartWorktree>(&start("slow")).await;
        hook_waits(&workspace).await;

        let panel = open(&mut workspace, 1, "beside", PanelKind::Terminal, Some(&id)).await;
        let typed = "pwd > \"$HOME/folder.new\"; mv \"$HOME/folder.new\" \"$HOME/folder\"\n";
        type_into_shell(&mut workspace, 1, &panel, typed).await;
        let folder = workspace.home.join("folder");
        until("a terminal starts in the other worktree", || {
            folder.exists()
        })
        .await;
        let folder = fs::read_to_string(folder).unwrap();
        assert!(
            Path::new(folder.trim_end()).ends_with(Path::new(&ready.path).file_name().unwrap())
        );
        running(&mut workspace, &panel).await;

        fs::write(workspace.home.join("go"), "").unwrap();
        let started = answer::<StartWorktree>(&mut workspace.peer, slow).await;
        assert_eq!(started.warning, None);
        let snapshot = crate::caption_snapshot(&mut workspace.peer).await;
        assert_eq!(snapshot.document.worktrees.len(), 2);
        assert!(workspace.root.join(NOTES).exists());
        workspace.stop().await;
    });
}

/// Starts the shell of `panel` in the worktree `kept`.
async fn starts_in_kept(workspace: &mut Workspace, sequence: u64, panel: &PanelId) {
    let note = workspace.home.join(panel.as_str());
    let typed = format!("pwd > {0}.new; mv {0}.new {0}\n", note.display());
    type_into_shell(workspace, sequence, panel, &typed).await;
    until("a terminal starts in the other worktree", || note.exists()).await;
    let folder = fs::read_to_string(note).unwrap();
    assert!(folder.ends_with("/kept\n"), "{folder}");
}

/// `git branch -D` waits in the user's hook, after the checkout is gone.
#[test]
fn a_discard_that_waits_leaves_the_terminals_of_other_worktrees_alone() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        let gone = checkout(&mut workspace, "gone").await;
        let kept = checkout(&mut workspace, "kept").await;
        let refused_panel = open(
            &mut workspace,
            1,
            "gone",
            PanelKind::Terminal,
            Some(&gone.id),
        )
        .await;
        let first = open(
            &mut workspace,
            2,
            "first",
            PanelKind::Terminal,
            Some(&kept.id),
        )
        .await;
        let shown = summary(&mut workspace, &gone).await;
        let also = summary(&mut workspace, &kept).await;
        install_hook(&workspace, "reference-transaction", HELD);
        let discard = request(&gone, Some(shown));
        let discard = workspace.peer.send::<DiscardWorktree>(&discard).await;
        hook_waits(&workspace).await;

        starts_in_kept(&mut workspace, 1, &first).await;

        // A second change waits its turn, and holds up no terminal either.
        let second = request(&kept, Some(also));
        let second = workspace.peer.send::<DiscardWorktree>(&second).await;
        let beside = open(
            &mut workspace,
            3,
            "beside",
            PanelKind::Terminal,
            Some(&kept.id),
        )
        .await;
        starts_in_kept(&mut workspace, 2, &beside).await;
        let Reply::Error(error) = workspace.peer.receive(second).await else {
            panic!("the first one still runs");
        };
        assert!(error.message.contains("still running"), "{error:?}");
        assert!(kept.path.exists());

        // Nothing starts where the checkout is going away.
        let error = shell_refused(&mut workspace, &refused_panel).await;
        assert_eq!(error.code, RpcErrorCode::ResourceExhausted, "{error:?}");

        fs::write(workspace.home.join("go"), "").unwrap();
        let receipt = answer::<DiscardWorktree>(&mut workspace.peer, discard).await;
        assert_eq!(receipt.panels_kept, 0);
        let snapshot = crate::caption_snapshot(&mut workspace.peer).await;
        let worktrees: Vec<_> = snapshot.document.worktrees.keys().collect();
        assert_eq!(worktrees, [&kept.id]);
        assert!(!snapshot.document.panels.contains_key(&refused_panel));
        running(&mut workspace, &first).await;
        running(&mut workspace, &beside).await;
        workspace.stop().await;
    });
}

async fn running(workspace: &mut Workspace, panel: &PanelId) {
    let sessions = session_catalog(&mut workspace.peer).await.sessions;
    let session = sessions.into_iter().find(|item| item.id.panel == *panel);
    assert_eq!(session.unwrap().state, SessionState::Running);
}

#[test]
fn a_save_does_not_replace_what_a_merge_wrote_meanwhile() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        commit(&workspace, "draft.txt", "draft\n");
        let topic = Topic::start(&mut workspace).await;
        commit(&workspace, "primary.txt", "primary\n");
        topic.commit(&workspace, "draft.txt", "merged\n");
        install_hook(&workspace, "pre-merge-commit", HELD);
        let prepare = edit_draft(&mut workspace).await;
        let request = topic.merge(&workspace);
        let merge = workspace.peer.send::<MergeWorktree>(&request).await;
        hook_waits(&workspace).await;

        let error = refused::<file_rpc::PrepareTextSave>(&mut workspace.peer, &prepare).await;
        assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
        let draft = workspace.root.join("draft.txt");
        assert_eq!(fs::read_to_string(&draft).unwrap(), "merged\n");

        fs::write(workspace.home.join("go"), "").unwrap();
        answer::<MergeWorktree>(&mut workspace.peer, merge).await;
        assert_eq!(fs::read_to_string(&draft).unwrap(), "merged\n");
        workspace.stop().await;
    });
}

#[test]
fn a_merge_does_not_report_success_for_a_checkout_that_moved_on() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        let topic = Topic::start(&mut workspace).await;
        commit(&workspace, "primary.txt", "primary\n");
        topic.commit(&workspace, "topic.txt", "topic\n");
        install_hook(&workspace, "post-merge", HELD);
        let request = topic.merge(&workspace);
        let merge = workspace.peer.send::<MergeWorktree>(&request).await;
        hook_waits(&workspace).await;
        // Git refuses to switch here, but other programs write this file too.
        workspace.git(&["branch", "elsewhere"]);
        workspace.git(&["symbolic-ref", "HEAD", "refs/heads/elsewhere"]);

        fs::write(workspace.home.join("go"), "").unwrap();
        let Reply::Error(error) = workspace.peer.receive(merge).await else {
            panic!("the displayed branch is no longer checked out");
        };
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert!(error.message.starts_with("Git finished, but"), "{error:?}");
        workspace.stop().await;
    });
}

#[test]
fn discarding_a_worktree_waits_for_one_that_starts() {
    run(async {
        let mut workspace = Workspace::start(HOOKED, true).await;
        let start = |name: &str| StartWorktreeRequest {
            name: name.into(),
            from: WorktreeBase::Head,
        };
        let ready = checkout(&mut workspace, "ready").await;
        let shown = summary(&mut workspace, &ready).await;
        install_hook(&workspace, "post-checkout", HELD);
        let slow = workspace.peer.send::<StartWorktree>(&start("slow")).await;
        hook_waits(&workspace).await;
        let gone = request(&ready, Some(shown));
        let discard = workspace.peer.send::<DiscardWorktree>(&gone).await;
        sleep(Duration::from_millis(500)).await;
        assert!(ready.path.exists(), "Git still runs for the other worktree");

        fs::write(workspace.home.join("go"), "").unwrap();
        let finished = timeout(Duration::from_secs(20), async {
            answer::<StartWorktree>(&mut workspace.peer, slow).await;
            answer::<DiscardWorktree>(&mut workspace.peer, discard).await;
        });
        finished.await.expect("neither waits for the other");
        assert!(!ready.path.exists());
        workspace.stop().await;
    });
}
