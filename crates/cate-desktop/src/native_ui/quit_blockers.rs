//! What a quit asks about: workspaces that stop while work runs there
//! (architecture 7.4) and client-local work it would cut off, such as
//! copying dropped files.

use gpui_kit::Global;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

/// The labels of client-local work in progress, shared by every window's
/// driver and the quit prompt.
#[derive(Clone, Default)]
pub(super) struct QuitBlockers {
    held: Arc<Mutex<Held>>,
    restarting: Arc<AtomicBool>,
}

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
    /// The app ends only to start again after an update. It is back within
    /// the runtimes' grace period, so it does not leave its workspaces.
    pub fn restart(&self) {
        self.restarting.store(true, Ordering::Release);
    }

    pub fn restarting(&self) -> bool {
        self.restarting.load(Ordering::Acquire)
    }

    pub fn hold(&self, label: &'static str) -> QuitHold {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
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
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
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
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .labels
            .remove(&self.id);
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct QuitPrompt {
    pub message: String,
    pub detail: Option<String>,
    pub confirm: &'static str,
}

/// The question to ask before quitting, or `None` to quit at once.
/// `stopping` warns that workspaces stop while work runs there.
pub(super) fn quit_prompt(
    warn_before_quit: bool,
    blockers: &[&str],
    stopping: Option<(String, String)>,
) -> Option<QuitPrompt> {
    if let Some((message, mut detail)) = stopping {
        if !blockers.is_empty() {
            detail.push_str(&format!("\n\nAlso in progress: {}.", blockers.join(", ")));
        }
        return Some(QuitPrompt {
            message,
            detail: Some(detail),
            confirm: "Stop and Quit",
        });
    }
    let (message, detail) = match blockers {
        [] if warn_before_quit => ("Quit Cate?".into(), None),
        [] => return None,
        [only] => (
            format!("{only} is still in progress. Quit anyway?"),
            Some("It will be stopped.".into()),
        ),
        many => (
            format!("{} tasks are still in progress. Quit anyway?", many.len()),
            Some(many.join("\n")),
        ),
    };
    Some(QuitPrompt {
        message,
        detail,
        confirm: "Quit",
    })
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
    fn the_prompt_names_stopping_workspaces_then_local_work_then_the_generic_warning() {
        let prompt = |message: &str, detail: Option<&str>, confirm| {
            Some(QuitPrompt {
                message: message.into(),
                detail: detail.map(Into::into),
                confirm,
            })
        };
        assert_eq!(quit_prompt(false, &[], None), None);
        assert_eq!(
            quit_prompt(true, &[], None),
            prompt("Quit Cate?", None, "Quit")
        );
        for warn in [false, true] {
            assert_eq!(
                quit_prompt(warn, &["Copying dropped files"], None),
                prompt(
                    "Copying dropped files is still in progress. Quit anyway?",
                    Some("It will be stopped."),
                    "Quit"
                )
            );
        }
        assert_eq!(
            quit_prompt(false, &["Copying dropped files", "Saving a download"], None),
            prompt(
                "2 tasks are still in progress. Quit anyway?",
                Some("Copying dropped files\nSaving a download"),
                "Quit"
            )
        );
        let stopping = || Some(("Quitting stops api".into(), "Still running: npm.".into()));
        assert_eq!(
            quit_prompt(true, &[], stopping()),
            prompt(
                "Quitting stops api",
                Some("Still running: npm."),
                "Stop and Quit"
            )
        );
        assert_eq!(
            quit_prompt(false, &["Saving a download"], stopping()),
            prompt(
                "Quitting stops api",
                Some("Still running: npm.\n\nAlso in progress: Saving a download."),
                "Stop and Quit"
            )
        );
    }
}
