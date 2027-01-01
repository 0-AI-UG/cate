//! Says when a settings file of this device may have changed, so that nothing
//! has to look at them again and again.

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use tokio::sync::watch;

pub struct PreferenceChanges {
    _watcher: RecommendedWatcher,
    changed: watch::Receiver<()>,
}

impl PreferenceChanges {
    /// Watches the files directly in `directory`, whoever writes them.
    pub(super) fn watch(directory: &Path) -> notify::Result<Self> {
        let (notice, changed) = watch::channel(());
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            // An error may have swallowed a change.
            if !event.is_ok_and(|event| event.kind.is_access()) {
                notice.send_replace(());
            }
        })?;
        watcher.watch(directory, RecursiveMode::NonRecursive)?;
        Ok(Self {
            _watcher: watcher,
            changed,
        })
    }

    /// Returns once something was written since the last return.
    pub async fn changed(&mut self) {
        // The sender lives as long as the watcher held here.
        let _ = self.changed.changed().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::canvas_preferences::{snapping, toggle_snapping};
    use std::time::Duration;

    #[tokio::test]
    async fn a_written_device_setting_wakes_its_reader() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let mut changes = PreferenceChanges::watch(run.root()).unwrap();
        let wanted = toggle_snapping(run.root()).unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            // The first event may come before the file is in place.
            while snapping(run.root()).unwrap() != wanted {
                changes.changed().await;
            }
            changes.changed.mark_unchanged();
            toggle_snapping(run.root()).unwrap();
            changes.changed().await;
        })
        .await
        .expect("a written setting is not noticed");
    }
}
