//! Client-local work that quitting would cut off (legacy `quitBlockers`).
//! Quitting closes windows and connections only. Workspace work keeps
//! running under its runtime's policy (architecture 7.4), so only work in
//! this process, such as copying dropped files, blocks a quit.

use gpui_kit::Global;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

/// The labels of client-local work in progress, shared by every window's
/// driver and the quit prompt.
#[derive(Clone, Default)]
pub(super) struct QuitBlockers(Arc<Mutex<Held>>);

#[derive(Default)]
struct Held {
    next: u64,
    labels: BTreeMap<u64, &'static str>,
}

impl Global for QuitBlockers {}

/// Holds its label until dropped.
pub(super) struct QuitHold {
    blockers: QuitBlockers,
    id: u64,
}

impl QuitBlockers {
    pub fn hold(&self, label: &'static str) -> QuitHold {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let id = held.next;
        held.next += 1;
        held.labels.insert(id, label);
        QuitHold {
            blockers: self.clone(),
            id,
        }
    }

    /// Distinct labels in the order they were first held.
    pub fn labels(&self) -> Vec<&'static str> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut labels = Vec::new();
        for label in held.labels.values() {
            if !labels.contains(label) {
                labels.push(*label);
            }
        }
        labels
    }
}

impl Drop for QuitHold {
    fn drop(&mut self) {
        self.blockers
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .labels
            .remove(&self.id);
    }
}

/// The question to ask before quitting (legacy `decideQuitPrompt`): message
/// and detail, or `None` to quit at once.
pub(super) fn quit_prompt(
    warn_before_quit: bool,
    blockers: &[&str],
) -> Option<(String, Option<String>)> {
    match blockers {
        [] if warn_before_quit => Some(("Quit Cate?".into(), None)),
        [] => None,
        [only] => Some((
            format!("{only} is still in progress. Quit anyway?"),
            Some("It will be stopped. Workspaces keep running.".into()),
        )),
        many => Some((
            format!("{} tasks are still in progress. Quit anyway?", many.len()),
            Some(many.join("\n")),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_work_is_named_until_released() {
        let blockers = QuitBlockers::default();
        assert!(blockers.labels().is_empty());
        let copying = blockers.hold("Copying dropped files");
        let again = blockers.clone().hold("Copying dropped files");
        let saving = blockers.hold("Saving a download");
        assert_eq!(
            blockers.labels(),
            ["Copying dropped files", "Saving a download"]
        );
        drop(copying);
        drop(saving);
        assert_eq!(blockers.labels(), ["Copying dropped files"]);
        drop(again);
        assert!(blockers.labels().is_empty());
    }

    #[test]
    fn the_prompt_names_in_progress_work_before_the_generic_warning() {
        assert_eq!(quit_prompt(false, &[]), None);
        assert_eq!(quit_prompt(true, &[]), Some(("Quit Cate?".into(), None)));
        for warn in [false, true] {
            assert_eq!(
                quit_prompt(warn, &["Copying dropped files"]),
                Some((
                    "Copying dropped files is still in progress. Quit anyway?".into(),
                    Some("It will be stopped. Workspaces keep running.".into())
                ))
            );
        }
        assert_eq!(
            quit_prompt(false, &["Copying dropped files", "Saving a download"]),
            Some((
                "2 tasks are still in progress. Quit anyway?".into(),
                Some("Copying dropped files\nSaving a download".into())
            ))
        );
    }
}
