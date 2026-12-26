//! Errors the window reports, as Electron's `showError` does: one message
//! dialog after the other.

use super::{Request, WorkspacesView};
use gpui_kit::{Context, PromptLevel, Window};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Errors {
    waiting: VecDeque<String>,
    /// The worker's notice taken last, until the worker clears it.
    taken: Option<String>,
    /// The same of a failed worktree action.
    worktree: Option<String>,
}

impl Errors {
    /// A message that already waits is not added twice.
    pub fn push(&mut self, message: String) {
        if !self.waiting.contains(&message) {
            self.waiting.push_back(message);
        }
    }

    /// Takes what the worker reports for the open workspace. Returns a notice
    /// not seen before, for the worker to clear: the same error can then be
    /// reported again.
    pub fn take(&mut self, notice: Option<String>) -> Option<String> {
        if notice == self.taken {
            return None;
        }
        self.taken.clone_from(&notice);
        if let Some(message) = &notice {
            self.push(message.clone());
        }
        notice
    }

    /// Takes the worktree session's last error; true when it is a new one.
    pub fn take_worktree(&mut self, error: Option<&String>) -> bool {
        if self.worktree.as_ref() == error {
            return false;
        }
        self.worktree = error.cloned();
        if let Some(message) = error {
            self.push(message.clone());
        }
        error.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }
}

impl WorkspacesView {
    pub(super) fn show_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.errors.push(message.into());
        cx.notify();
    }

    /// Shows the next error unless the window already asks something. The
    /// answer draws the window again, which shows the one after it.
    pub(super) fn show_next_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_prompt() {
            return;
        }
        let Some(message) = self.errors.waiting.pop_front() else {
            return;
        };
        let answer = window.prompt(PromptLevel::Critical, &message, None, &["OK"], cx);
        cx.spawn(async move |view, cx| {
            let _ = answer.await;
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// Takes the worker's notice and lets the worker clear it.
    pub(super) fn take_notice(&mut self, notice: Option<String>) {
        if let Some(seen) = self.errors.take(notice) {
            let _ = self.requests.try_send(Request::NoticeSeen(seen));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_shows_once_until_the_worker_cleared_it() {
        let mut errors = Errors::default();
        let failed = || Some("Could not save.".to_owned());
        assert_eq!(errors.take(failed()), failed());
        // Other changes carry the same notice until the worker answers.
        assert_eq!(errors.take(failed()), None);
        assert_eq!(errors.waiting.len(), 1);
        errors.waiting.clear();
        assert_eq!(errors.take(None), None);
        assert_eq!(errors.take(failed()), failed());
        assert_eq!(errors.waiting, ["Could not save."]);
        // The same message does not wait twice.
        errors.push("Could not save.".into());
        errors.push("Could not open.".into());
        assert_eq!(errors.waiting, ["Could not save.", "Could not open."]);
    }
}
