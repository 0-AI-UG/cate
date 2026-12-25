//! Which checkouts Git lists. One task of the runtime looks for all clients,
//! and gives those made outside Cate their record.

use super::{
    MAX_GIT_LINK_BYTES, error, git_layout, inventory, monitor::RepositoryMonitor, unverifiable,
    worktrees,
};
use crate::{DocumentHandle, TrustHandle};
use cate_foundation::{ConfinedDirectory, sha256_hex};
use cate_model::Document;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        AdoptWorktreeRequest, CheckoutPlace, Checkouts, CheckoutsState, CheckoutsWatch,
        LinkedCheckout, LinkedWorktree,
    },
    trust_rpc::TrustHealth,
};
use std::{path::Path, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, sleep, timeout},
};

/// A checkout can come and go without a change to the workspace folder.
const RECHECK: Duration = Duration::from_secs(2);
/// Adopting takes the place of a person's request. After some refusals in a
/// row, which Git still at work can cause, it waits longer.
const REFUSALS: u32 = 5;
const ADOPT_AGAIN: Duration = Duration::from_secs(60);
const POLL_WINDOW: Duration = Duration::from_secs(25);

impl RepositoryMonitor {
    /// Looks at once for a trusted workspace, and again while `clients` are
    /// connected. A failed look keeps what was known.
    pub(crate) async fn drive_checkouts(
        &self,
        trust: TrustHandle,
        document: DocumentHandle,
        mut clients: watch::Receiver<usize>,
    ) {
        let mut authority = trust.subscribe();
        let mut refused = Refused::new();
        loop {
            let trusted = {
                let current = authority.borrow_and_update();
                current.trusted && current.decided && current.health == TrustHealth::Ready
            };
            if !trusted {
                self.show_checkouts(Checkouts::default());
            } else if let Ok(found) = look(&trust, &document, &mut refused).await {
                self.show_checkouts(found);
            }
            let connected = *clients.borrow_and_update() != 0;
            tokio::select! {
                changed = authority.changed() => if changed.is_err() { return },
                changed = clients.changed() => if changed.is_err() { return },
                () = sleep(RECHECK), if trusted && connected => {},
            }
        }
    }

    fn show_checkouts(&self, checkouts: Checkouts) {
        self.checkouts.send_if_modified(|shown| {
            let changed = shown.as_ref().map(|state| &state.checkouts) != Some(&checkouts);
            if changed {
                let content = serde_json::to_vec(&checkouts).unwrap_or_default();
                *shown = Some(CheckoutsState {
                    cursor: sha256_hex(&content),
                    checkouts,
                });
            }
            changed
        });
    }

    /// Answers once the checkouts are others than `after`, or after a while.
    pub(super) async fn watch_checkouts(
        &self,
        request: CheckoutsWatch,
    ) -> Result<CheckoutsState, RpcError> {
        let mut shown = self.checkouts.subscribe();
        let other = shown.wait_for(|state| {
            state
                .as_ref()
                .is_some_and(|state| Some(&state.cursor) != request.after.as_ref())
        });
        let _ = timeout(POLL_WINDOW, other).await;
        let state = shown.borrow().clone();
        state.ok_or_else(|| {
            error(
                RpcErrorCode::Gone,
                "The checkouts of this workspace are not known yet",
            )
        })
    }
}

/// Checkouts that got no record: how often, and when last.
type Refused = Vec<(AdoptWorktreeRequest, u32, Instant)>;

async fn look(
    trust: &TrustHandle,
    document: &DocumentHandle,
    refused: &mut Refused,
) -> Result<Checkouts, RpcError> {
    let current = || async {
        document
            .snapshot()
            .await
            .map_err(|_| error(RpcErrorCode::Gone, "The workspace document is unavailable"))
    };
    let known = current().await?;
    let outside = trust
        .observe_repository(move |root, storage| {
            worktrees::unrecorded(root, storage, &known.document)
        })
        .await?;
    refused.retain(|(known, _, _)| outside.contains(known));
    for checkout in outside {
        let before = refused.iter().position(|(known, _, _)| *known == checkout);
        let mut times = 0;
        if let Some(index) = before {
            let (_, refusals, at) = &refused[index];
            if *refusals >= REFUSALS && at.elapsed() < ADOPT_AGAIN {
                continue;
            }
            times = *refusals;
            refused.swap_remove(index);
        }
        let adopted = trust.adopt_worktree(document, checkout.clone()).await;
        if adopted.is_err() {
            refused.push((checkout, times + 1, Instant::now()));
        }
    }
    let known = current().await?;
    trust
        .observe_repository(move |root, _| read(root, &known.document))
        .await
}

fn read(root: &Path, document: &Document) -> Result<Checkouts, RpcError> {
    let Some(layout) = git_layout(root, false).map_err(|_| unverifiable())? else {
        return Ok(Checkouts::default());
    };
    let mut linked: Vec<_> = inventory(root)?
        .linked
        .into_iter()
        .filter_map(|entry| place(&layout.common, entry))
        .collect();
    linked.sort_unstable();
    Ok(Checkouts {
        primary: root.to_str().map(|path| CheckoutPlace {
            path: path.to_owned(),
            branch: branch(&layout.admin),
        }),
        linked,
        missing: worktrees::overview::missing(root, document)?,
    })
}

fn place(common: &Path, entry: LinkedWorktree) -> Option<CheckoutPlace> {
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = entry.checkout
    else {
        return None;
    };
    let registration = crate::workspace::native_path(entry.registration).ok()?;
    Some(CheckoutPlace {
        path,
        branch: branch(&common.join("worktrees").join(registration)),
    })
}

/// The branch that a checkout's own Git folder is on.
fn branch(admin: &Path) -> Option<String> {
    let head = ConfinedDirectory::open(admin)
        .ok()?
        .read_unaliased(Path::new("HEAD"), MAX_GIT_LINK_BYTES)
        .ok()?;
    let name = std::str::from_utf8(&head)
        .ok()?
        .trim_end()
        .strip_prefix("ref: refs/heads/")?;
    // Git with a reference table only leaves a placeholder in this file.
    (name != ".invalid").then(|| name.to_owned())
}
