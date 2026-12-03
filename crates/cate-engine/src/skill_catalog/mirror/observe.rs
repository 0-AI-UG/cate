use super::{catalog, reconcile_catalogs};
use crate::{TrustHandle, skill_catalog::BundledSkills};
use cate_foundation::ConfinedFileWriter;
use cate_protocol::trust_rpc::TrustHealth;
use std::time::Duration;

// A checkout outside the primary root can return without changing Git's
// registration files. Reobserve the bounded inventory while mirrors need it.
const RECHECK: Duration = Duration::from_secs(2);

impl BundledSkills {
    pub(crate) async fn drive_catalog_worktrees(&self, trust: TrustHandle) {
        let mut changes = trust.subscribe();
        let storage = trust.skill_state_directory().to_owned();
        let mut previous = None;
        loop {
            let trusted = {
                let snapshot = changes.borrow_and_update();
                snapshot.trusted && snapshot.decided && snapshot.health == TrustHealth::Ready
            };
            let recheck = if trusted {
                let storage = storage.clone();
                let last = previous.take();
                match trust
                    .observe_project_skills(move |root, writer| {
                        if last.is_none() && !has_catalog_work(&writer) {
                            return Ok(None);
                        }
                        let linked = crate::repository::inventory(root)?.linked;
                        if last.as_ref() != Some(&linked) {
                            reconcile_catalogs(root, &storage, &writer, None);
                            if !has_catalog_work(&writer) {
                                return Ok(None);
                            }
                        }
                        Ok(Some(linked))
                    })
                    .await
                {
                    Ok(linked) => {
                        previous = linked;
                        previous.is_some()
                    }
                    Err(_) => true,
                }
            } else {
                previous = None;
                false
            };
            tokio::select! {
                change = changes.changed() => {
                    if change.is_err() {
                        return;
                    }
                    previous = None;
                },
                () = self.catalog_mirrors_changed.notified() => previous = None,
                () = tokio::time::sleep(RECHECK), if recheck => {},
            }
        }
    }
}

fn has_catalog_work(writer: &ConfinedFileWriter) -> bool {
    !catalog::pending_removals(writer).is_empty() || !catalog::installed(writer).is_empty()
}
