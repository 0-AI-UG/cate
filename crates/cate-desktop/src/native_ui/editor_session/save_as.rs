//! After Save As the Editor shows the saved file, like Electron. The new file
//! opens beside the source, and the Editor changes over only once its text is
//! there and the document names it, so until then nothing has left the source.
//! Text typed meanwhile waits here and becomes an unsaved draft of the new file.

use super::{
    DraftBasis, EditorCommand, EditorSession, EditorValue, ObservedSave, ObservedSavedCopy, wire,
};
use crate::native_ui::{
    editor_preview_resources::is_markdown,
    file_export,
    files::{file_title, unix_bytes},
};
use cate_desktop::{FilesView, LocalReconnectSession};
use cate_model::{TextVersion, rebase_text};
use cate_protocol::file_rpc::FilePath;
use std::sync::Arc;

const TAKEN: &str = "Could not save to that location. Choose another name.";
const NOT_OPENED: &str =
    "The copy was saved but could not be opened. This Editor still shows the original file.";

pub(super) struct Follow {
    next: EditorSession,
    /// The source's version with the text that was saved.
    copied: TextVersion,
    stage: Stage,
    check: SourceCheck,
    /// Shown to the view with the new file.
    saved: Option<ObservedSavedCopy>,
}

enum Stage {
    /// The file is written and its buffer loads.
    Opening,
    /// The runtime already holds a buffer for the file to replace, so its
    /// text changes there, where other Editors show it too.
    Replacing {
        text: Arc<str>,
        preimage: wire::DiskVersion,
        before: Option<Arc<str>>,
    },
    /// That buffer could not be saved and gets its own text back.
    Reverting(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceCheck {
    Idle,
    Wanted,
    Sent,
    Unchanged,
    Changed,
}

impl Follow {
    #[cfg(test)]
    pub(super) fn next(&mut self) -> &mut EditorSession {
        &mut self.next
    }

    pub(super) fn retry_deadline(&self) -> Option<tokio::time::Instant> {
        self.next.retry_deadline()
    }

    /// The new file's Editor has nothing on its way.
    fn at_rest(&self) -> bool {
        let next = &self.next;
        next.ready && !next.in_flight && !next.open && !next.capture && next.retry.is_none()
    }

    fn loaded(&self) -> bool {
        let next = &self.next;
        self.at_rest()
            && !next.buffer_retired
            && next.synced.is_some()
            && next.head.as_ref().is_some_and(|head| {
                !head.read_only && !head.persistence_blocked && head.pending_save.is_none()
            })
    }
}

impl EditorSession {
    /// The document decides when this Editor may show another file.
    pub fn in_panel(&mut self) {
        self.in_panel = true;
    }

    /// The file this Editor changes over to, as its panel names it.
    pub fn following(&self) -> Option<&FilePath> {
        self.follow.as_ref()?.next.snapshot.path.as_ref()
    }

    /// The same, once the Editor only waits for the document.
    pub fn saved_file(&self) -> Option<&FilePath> {
        self.follow
            .as_ref()
            .filter(|follow| {
                !self.in_flight && matches!(follow.stage, Stage::Opening) && follow.loaded()
            })
            .and_then(|follow| follow.next.snapshot.path.as_ref())
    }

    pub(super) fn changing_file(&self) -> bool {
        self.follow
            .as_ref()
            .is_some_and(|follow| matches!(follow.stage, Stage::Opening))
    }

    /// Asks the runtime whether the source still holds exactly the saved text.
    /// A check whose connection ended starts again.
    pub fn check_source(&mut self) {
        if let Some(follow) = &mut self.follow
            && follow.check != SourceCheck::Sent
        {
            follow.check = SourceCheck::Wanted;
        }
    }

    pub fn source_unchanged(&self) -> Option<bool> {
        match self.follow.as_ref()?.check {
            SourceCheck::Unchanged => Some(true),
            SourceCheck::Changed => Some(false),
            _ => None,
        }
    }

    /// Where the runtime has a file this Editor names. A worktree's Editor
    /// names it relative to that checkout.
    pub(super) fn in_workspace(&self, path: &FilePath) -> Option<FilePath> {
        let checkout = self.checkout();
        if checkout.is_empty() {
            return Some(path.clone());
        }
        let whole = [checkout, unix_bytes(path)?].concat();
        Some(match String::from_utf8(whole) {
            Ok(path) => FilePath::Utf8(path),
            Err(error) => FilePath::UnixBytes(error.into_bytes()),
        })
    }

    fn checkout(&self) -> &[u8] {
        self.snapshot
            .path
            .as_ref()
            .and_then(|shown| unix_bytes(&self.path)?.strip_suffix(unix_bytes(shown)?))
            .unwrap_or_default()
    }

    /// None for a file outside this Editor's checkout.
    fn as_shown(&self, path: &FilePath) -> Option<FilePath> {
        let checkout = self.checkout();
        if checkout.is_empty() {
            return Some(path.clone());
        }
        let rest = unix_bytes(path)?.strip_prefix(checkout)?;
        Some(match std::str::from_utf8(rest) {
            Ok(path) => FilePath::Utf8(path.into()),
            Err(_) => FilePath::UnixBytes(rest.to_vec()),
        })
    }

    pub(super) fn names_its_own_file(&self, destination: &FilePath) -> bool {
        self.snapshot
            .path
            .as_ref()
            .is_some_and(|path| path == destination || unix_bytes(path) == unix_bytes(destination))
    }

    /// Save As to the Editor's own file is an ordinary save.
    pub(super) fn save_in_place(&mut self, destination: FilePath) {
        let source = self
            .head
            .as_ref()
            .and_then(|head| self.observed_source(head));
        let (Some(source), Some(synced)) = (source, self.synced.clone()) else {
            return;
        };
        let copy = self.copy_to(destination);
        let snapshot = Arc::make_mut(&mut self.snapshot);
        snapshot.saved_as = copy;
        snapshot.error = None;
        self.request_save(Arc::new(ObservedSave {
            source,
            restore: false,
            basis: self.snapshot.draft_basis.clone(),
            revision: self.snapshot.edited_through,
            pending_edit: self.desired.is_some(),
            text: self.desired.as_deref().map_or(synced, Arc::from),
        }));
    }

    fn copy_to(&self, destination: FilePath) -> Option<ObservedSavedCopy> {
        let operation = self
            .snapshot
            .saved_as
            .as_ref()
            .map_or(0, |saved| saved.operation.wrapping_add(1));
        Some(ObservedSavedCopy {
            attachment: self.attachment?,
            buffer: self.buffer.or(self.head.as_ref().map(|head| head.buffer))?,
            operation,
            destination,
        })
    }

    /// The copy of version `copied` is written to `destination`.
    pub(super) fn follow_copy(&mut self, destination: &FilePath, copied: TextVersion) {
        if self.follow_to(destination, copied, Stage::Opening)
            && let Some(follow) = &mut self.follow
        {
            follow.saved = Arc::make_mut(&mut self.snapshot).saved_as.take();
        }
    }

    /// The runtime refused to replace `destination`. False when its buffer
    /// cannot take the text instead.
    pub(super) fn replace_open_file(
        &mut self,
        destination: &FilePath,
        copied: TextVersion,
        preimage: wire::DiskVersion,
    ) -> bool {
        self.synced.clone().is_some_and(|text| {
            let stage = Stage::Replacing {
                text,
                preimage,
                before: None,
            };
            self.follow_to(destination, copied, stage)
        })
    }

    fn follow_to(&mut self, destination: &FilePath, copied: TextVersion, stage: Stage) -> bool {
        // Cate shows PDF and Office files in other applications.
        if file_export::extension(destination).is_some() {
            return false;
        }
        let Some(shown) = self.as_shown(destination) else {
            return false;
        };
        let mut next = Self::new(destination.clone(), None);
        let snapshot = Arc::make_mut(&mut next.snapshot);
        if let Some(title) = file_title(&shown) {
            snapshot.title = title;
        }
        snapshot.path = Some(shown);
        self.capture = false;
        self.follow = Some(Box::new(Follow {
            next,
            copied,
            stage,
            check: SourceCheck::Idle,
            saved: None,
        }));
        true
    }

    /// While the new file opens, it alone uses the view's connection.
    pub(super) fn reconcile_follow(
        &mut self,
        client: &mut LocalReconnectSession,
        view: FilesView,
        ready: bool,
        resumed: bool,
    ) {
        let attachment = client.session().files().attachment();
        let changed = self.ready != ready || resumed || self.attachment != attachment;
        let result = self
            .in_flight
            .then(|| client.take_editor_result(view))
            .flatten();
        if changed {
            self.reconcile_attachment(attachment, ready, resumed, None);
        }
        let Some(follow) = &mut self.follow else {
            return;
        };
        if changed {
            follow.check = SourceCheck::Idle;
        }
        if let Some(result) = result {
            self.in_flight = false;
            if follow.check == SourceCheck::Sent {
                follow.check = match result.outcome {
                    Ok(EditorValue::Capture(source)) if source.head.version == follow.copied => {
                        SourceCheck::Unchanged
                    }
                    _ => SourceCheck::Changed,
                };
            }
        }
        if !self.in_flight
            && follow.check == SourceCheck::Wanted
            && follow.at_rest()
            && let Some(buffer) = self.buffer
        {
            let capture = EditorCommand::Capture(wire::Buffer { buffer });
            if client.submit_editor(view, capture).is_ok() {
                self.in_flight = true;
                follow.check = SourceCheck::Sent;
            } else {
                follow.check = SourceCheck::Changed;
            }
        }
        if !self.in_flight {
            follow.next.reconcile(client, view, ready, resumed);
            self.settle_follow();
        }
        if self.follow.is_none() && self.ready && !self.in_flight {
            self.drive(client, view);
        }
        self.publish_snapshot(client, view);
    }

    /// Takes the next step once the new file's Editor is at rest.
    pub(super) fn settle_follow(&mut self) {
        let Some(follow) = &mut self.follow else {
            return;
        };
        if !follow.at_rest() {
            return;
        }
        if !follow.loaded() {
            let reason = match follow.stage {
                Stage::Opening => NOT_OPENED,
                _ => TAKEN,
            };
            return self.keep_source(reason);
        }
        let next = &mut follow.next;
        let head = next.head.as_ref().expect("loaded file has a head");
        match &mut follow.stage {
            Stage::Opening => {}
            Stage::Replacing {
                text,
                preimage,
                before: before @ None,
            } => {
                if Some(head.buffer) == self.buffer {
                    return self.keep_source(TAKEN);
                }
                if head.dirty || head.external.is_some() {
                    let reason = format!(
                        "\u{201c}{}\u{201d} has unsaved changes in another Editor.",
                        next.snapshot.title
                    );
                    return self.keep_source(&reason);
                }
                if head.baseline != *preimage {
                    return self.keep_source(TAKEN);
                }
                *before = next.synced.clone();
                let text = Arc::clone(text);
                next.replace_text(text);
                return;
            }
            Stage::Replacing {
                text,
                before: Some(before),
                ..
            } => {
                if next.sending() {
                    return;
                }
                if head.dirty || next.synced.as_ref() != Some(text) {
                    let reason = next.snapshot.error.clone().unwrap_or_else(|| TAKEN.into());
                    if next.synced.as_ref() == Some(text) {
                        next.desired = Some(before.to_string());
                    }
                    follow.stage = Stage::Reverting(reason);
                    return;
                }
                let destination = next.path.clone();
                let saved = self.copy_to(destination);
                let follow = self.follow.as_mut().expect("the Editor changes over");
                follow.stage = Stage::Opening;
                follow.saved = saved;
            }
            Stage::Reverting(reason) => {
                if !next.sending() {
                    let reason = std::mem::take(reason);
                    self.keep_source(&reason);
                }
                return;
            }
        }
        if !self.in_panel {
            self.show_saved_file();
        }
    }

    fn replace_text(&mut self, text: Arc<str>) {
        let source = self
            .head
            .as_ref()
            .and_then(|head| self.observed_source(head));
        self.save = source.map(|source| {
            Arc::new(ObservedSave {
                source,
                restore: false,
                basis: self.snapshot.draft_basis.clone(),
                revision: self.snapshot.edited_through,
                pending_edit: true,
                text: Arc::clone(&text),
            })
        });
        self.desired = Some(text.to_string());
    }

    /// The Editor stays on its file and sends what was typed there.
    pub fn keep_source(&mut self, reason: &str) {
        let Some(follow) = self.follow.take() else {
            return;
        };
        if follow.saved.is_some() {
            Arc::make_mut(&mut self.snapshot).saved_as = follow.saved;
        }
        self.watch = false;
        self.capture = self.head.is_some();
        self.fail(reason.into());
        if let Some(save) = self.save.take() {
            self.last_save = None;
            self.request_save(save);
        }
    }

    /// The Editor shows the new file. Its view, cursor and keyboard stay.
    pub fn show_saved_file(&mut self) {
        if self.saved_file().is_none() {
            return;
        }
        let Some(follow) = self.follow.take() else {
            return;
        };
        let Follow {
            mut next, saved, ..
        } = *follow;
        let same_text = next.synced == self.synced;
        let shown = &self.snapshot;
        let snapshot = Arc::make_mut(&mut next.snapshot);
        snapshot.edited_through = shown.edited_through;
        snapshot.unsent = shown.unsent;
        snapshot.clipboard_root.clone_from(&shown.clipboard_root);
        // Electron shows a Markdown file's preview here. Typing that goes on
        // would lose its keyboard, so the Editor keeps the mode it has.
        snapshot.preview_visible = shown.preview_visible && is_markdown(&next.path);
        snapshot.reveal_generation = shown.reveal_generation;
        snapshot.runtime_reveal.clone_from(&shown.runtime_reveal);
        snapshot.saved_as = saved;
        if self.lost_save {
            snapshot.error.clone_from(&shown.error);
        }
        next.lost_save = self.lost_save;
        next.in_panel = self.in_panel;
        next.oversized_draft = self.oversized_draft;
        next.desired = self.desired.take();
        next.typed = self.typed.take();
        next.last_save = self.last_save.take();
        // The view still names the source's draft until it shows this state.
        next.followed_from = same_text
            .then(|| self.snapshot.draft_basis.clone())
            .flatten();
        if !same_text
            && let (Some(desired), Some(source), Some(shown)) =
                (&mut next.desired, &self.synced, &next.synced)
        {
            *desired = rebase_text(source, desired, shown);
        }
        next.save = self.save.take().map(|save| next.follow_save(save));
        *self = next;
    }

    /// A Save of the shown text that was asked for before the view showed the
    /// new file means the new file.
    pub(super) fn follow_save(&self, save: Arc<ObservedSave>) -> Arc<ObservedSave> {
        if self.followed_from.is_none() || save.basis != self.followed_from {
            return save;
        }
        let Some(source) = self
            .head
            .as_ref()
            .and_then(|head| self.observed_source(head))
        else {
            return save;
        };
        Arc::new(ObservedSave {
            source,
            restore: false,
            basis: self.snapshot.draft_basis.clone(),
            revision: save.revision,
            pending_edit: true,
            text: Arc::clone(&save.text),
        })
    }

    pub(super) fn knows_basis(&self, basis: &DraftBasis) -> bool {
        self.snapshot.draft_basis.as_ref() == Some(basis)
            || self.followed_from.as_ref() == Some(basis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::FileConnection;
    use cate_model::TextBufferId;

    fn path(path: &str) -> FilePath {
        FilePath::Utf8(path.into())
    }

    #[test]
    fn a_worktrees_editor_saves_and_follows_inside_its_checkout() {
        let mut editor = EditorSession::new(path("sub/a.txt"), None);
        assert_eq!(editor.in_workspace(&path("b.txt")), Some(path("b.txt")));

        // The runtime answered where the checkout has the file.
        editor.path = path("trees/one/sub/a.txt");
        editor.attachment = FileConnection::default().attach().ok();
        editor.buffer = TextBufferId::new([1; 16]).ok();
        let written = editor.in_workspace(&path("sub/b.txt")).unwrap();
        assert_eq!(written, path("trees/one/sub/b.txt"));
        editor.follow_copy(&written, TextVersion { heads: vec![] });
        let follow = editor.follow.as_ref().unwrap();
        assert_eq!(follow.next.path, written);
        assert_eq!(editor.following(), Some(&path("sub/b.txt")));
        assert!(editor.names_its_own_file(&FilePath::UnixBytes(b"sub/a.txt".to_vec())));
    }

    #[test]
    fn a_file_for_another_application_leaves_the_editor_on_its_text() {
        let mut editor = EditorSession::new(path("a.txt"), None);
        editor.follow_copy(&path("b.pdf"), TextVersion { heads: vec![] });
        assert!(editor.follow.is_none());
    }
}
