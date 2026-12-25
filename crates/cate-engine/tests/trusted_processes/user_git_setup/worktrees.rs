//! Discarding a worktree with the user's Git, its panels and its records.
use super::super::{
    ScreenPeer, caption_snapshot, panel_change, session_catalog, terminal_catalog,
    terminal_command, terminal_options,
};
use super::{Workspace, call, outside_worktrees::checkouts, refused};
use cate_model::{
    Batch, Discard, Document, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    WorktreeId, WorktreeStatus,
};
use cate_protocol::{
    ClosePreparation, DocumentRpcResult, Reply, RpcErrorCode, RpcMethod,
    document_rpc::PrepareClose,
    file_rpc::FilePath,
    repository_rpc::{
        AdoptWorktree, AdoptWorktreeRequest, CheckoutSummary, CreateWorktree,
        CreateWorktreeRequest, DiscardWorktree, DiscardWorktreeRequest, ForgetMissingWorktrees,
        ForgetMissingWorktreesRequest, InitializeRepository, WorktreeRepositorySelection,
        WorktreeSummaries, WorktreeSummary, WorktreeSummaryRequest, Worktrees,
    },
    runtime_rpc::{SetWorkspaceSetting, WorkspaceSettingChange},
    terminal_rpc as terminal,
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::{sleep, timeout};

/// A worktree made in a terminal on a new branch `name`, and adopted.
pub(super) struct Checkout {
    pub(super) id: WorktreeId,
    pub(super) path: PathBuf,
    selection: WorktreeRepositorySelection,
}

pub(super) async fn document(workspace: &mut Workspace) -> Document {
    caption_snapshot(&mut workspace.peer).await.document
}

async fn record_at(workspace: &mut Workspace, path: &str) -> WorktreeId {
    let document = document(workspace).await;
    let mut records = document.worktrees.iter();
    let found = records.find(|(_, record)| record.path == path);
    found.expect("a record of the checkout").0.clone()
}

async fn select(workspace: &mut Workspace, name: &str) -> WorktreeRepositorySelection {
    let inventory = call::<Worktrees>(&mut workspace.peer, &()).await;
    let registration = FilePath::Utf8(name.into());
    let mut linked = inventory.linked.into_iter();
    let linked = linked
        .find(|linked| linked.registration == registration)
        .unwrap();
    WorktreeRepositorySelection {
        registration,
        observation: linked.observation.unwrap(),
    }
}

pub(super) async fn checkout(workspace: &mut Workspace, name: &str) -> Checkout {
    let path = workspace.root.join(".cate/worktrees").join(name);
    let text = path.to_str().unwrap().to_owned();
    workspace.git(&["worktree", "add", "--quiet", "-b", name, &text]);
    let selection = select(workspace, name).await;
    call::<AdoptWorktree>(
        &mut workspace.peer,
        &AdoptWorktreeRequest {
            registration: selection.registration.clone(),
            observation: selection.observation.clone(),
        },
    )
    .await;
    Checkout {
        id: record_at(workspace, &text).await,
        path,
        selection,
    }
}

pub(super) async fn summary(workspace: &mut Workspace, checkout: &Checkout) -> CheckoutSummary {
    let request = WorktreeSummaryRequest {
        checkout: checkout.selection.clone(),
        discarding: Vec::new(),
    };
    call::<WorktreeSummary>(&mut workspace.peer, &request).await
}

pub(super) fn request(
    checkout: &Checkout,
    shown: Option<CheckoutSummary>,
) -> DiscardWorktreeRequest {
    DiscardWorktreeRequest {
        worktree: checkout.id.clone(),
        shown,
        discard: Default::default(),
    }
}

/// Opens a panel of `kind` named `id` in `worktree`, each as its own client
/// edit number `counter`.
pub(super) async fn open(
    workspace: &mut Workspace,
    counter: u64,
    id: &str,
    kind: PanelKind,
    worktree: Option<&WorktreeId>,
) -> PanelId {
    let snapshot = caption_snapshot(&mut workspace.peer).await;
    let panel = PanelId::new(id).unwrap();
    let target = PlacementTarget::window(WindowId::main());
    let batch = Batch {
        operations: vec![Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind,
                title: id.into(),
                canvas: None,
                worktree: worktree.cloned(),
                fields: BTreeMap::new(),
            },
            target,
        }],
        discard: Default::default(),
    };
    let (epoch, sequence) = (snapshot.epoch, snapshot.sequence);
    let made = panel_change(&mut workspace.peer, &epoch, counter, sequence, batch).await;
    assert!(matches!(made, DocumentRpcResult::Value(_)), "{made:?}");
    panel
}

