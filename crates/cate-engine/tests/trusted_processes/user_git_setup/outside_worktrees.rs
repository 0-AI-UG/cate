//! Worktrees that a terminal or another program makes and removes.
use super::super::{ScreenPeer, caption_snapshot};
use super::{Workspace, call, run};
use cate_model::{Worktree, WorktreeId, WorktreeStatus};
use cate_protocol::{
    Reply, RpcMethod,
    repository_rpc::{
        CheckoutPlace, Checkouts, CheckoutsState, CheckoutsWatch, WatchCheckouts,
        WorktreeRepositorySelection, WorktreeStatus as Read, Worktrees,
    },
};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::{sleep, timeout};

/// Waits until the runtime tells `peer` of checkouts that `wanted` accepts.
pub(super) async fn checkouts(
    peer: &mut ScreenPeer,
    wanted: impl Fn(&Checkouts) -> bool,
) -> CheckoutsState {
    timeout(Duration::from_secs(20), async {
        let mut after = None;
        loop {
            let state = call::<WatchCheckouts>(peer, &CheckoutsWatch { after }).await;
            if wanted(&state.checkouts) {
                return state;
            }
            after = Some(state.cursor);
        }
    })
    .await
    .expect("the runtime tells of the checkouts")
}

/// The worktrees of the document, once there are some.
async fn recorded(peer: &mut ScreenPeer) -> BTreeMap<WorktreeId, Worktree> {
    timeout(Duration::from_secs(20), async {
        loop {
            let records = caption_snapshot(peer).await.document.worktrees;
            if !records.is_empty() {
                return records;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a record of the checkout")
}

fn place(path: &str, branch: Option<&str>) -> CheckoutPlace {
    CheckoutPlace {
        path: path.into(),
        branch: branch.map(str::to_owned),
    }
}

#[test]
fn a_worktree_made_in_a_terminal_gets_one_record_for_every_client_and_keeps_it_when_it_returns() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let mut other = ScreenPeer::open(&workspace.config, Some(232), false).await;
        let root = workspace.root.to_str().unwrap().to_owned();
        let folder = workspace.root.parent().unwrap().join("made-outside");
        let path = folder.to_str().unwrap().to_owned();

        let first = checkouts(&mut workspace.peer, |found| found.primary.is_some()).await;
        assert_eq!(
            first.checkouts.primary,
            Some(place(&root, Some("main"))),
            "the workspace folder and its branch"
        );
        assert!(first.checkouts.linked.is_empty());

        workspace.git(&["worktree", "add", "--quiet", "-b", "outside/topic", &path]);
        let there = |found: &Checkouts| !found.linked.is_empty();
        let seen = checkouts(&mut workspace.peer, there).await;
        assert_eq!(seen.checkouts.linked, [place(&path, Some("outside/topic"))]);
        assert_eq!(checkouts(&mut other, there).await, seen, "every client");

        let records = recorded(&mut other).await;
        let [(id, record)] = records.iter().collect::<Vec<_>>()[..] else {
            panic!("one record: {records:?}");
        };
        let id = id.clone();
        assert_eq!(record.path, path);
        assert_eq!(record.status, WorktreeStatus::Ready);

        // A branch that is checked out there shows without any other change.
        workspace.git(&["-C", &path, "checkout", "--quiet", "--detach"]);
        checkouts(&mut workspace.peer, |found| {
            found.linked == [place(&path, None)]
        })
        .await;

        workspace.git(&["worktree", "remove", &path]);
        let gone = checkouts(&mut workspace.peer, |found| found.linked.is_empty()).await;
        assert_eq!(gone.checkouts.missing, [id.clone()].into());
        assert_eq!(checkouts(&mut other, |found| !there(found)).await, gone);

        // Made again at the same place, it goes on under the same record.
        workspace.git(&["worktree", "add", "--quiet", &path, "outside/topic"]);
        let back = checkouts(&mut workspace.peer, there).await;
        assert!(back.checkouts.missing.is_empty());
        let document = caption_snapshot(&mut workspace.peer).await.document;
        assert_eq!(document.worktrees.keys().collect::<Vec<_>>(), [&id]);
        let linked = call::<Worktrees>(&mut workspace.peer, &()).await.linked;
        let selection = WorktreeRepositorySelection {
            registration: linked[0].registration.clone(),
            observation: linked[0].observation.clone().unwrap(),
        };
        let status = timeout(Duration::from_secs(20), async {
            loop {
                if let Reply::Ok(status) = workspace.peer.call::<Read>(&selection).await {
                    return Read::decode_output(status).unwrap();
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the new checkout is one of Cate's");
        assert!(status.changes.is_empty(), "Cate can work in it again");
        drop(other);
        workspace.stop().await;
    });
}

#[test]
fn a_workspace_without_trust_tells_of_no_checkout_and_records_none() {
    run(async {
        let mut workspace = Workspace::start("", false).await;
        let folder = workspace.root.parent().unwrap().join("made-outside");
        workspace.git(&["worktree", "add", "--quiet", folder.to_str().unwrap()]);
        let state = checkouts(&mut workspace.peer, |_| true).await;
        assert_eq!(state.checkouts, Checkouts::default());
        let document = caption_snapshot(&mut workspace.peer).await.document;
        assert!(document.worktrees.is_empty());
        workspace.stop().await;
    });
}