/// Starts the shell of `panel` and a program in it. Answers the terminal.
async fn start_program(workspace: &mut Workspace, panel: &PanelId) -> u64 {
    let terminal = type_into_shell(workspace, 1, panel, "/bin/sleep 60\n").await;
    timeout(Duration::from_secs(5), async {
        while !terminal_catalog(&mut workspace.peer)
            .await
            .terminals
            .iter()
            .any(|entry| entry.cursor.terminal == terminal && entry.foreground.is_some())
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    terminal
}

/// The answers a person gives to lose everything `panels` hold now.
async fn agree(workspace: &mut Workspace, panels: &[&PanelId]) -> BTreeMap<PanelId, Discard> {
    let panels = panels.iter().map(|panel| (*panel).clone()).collect();
    let reply = workspace
        .peer
        .call::<PrepareClose>(&ClosePreparation { panels })
        .await;
    let Reply::Ok(value) = reply else {
        panic!("the close could not be prepared: {reply:?}");
    };
    let DocumentRpcResult::Value(blockers) = PrepareClose::decode_output(value).unwrap() else {
        panic!("the close preparation was rejected");
    };
    let answers = blockers.into_iter();
    answers
        .map(|blocker| (blocker.panel, Discard::Work(blocker.stamp)))
        .collect()
}

async fn shell_launch(workspace: &mut Workspace, panel: &PanelId) -> terminal::ShellLaunchRequest {
    let sessions = session_catalog(&mut workspace.peer).await.sessions;
    let session = sessions.into_iter().find(|item| item.id.panel == *panel);
    terminal::ShellLaunchRequest {
        session: session.unwrap().id,
        operation: 1,
        size: cate_protocol::terminal_screen::Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 0,
        palette: terminal_options().palette,
    }
}

/// Why the shell of `panel` does not start.
pub(super) async fn shell_refused(
    workspace: &mut Workspace,
    panel: &PanelId,
) -> cate_protocol::RpcError {
    let launch = shell_launch(workspace, panel).await;
    refused::<terminal::Shell>(&mut workspace.peer, &launch).await
}

/// Starts the shell of `panel` and types `text` as the peer's input number
/// `sequence`. Answers the terminal.
pub(super) async fn type_into_shell(
    workspace: &mut Workspace,
    sequence: u64,
    panel: &PanelId,
    text: &str,
) -> u64 {
    let launch = shell_launch(workspace, panel).await;
    let epoch = launch.session.epoch.clone();
    let launched = call::<terminal::Shell>(&mut workspace.peer, &launch).await;
    let terminal::LaunchOutcome::Started { terminal } = launched.launch.outcome else {
        panic!("the shell did not start: {launched:?}");
    };
    let input = terminal::TerminalCommand {
        epoch,
        sequence,
        terminal,
        action: terminal::TerminalAction::Input {
            bytes: text.as_bytes().to_vec(),
        },
    };
    let sent = terminal_command(&mut workspace.peer, &input).await;
    assert!(matches!(sent, Reply::Ok(_)), "{sent:?}");
    terminal
}

fn branches(workspace: &Workspace) -> String {
    workspace.git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
}

#[test]
fn discarding_deletes_the_checkout_its_branch_and_its_panels() {
    run_with(async |workspace| {
        let gone = checkout(workspace, "gone").await;
        let stays = checkout(workspace, "stays").await;
        fs::write(gone.path.join("notes.txt"), "edited\n").unwrap();
        fs::write(gone.path.join("new.txt"), "new\n").unwrap();
        let shown = summary(workspace, &gone).await;
        assert_eq!(shown.branch, Some(FilePath::Utf8("refs/heads/gone".into())));
        assert_eq!((shown.staged, shown.unstaged, shown.untracked), (0, 1, 1));

        let program = open(workspace, 1, "program", PanelKind::Terminal, Some(&gone.id)).await;
        open(workspace, 2, "review", PanelKind::Review, Some(&gone.id)).await;
        let other = open(workspace, 3, "other", PanelKind::Terminal, Some(&stays.id)).await;
        let primary = open(workspace, 4, "primary", PanelKind::Terminal, None).await;
        start_program(workspace, &program).await;

        // The person was not told about the program.
        let mut asked = request(&gone, Some(shown));
        let error = refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert!(gone.path.join("new.txt").exists());
        assert_eq!(document(workspace).await.panels.len(), 4);

        // Nor is a blanket permission an answer.
        asked.discard = [(program.clone(), Discard::Anything)].into();
        let error = refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert_eq!(error.code, RpcErrorCode::InvalidRequest);
        asked.discard = agree(workspace, &[&program]).await;
        assert_eq!(asked.discard.len(), 1);
        let receipt = call::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert_eq!(receipt, Default::default());
        assert!(!gone.path.exists());
        assert_eq!(branches(workspace), "main\nstays\n");
        let document = document(workspace).await;
        assert_eq!(
            document.panels.keys().collect::<Vec<_>>(),
            [&other, &primary]
        );
        assert_eq!(document.worktrees.keys().collect::<Vec<_>>(), [&stays.id]);
        let sessions = session_catalog(&mut workspace.peer).await.sessions;
        assert_eq!(sessions.len(), 2);

        // Nothing else changed, and the name is free again.
        assert_eq!(workspace.git(&["status", "--porcelain", "-uno"]), "");
        assert!(stays.path.join("notes.txt").exists());
        checkout(workspace, "gone").await;
    });
}

#[test]
fn a_checkout_that_changed_after_the_question_is_kept() {
    run_with(async |workspace| {
        let checkout = checkout(workspace, "topic").await;
        let home = workspace.home.clone();
        let clean = summary(workspace, &checkout).await;
        assert!(!clean.dirty());
        assert_eq!(clean.unshared, 0);
        let asked = request(&checkout, Some(clean));

        fs::write(checkout.path.join("new.txt"), "new\n").unwrap();
        let error = refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        super::git(&checkout.path, &home, &["add", "new.txt"]);
        super::git(
            &checkout.path,
            &home,
            &["commit", "--quiet", "-m", "Only here"],
        );
        let refs = workspace.git(&["for-each-ref", "--format=%(objectname) %(refname)"]);
        refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert!(checkout.path.join("new.txt").exists());
        assert_eq!(
            workspace.git(&["for-each-ref", "--format=%(objectname) %(refname)"]),
            refs
        );

        // The new summary says what would be lost: a commit no other
        // reference has, until a tag keeps it.
        let now = summary(workspace, &checkout).await;
        assert_eq!((now.dirty(), now.unshared), (false, 1));
        workspace.git(&["tag", "keep", "topic"]);
        assert_eq!(summary(workspace, &checkout).await.unshared, 0);
        let asked = request(&checkout, Some(now));
        call::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert_eq!(branches(workspace), "main\n");
        assert_eq!(
            workspace.git(&["log", "-1", "--format=%s", "keep"]),
            "Only here\n"
        );
    });
}

/// Legacy "counts what is lost when several branches are deleted together".
#[test]
fn a_commit_on_two_branches_is_lost_only_when_both_go() {
    run_with(async |workspace| {
        let one = checkout(workspace, "one").await;
        let two = checkout(workspace, "two").await;
        let (folder, second) = (one.path.to_str().unwrap(), two.path.to_str().unwrap());
        workspace.git(&[
            "-C",
            folder,
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "Shared",
        ]);
        workspace.git(&["-C", second, "reset", "--quiet", "--hard", "one"]);
        let branch = |name: &str| FilePath::Utf8(format!("refs/heads/{name}"));
        for checkout in [&one, &two] {
            assert_eq!(summary(workspace, checkout).await.unshared, 0);
            let request = WorktreeSummaryRequest {
                checkout: checkout.selection.clone(),
                discarding: vec![branch("one"), branch("two")],
            };
            let together = call::<WorktreeSummary>(&mut workspace.peer, &request).await;
            assert_eq!(together.unshared, 1);
        }
        // Who was told that nothing is lost keeps the last branch with it.
        let shown = summary(workspace, &two).await;
        let alone = summary(workspace, &one).await;
        call::<DiscardWorktree>(&mut workspace.peer, &request(&one, Some(alone))).await;
        refused::<DiscardWorktree>(&mut workspace.peer, &request(&two, Some(shown))).await;
        assert!(two.path.exists());
    });
}

#[test]
fn panels_move_to_the_primary_checkout_when_the_setting_is_off() {
    run_with(async |workspace| {
        call::<SetWorkspaceSetting>(
            &mut workspace.peer,
            &WorkspaceSettingChange {
                key: "closeWorktreePanelsOnDelete".into(),
                value: false.into(),
            },
        )
        .await;
        let checkout = checkout(workspace, "topic").await;
        let shell = open(
            workspace,
            1,
            "shell",
            PanelKind::Terminal,
            Some(&checkout.id),
        )
        .await;
        open(
            workspace,
            2,
            "review",
            PanelKind::Review,
            Some(&checkout.id),
        )
        .await;
        let running = start_program(workspace, &shell).await;
        let mut asked = request(&checkout, Some(summary(workspace, &checkout).await));
        refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        asked.discard = agree(workspace, &[&shell]).await;
        call::<DiscardWorktree>(&mut workspace.peer, &asked).await;

        let document = document(workspace).await;
        assert_eq!(document.panels.len(), 2);
        assert!(
            document
                .panels
                .values()
                .all(|panel| panel.worktree.is_none())
        );
        assert!(document.worktrees.is_empty());
        // The terminal's program ended with its folder; its shell is new.
        let sessions = session_catalog(&mut workspace.peer).await.sessions;
        let session = sessions.iter().find(|item| item.id.panel == shell).unwrap();
        assert!(session.id.generation > 1, "{session:?}");
        timeout(Duration::from_secs(5), async {
            while terminal_catalog(&mut workspace.peer)
                .await
                .terminals
                .iter()
                .any(|entry| entry.cursor.terminal == running && entry.foreground.is_some())
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    });
}

#[test]
fn a_missing_or_unknown_folder_only_loses_its_record() {
    run_with(async |workspace| {
        let missing = checkout(workspace, "missing").await;
        let unknown = checkout(workspace, "unknown").await;
        fs::remove_dir_all(&missing.path).unwrap();
        let receipt = call::<DiscardWorktree>(&mut workspace.peer, &request(&missing, None)).await;
        assert!(!receipt.folder_kept);

        // Its folder is no longer a worktree, and can hold anything.
        fs::remove_file(unknown.path.join(".git")).unwrap();
        fs::write(unknown.path.join("mine.txt"), "mine\n").unwrap();
        let receipt = call::<DiscardWorktree>(&mut workspace.peer, &request(&unknown, None)).await;
        assert!(receipt.folder_kept);
        assert!(unknown.path.join("mine.txt").exists());
        assert!(document(workspace).await.worktrees.is_empty());
        assert_eq!(workspace.git(&["worktree", "list"]).lines().count(), 1);
        // Branches whose checkout Git could not confirm stay.
        assert_eq!(branches(workspace), "main\nmissing\nunknown\n");
    });
}

#[test]
fn a_locked_worktree_and_a_branch_git_keeps_are_reported() {
    run_with(async |workspace| {
        let checkout = checkout(workspace, "topic").await;
        workspace.git(&["worktree", "lock", checkout.path.to_str().unwrap()]);
        let asked = request(&checkout, Some(summary(workspace, &checkout).await));
        let error = refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert!(error.message.contains("lock"), "{error:?}");
        assert!(checkout.path.exists());
        assert_eq!(document(workspace).await.worktrees.len(), 1);

        workspace.git(&["worktree", "unlock", checkout.path.to_str().unwrap()]);
        fs::write(workspace.root.join(".git/refs/heads/topic.lock"), "").unwrap();
        let receipt = call::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert!(receipt.branch_error.is_some(), "{receipt:?}");
        assert!(!checkout.path.exists());
        assert!(document(workspace).await.worktrees.is_empty());
    });
}

#[test]
fn a_worktree_cate_created_leaves_no_record_behind() {
    run_with(async |workspace| {
        let commit = workspace.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let create = CreateWorktreeRequest {
            name: "managed".into(),
            commit,
        };
        for _ in 0..2 {
            call::<CreateWorktree>(&mut workspace.peer, &create).await;
            let path = workspace.root.join(".cate/worktrees/managed");
            let checkout = Checkout {
                id: record_at(workspace, path.to_str().unwrap()).await,
                selection: select(workspace, "managed").await,
                path,
            };
            let asked = request(&checkout, Some(summary(workspace, &checkout).await));
            call::<DiscardWorktree>(&mut workspace.peer, &asked).await;
            assert!(!checkout.path.exists());
            assert!(document(workspace).await.worktrees.is_empty());
            let inventory = call::<Worktrees>(&mut workspace.peer, &()).await;
            assert!(inventory.linked.is_empty() && inventory.records.is_empty());
            assert!(inventory.archives.is_empty());
        }
    });
}

#[test]
fn an_untrusted_workspace_discards_no_worktree() {
    super::run(async {
        let mut workspace = Workspace::start("", false).await;
        let asked = DiscardWorktreeRequest {
            worktree: WorktreeId::new("any").unwrap(),
            shown: None,
            discard: Default::default(),
        };
        let error = refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        workspace.stop().await;
    });
}

#[test]
fn records_git_lists_no_checkout_for_are_cleaned_up_with_their_panels() {
    run_with(async |workspace| {
        let kept = checkout(workspace, "kept").await;
        let moved = checkout(workspace, "moved").await;
        let gone = checkout(workspace, "gone").await;
        let panel = open(workspace, 1, "notes", PanelKind::Editor, Some(&gone.id)).await;

        // Git still lists a checkout whose folder is gone.
        fs::remove_dir_all(&gone.path).unwrap();
        let shown = checkouts(&mut workspace.peer, |found| found.linked.len() == 2).await;
        assert!(shown.checkouts.missing.is_empty());
        workspace.git(&["worktree", "prune"]);
        checkouts(&mut workspace.peer, |found| {
            found.missing == [gone.id.clone()].into()
        })
        .await;

        let only = |worktree: &Checkout| ForgetMissingWorktreesRequest {
            worktree: Some(worktree.id.clone()),
            discard: Default::default(),
        };
        let error = refused::<ForgetMissingWorktrees>(&mut workspace.peer, &only(&kept)).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        call::<ForgetMissingWorktrees>(&mut workspace.peer, &only(&gone)).await;
        let now = document(workspace).await;
        assert!(!now.worktrees.contains_key(&gone.id) && !now.panels.contains_key(&panel));
        assert_eq!(now.worktrees.len(), 2);

        // A folder that lost its registration keeps its files.
        fs::write(moved.path.join("mine.txt"), "mine\n").unwrap();
        fs::remove_file(moved.path.join(".git")).unwrap();
        let all = ForgetMissingWorktreesRequest {
            worktree: None,
            discard: Default::default(),
        };
        call::<ForgetMissingWorktrees>(&mut workspace.peer, &all).await;
        let now = document(workspace).await;
        assert_eq!(now.worktrees.keys().collect::<Vec<_>>(), [&kept.id]);
        assert!(moved.path.join("mine.txt").exists() && kept.path.exists());
        assert_eq!(branches(workspace), "gone\nkept\nmain\nmoved\n");
    });
}

#[test]
fn one_running_program_keeps_every_missing_record() {
    run_with(async |workspace| {
        let busy = checkout(workspace, "busy").await;
        let idle = checkout(workspace, "idle").await;
        let shell = open(workspace, 1, "shell", PanelKind::Terminal, Some(&busy.id)).await;
        start_program(workspace, &shell).await;
        fs::remove_dir_all(&busy.path).unwrap();
        fs::remove_dir_all(&idle.path).unwrap();
        let mut all = ForgetMissingWorktreesRequest {
            worktree: None,
            discard: Default::default(),
        };
        let error = refused::<ForgetMissingWorktrees>(&mut workspace.peer, &all).await;
        assert_eq!(error.code, RpcErrorCode::Conflict);
        let now = document(workspace).await;
        assert!(now.worktrees.contains_key(&busy.id) && now.worktrees.contains_key(&idle.id));
        assert!(now.panels.contains_key(&shell));

        // The answer about that program lets both go.
        all.discard = agree(workspace, &[&shell]).await;
        call::<ForgetMissingWorktrees>(&mut workspace.peer, &all).await;
        let now = document(workspace).await;
        assert!(now.worktrees.is_empty() && now.panels.is_empty());
    });
}

/// A program that starts while Git removes the checkout was in nobody's
/// answer: its panel stays, and its entry until it is cleaned up.
#[test]
fn a_program_started_while_git_runs_keeps_its_panel() {
    run_with(async |workspace| {
        let checkout = checkout(workspace, "topic").await;
        let shell = open(
            workspace,
            1,
            "shell",
            PanelKind::Terminal,
            Some(&checkout.id),
        )
        .await;
        let quiet = open(workspace, 2, "quiet", PanelKind::Review, Some(&checkout.id)).await;
        let [pipe, waits, runs] = ["go", "waits", "runs"]
            .map(|name| workspace.home.join(name).to_str().unwrap().to_owned());
        assert!(
            Command::new("/usr/bin/mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        // The shell itself waits for the hook, so nothing runs in it yet.
        let typed = format!(
            ": > '{waits}'; read -r line < '{pipe}'; /bin/sh -c ': > \"{runs}\"; exec /bin/sleep 60'\n"
        );
        type_into_shell(workspace, 1, &shell, &typed).await;
        wait_for(&waits).await;
        let hook = workspace.root.join(".git/hooks/reference-transaction");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        // Git deletes the branch after the checkout.
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n[ -e '{runs}' ] && exit 0\necho go > '{pipe}'\nfor _ in 1 2 3 4 5 6 7 8 9 10; do [ -e '{runs}' ] && exit 0; sleep 0.5; done\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let mut asked = request(&checkout, Some(summary(workspace, &checkout).await));
        asked.discard = agree(workspace, &[&shell, &quiet]).await;
        assert!(asked.discard.is_empty(), "a waiting shell asks nothing");
        let receipt = call::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        assert_eq!((receipt.panels_kept, receipt.branch_error), (1, None));
        assert!(!checkout.path.exists());
        let now = document(workspace).await;
        assert_eq!(now.panels.keys().collect::<Vec<_>>(), [&shell]);
        assert!(now.worktrees.contains_key(&checkout.id));
        assert_eq!(agree(workspace, &[&shell]).await.len(), 1, "it still runs");

        let all = ForgetMissingWorktreesRequest {
            worktree: None,
            discard: agree(workspace, &[&shell]).await,
        };
        call::<ForgetMissingWorktrees>(&mut workspace.peer, &all).await;
        let now = document(workspace).await;
        assert!(now.worktrees.is_empty() && now.panels.is_empty());
    });
}

#[test]
fn clients_see_a_worktree_as_removing_until_git_is_done() {
    run_with(async |workspace| {
        let checkout = checkout(workspace, "gone").await;
        let shell = open(
            workspace,
            1,
            "shell",
            PanelKind::Terminal,
            Some(&checkout.id),
        )
        .await;
        type_into_shell(workspace, 1, &shell, "/bin/sleep 60\n").await;
        let [waits, go] =
            ["waits", "go"].map(|name| workspace.home.join(name).to_str().unwrap().to_owned());
        let hook = workspace.root.join(".git/hooks/reference-transaction");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\n: > '{waits}'\nfor _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do [ -e '{go}' ] && exit 0; sleep 0.2; done\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let mut observer = ScreenPeer::open(&workspace.config, Some(232), false).await;
        let running = session_catalog(&mut observer).await.sessions;
        assert_eq!(running[0].state, terminal::SessionState::Running);

        // Refused: it is offered again, and its terminals went on.
        let mut asked = request(&checkout, Some(CheckoutSummary::default()));
        asked.discard = agree(workspace, &[&shell]).await;
        refused::<DiscardWorktree>(&mut workspace.peer, &asked).await;
        let now = document(workspace).await;
        assert_eq!(now.worktrees[&checkout.id].status, WorktreeStatus::Ready);
        assert_eq!(session_catalog(&mut observer).await.sessions, running);

        asked.shown = Some(summary(workspace, &checkout).await);
        let removal = call::<DiscardWorktree>(&mut workspace.peer, &asked);
        let watch = async {
            wait_for(&waits).await;
            let seen = caption_snapshot(&mut observer).await.document;
            fs::write(&go, b"").unwrap();
            seen
        };
        let (_, seen) = tokio::join!(removal, watch);
        assert_eq!(
            seen.worktrees[&checkout.id].status,
            WorktreeStatus::Removing
        );
        let now = document(workspace).await;
        assert!(now.worktrees.is_empty() && now.panels.is_empty());
    });
}

/// Closes `panel` and answers the edit that undoes it.
async fn close(workspace: &mut Workspace, counter: u64, panel: &PanelId) -> Operation {
    let open = caption_snapshot(&mut workspace.peer).await;
    let batch = Batch {
        operations: vec![Operation::RemovePanel { id: panel.clone() }],
        discard: agree(workspace, &[panel]).await,
    };
    let (epoch, sequence) = (open.epoch, open.sequence);
    let made = panel_change(&mut workspace.peer, &epoch, counter, sequence, batch).await;
    assert!(matches!(made, DocumentRpcResult::Value(_)), "{made:?}");
    let closed = document(workspace).await;
    Operation::CompareStatelessClosure {
        closure: Box::new(open.document.stateless_closure(&closed).unwrap()),
        reopen: true,
    }
}

async fn undo(workspace: &mut Workspace, counter: u64, undo: Operation) {
    let now = caption_snapshot(&mut workspace.peer).await;
    let batch = Batch {
        operations: vec![undo],
        discard: Default::default(),
    };
    let made = panel_change(
        &mut workspace.peer,
        &now.epoch,
        counter,
        now.sequence,
        batch,
    )
    .await;
    assert!(matches!(made, DocumentRpcResult::Value(_)), "{made:?}");
}

#[test]
fn undo_opens_a_closed_running_shell_in_its_last_folder() {
    run_with(async |workspace| {
        let deep = workspace.root.join("deep");
        fs::create_dir(&deep).unwrap();
        let shell = open(workspace, 1, "shell", PanelKind::Terminal, None).await;
        type_into_shell(workspace, 1, &shell, "cd deep\n").await;
        let directory = workspace.config.runtime.directory();
        let saved = directory.join("terminal-directories.json");
        timeout(Duration::from_secs(15), async {
            while !fs::read_to_string(&saved).is_ok_and(|text| text.contains("deep")) {
                terminal_catalog(&mut workspace.peer).await;
                sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the runtime saves the shell's folder");
        let reopen = close(workspace, 2, &shell).await;
        undo(workspace, 3, reopen).await;

        let marker = workspace.home.join("folder");
        let text = format!("pwd > '{0}.new'; mv '{0}.new' '{0}'\n", marker.display());
        type_into_shell(workspace, 2, &shell, &text).await;
        wait_for(marker.to_str().unwrap()).await;
        let folder = fs::read_to_string(&marker).unwrap();
        let deep = deep.canonicalize().unwrap();
        assert_eq!(folder.trim_end(), deep.to_str().unwrap());
    });
}

#[test]
fn undo_after_a_discard_opens_the_terminal_in_the_workspace_root() {
    run_with(async |workspace| {
        let gone = checkout(workspace, "gone").await;
        fs::create_dir(gone.path.join("deep")).unwrap();
        let shell = open(workspace, 1, "shell", PanelKind::Terminal, Some(&gone.id)).await;
        let marker = workspace.home.join("folder");
        let text = format!(
            "cd deep; pwd > '{0}.new'; mv '{0}.new' '{0}'\n",
            marker.display()
        );
        type_into_shell(workspace, 1, &shell, &text).await;
        wait_for(marker.to_str().unwrap()).await;
        let reopen = close(workspace, 2, &shell).await;
        fs::remove_file(&marker).unwrap();

        let shown = summary(workspace, &gone).await;
        call::<DiscardWorktree>(&mut workspace.peer, &request(&gone, Some(shown))).await;
        undo(workspace, 3, reopen).await;
        assert_eq!(document(workspace).await.panels[&shell].worktree, None);
        let text = format!("pwd > '{0}.new'; mv '{0}.new' '{0}'\n", marker.display());
        type_into_shell(workspace, 2, &shell, &text).await;
        wait_for(marker.to_str().unwrap()).await;
        let folder = fs::read_to_string(&marker).unwrap();
        let root = workspace.root.canonicalize().unwrap();
        assert_eq!(folder.trim_end(), root.to_str().unwrap());
    });
}

async fn wait_for(path: &str) {
    timeout(Duration::from_secs(5), async {
        while !Path::new(path).exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn a_plain_folder_becomes_a_repository_with_the_users_settings() {
    super::run(async {
        let settings = "[init]\n\tdefaultBranch = trunk\n";
        let mut workspace = Workspace::start(settings, true).await;
        // Existing history is left alone.
        call::<InitializeRepository>(&mut workspace.peer, &()).await;
        assert_eq!(branches(&workspace), "main\n");
        fs::remove_dir_all(workspace.root.join(".git")).unwrap();
        let plain = call::<WorktreeSummaries>(&mut workspace.peer, &()).await;
        assert!(!plain.repository_present);
        call::<InitializeRepository>(&mut workspace.peer, &()).await;
        let head = workspace.git(&["symbolic-ref", "HEAD"]);
        assert_eq!(head.trim(), "refs/heads/trunk");
        let reports = call::<WorktreeSummaries>(&mut workspace.peer, &()).await;
        assert!(reports.repository_present);
        workspace.stop().await;

        let mut untrusted = Workspace::start("", false).await;
        let error = refused::<InitializeRepository>(&mut untrusted.peer, &()).await;
        assert_eq!(error.code, RpcErrorCode::Unauthorized);
        untrusted.stop().await;
    });
}

pub(super) fn run_with(test: impl AsyncFnOnce(&mut Workspace)) {
    super::run(async {
        let mut workspace = Workspace::start("", true).await;
        test(&mut workspace).await;
        workspace.stop().await;
    });
}
