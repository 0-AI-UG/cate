//! The files the app's editors show (`buffer.*`, Electron's
//! `mobile/core/buffers`): the runtime's shared buffer of each, the one the
//! desktop edits. A file outlasts its views and the connection while something
//! typed here is not in the runtime.

use super::{
    ask::{CLOSED, Failed, Workspace},
    bridge::Bridge,
    computers::Update,
};
use cate_client::verify_text_capture;
use cate_model::{TextEdit, TextMirror, text_splice};
use cate_protocol::{
    RpcErrorCode, RpcMethod,
    file_rpc::{self as rpc, FilePath, text as wire},
};
use serde_json::{Value, json};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::{mpsc, oneshot};

/// Refusals in a row after which an edit waits for the next keystroke.
const PATIENCE: u32 = 3;
const NOT_OPEN: &str = "The file is not open yet.";
const BUSY_TRIES: u32 = 5;

/// As [`Workspace::call`]. The runtime's file worker is taken for a moment now
/// and then and says so before it does anything, so that answer alone is asked
/// again with nothing changed. A lost answer never is.
async fn ask<M: RpcMethod>(link: &Workspace, params: &M::Params) -> Result<M::Output, String> {
    let mut tries = 0;
    loop {
        match link.change::<M>(params).await {
            Ok(answer) => return Ok(answer),
            Err(Failed::Refused(error))
                if tries < BUSY_TRIES
                    && error.code == RpcErrorCode::Conflict
                    && error.message == "text owner busy" =>
            {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(30) * tries).await;
            }
            Err(Failed::Refused(error)) => return Err(error.message),
            Err(Failed::Lost) => return Err(CLOSED.into()),
        }
    }
}

pub(super) type Done = oneshot::Sender<Result<(), String>>;

pub(super) enum Msg {
    /// A new connection to the workspace.
    Link(Workspace),
    /// The mirror changed.
    Edited,
    Save(Done),
    /// Answered once nothing typed here is left to send.
    Flush(Done),
    /// Settles a change on disk: `reload` it or `keep` the draft.
    Resolve(String, Done),
    /// The draft is given up with its panel.
    Discard,
}

/// What a file's views read.
#[derive(Default)]
pub(super) struct Doc {
    mirror: Option<TextMirror>,
    /// One more on every change of the text, wherever it was made.
    version: u64,
    pub(super) head: Option<wire::Head>,
    pub(super) error: Option<String>,
    /// A file deleted on disk is kept: the next save brings it back.
    pub(super) restore: bool,
    /// The views that show the text, by the app's names.
    texts: Vec<String>,
}

impl Doc {
    pub(super) fn unsent(&self) -> bool {
        self.mirror.as_ref().is_some_and(TextMirror::unsent)
    }

    pub(super) fn loading(&self) -> bool {
        self.mirror.is_none() && self.error.is_none()
    }

    pub(super) fn dirty(&self) -> bool {
        self.unsent() || self.head.as_ref().is_some_and(|head| head.dirty)
    }

    /// `changed` or `deleted` on disk under unsaved edits.
    pub(super) fn conflict(&self) -> Option<&'static str> {
        let head = self.head.as_ref()?;
        if head.external.is_some() {
            Some("changed")
        } else if head.disk_observation == wire::DiskObservation::Missing && !self.restore {
            Some("deleted")
        } else {
            None
        }
    }

    pub(super) fn edit(&mut self, from: usize, length: usize, text: &str) -> Result<u64, String> {
        if self.head.as_ref().is_some_and(|head| head.read_only) {
            return Err("This file can only be read.".into());
        }
        let mirror = self.mirror.as_mut().ok_or(NOT_OPEN)?;
        if mirror.text().len() + text.len() > wire::MAX_TEXT_BYTES as usize {
            return Err("This file is too large to edit.".into());
        }
        mirror.edit_utf16(from, length, text);
        self.version += 1;
        Ok(self.version)
    }

    pub(super) fn text(&self) -> Result<Value, String> {
        let mirror = self.mirror.as_ref().ok_or(NOT_OPEN)?;
        Ok(json!({ "text": mirror.text(), "version": self.version }))
    }

    /// Shows the text to one more view, as soon as there is one.
    pub(super) fn show(&mut self, bridge: &Bridge, view: String) {
        if let Some(mirror) = &self.mirror {
            let event = json!({ "kind": "text", "text": mirror.text(), "version": self.version });
            tell(bridge, &view, &event);
        } else if let Some(error) = &self.error {
            tell(bridge, &view, &json!({ "kind": "error", "message": error }));
        }
        self.texts.push(view);
    }

    pub(super) fn hide(&mut self, view: &str) {
        self.texts.retain(|shown| shown != view);
    }

    fn opened(&mut self, bridge: &Bridge, head: wire::Head, text: &str) {
        self.error = None;
        let Some(mirror) = &mut self.mirror else {
            self.mirror = Some(TextMirror::new(text.to_owned()));
            self.head = Some(head);
            let event = json!({ "kind": "text", "text": text, "version": self.version });
            self.texts
                .iter()
                .for_each(|view| tell(bridge, view, &event));
            return;
        };
        let before = mirror.text().to_owned();
        mirror.take(text);
        self.head = Some(head);
        if before == mirror.text() {
            return;
        }
        self.version += 1;
        let event = json!({
            "kind": "change",
            "from": self.version - 1,
            "to": self.version,
            "delta": delta(&before, mirror.text()),
        });
        self.texts
            .iter()
            .for_each(|view| tell(bridge, view, &event));
    }

    fn failed(&mut self, bridge: &Bridge, message: String) {
        // With the text on screen the error goes to the panel, not over it.
        if self.mirror.is_none() {
            let event = json!({ "kind": "error", "message": message });
            self.texts
                .iter()
                .for_each(|view| tell(bridge, view, &event));
        }
        self.error = Some(message);
    }
}

fn tell(bridge: &Bridge, view: &str, event: &Value) {
    bridge.tell(
        "view.event",
        json!({ "viewId": view, "json": event.to_string() }),
    );
}

/// What turns `old` into `new`, in the app's UTF-16 units.
fn delta(old: &str, new: &str) -> Value {
    let (start, delete, insert) = text_splice(old, new);
    let units = |text: &str| text.encode_utf16().count();
    let mut steps = Vec::new();
    if start > 0 {
        steps.push(json!({ "retain": units(&old[..start]) }));
    }
    if delete > 0 {
        steps.push(json!({ "delete": units(&old[start..start + delete]) }));
    }
    if !insert.is_empty() {
        steps.push(json!({ "insert": insert }));
    }
    Value::Array(steps)
}

pub(super) type Shared = Arc<Mutex<Doc>>;

pub(super) fn lock(doc: &Shared) -> MutexGuard<'_, Doc> {
    doc.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One open file. Dropping every sender ends its task once all is sent.
pub(super) struct File {
    pub(super) doc: Shared,
    pub(super) send: mpsc::UnboundedSender<Msg>,
}

pub(super) fn file(
    bridge: Bridge,
    path: FilePath,
    link: Option<Workspace>,
    updates: mpsc::UnboundedSender<Update>,
) -> File {
    let doc = Shared::default();
    let (send, receive) = mpsc::unbounded_channel();
    let task = Task {
        bridge,
        path,
        doc: doc.clone(),
        updates,
        link,
        opened: None,
        stale: false,
        refused: 0,
        saving: Vec::new(),
        flushing: Vec::new(),
        resolving: Vec::new(),
    };
    tokio::spawn(task.run(receive));
    File { doc, send }
}

struct Task {
    bridge: Bridge,
    path: FilePath,
    doc: Shared,
    updates: mpsc::UnboundedSender<Update>,
    link: Option<Workspace>,
    /// The buffer on this connection, once captured.
    opened: Option<wire::Head>,
    /// The runtime's text has to be read again.
    stale: bool,
    refused: u32,
    saving: Vec<Done>,
    flushing: Vec<Done>,
    resolving: Vec<(String, Done)>,
}

type Watching = Pin<Box<dyn Future<Output = Result<wire::WatchReply, String>> + Send>>;

impl Task {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Msg>) {
        let mut watching: Option<Watching> = None;
        let mut released = false;
        loop {
            while let Ok(command) = commands.try_recv() {
                if !self.take(command, &mut watching) {
                    return;
                }
            }
            if self.work().await {
                // Something changed: the panel views show it.
                let _ = self.updates.send(Update::Edited);
                continue;
            }
            // Saves and answers about a disk change need the computer.
            if self.link.is_none() {
                self.saving
                    .drain(..)
                    .chain(self.flushing.drain(..))
                    .for_each(|done| answer(done, Err(CLOSED.into())));
                self.resolving
                    .drain(..)
                    .for_each(|(_, done)| answer(done, Err(CLOSED.into())));
            }
            if released && (!lock(&self.doc).unsent() || self.refused >= PATIENCE) {
                return;
            }
            if watching.is_none()
                && let (Some(link), Some(head)) = (&self.link, &self.opened)
            {
                let (link, watch) = (
                    link.clone(),
                    wire::Watch {
                        buffer: head.buffer,
                        after: Some(head.clone()),
                    },
                );
                watching = Some(Box::pin(async move {
                    link.call::<rpc::WatchText>(&watch).await
                }));
            }
            tokio::select! {
                command = commands.recv(), if !released => match command {
                    Some(command) => {
                        if !self.take(command, &mut watching) {
                            return;
                        }
                    }
                    None => released = true,
                },
                reply = async { watching.as_mut().expect("watching").await }, if watching.is_some() => {
                    watching = None;
                    self.watched(reply);
                }
                // Released with text to send: wait out the connection.
                () = tokio::time::sleep(std::time::Duration::from_secs(1)), if released => {}
            }
        }
    }

    /// False when the file is given up.
    fn take(&mut self, command: Msg, watching: &mut Option<Watching>) -> bool {
        match command {
            Msg::Link(link) => {
                self.link = Some(link);
                self.opened = None;
                self.refused = 0;
                *watching = None;
            }
            Msg::Edited => self.refused = 0,
            Msg::Save(done) => self.saving.push(done),
            Msg::Flush(done) => self.flushing.push(done),
            Msg::Resolve(how, done) => self.resolving.push((how, done)),
            Msg::Discard => return false,
        }
        true
    }

    fn watched(&mut self, reply: Result<wire::WatchReply, String>) {
        match reply {
            Ok(wire::WatchReply::Changed(head)) => {
                let head = *head;
                let Some(known) = &self.opened else { return };
                if head.version != known.version || head.external != known.external {
                    self.stale = true;
                }
                lock(&self.doc).head = Some(head.clone());
                self.opened = Some(head);
                let _ = self.updates.send(Update::Edited);
            }
            Ok(wire::WatchReply::Unchanged) => {}
            Err(message) if message == CLOSED => self.link = None,
            Err(_) => self.opened = None,
        }
    }

    /// Does the next thing there is to do; false when there is none.
    async fn work(&mut self) -> bool {
        let Some(link) = self.link.clone() else {
            return false;
        };
        let Some(head) = self.opened.clone() else {
            // A file that did not open is tried again on the next connection.
            let error = lock(&self.doc).error.clone();
            if let Some(error) = error
                && self.refused >= PATIENCE
            {
                self.saving
                    .drain(..)
                    .chain(self.flushing.drain(..))
                    .for_each(|done| answer(done, Err(error.clone())));
                self.resolving
                    .drain(..)
                    .for_each(|(_, done)| answer(done, Err(error.clone())));
                return false;
            }
            let open = wire::Open {
                path: self.path.clone(),
            };
            let opened = match ask::<rpc::OpenText>(&link, &open).await {
                Ok(head) => self.capture(&link, head).await,
                Err(message) => Err(message),
            };
            if let Err(message) = opened {
                self.failed(message);
            }
            return true;
        };
        if self.stale {
            if let Err(message) = self.capture(&link, head).await {
                self.failed(message);
            }
            return true;
        }
        let next = if self.refused < PATIENCE {
            let mut doc = lock(&self.doc);
            doc.mirror
                .as_mut()
                .and_then(|mirror| mirror.next_edit(wire::MAX_SPLICE_BYTES))
        } else {
            None
        };
        if let Some((start, delete, insert)) = next {
            let edit = wire::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version.clone(),
                    start: start as u32,
                    delete_bytes: delete as u32,
                    insert,
                },
            };
            match link.call::<rpc::EditText>(&edit).await {
                Ok(head) => {
                    self.refused = 0;
                    if let Some(mirror) = &mut lock(&self.doc).mirror {
                        mirror.answered();
                    }
                    self.opened = Some(head);
                    self.stale = true;
                }
                // Whether it arrived shows in the next capture.
                Err(message) if message == CLOSED => self.link = None,
                Err(message) => {
                    self.refused += 1;
                    let mut doc = lock(&self.doc);
                    if let Some(mirror) = &mut doc.mirror {
                        mirror.refused();
                    }
                    if self.refused >= PATIENCE {
                        doc.failed(
                            &self.bridge,
                            format!("Your edits are only on this phone. {message}"),
                        );
                    }
                    drop(doc);
                    self.opened = None;
                }
            }
            return true;
        }
        if !self.flushing.is_empty() {
            let unsent = lock(&self.doc).unsent();
            let result = if unsent {
                Err("Your last edits have not reached the computer.".to_owned())
            } else {
                Ok(())
            };
            self.flushing
                .drain(..)
                .for_each(|done| answer(done, result.clone()));
        }
        if let Some((how, done)) = self.resolving.pop() {
            let result = self.resolve(&link, &head, &how).await;
            answer(done, result);
            return true;
        }
        if let Some(done) = self.saving.pop() {
            let result = if lock(&self.doc).unsent() {
                Err("Your last edits have not reached the computer.".into())
            } else {
                self.save(&link, &head).await
            };
            answer(done, result);
            return true;
        }
        false
    }

    fn failed(&mut self, message: String) {
        if message == CLOSED {
            self.link = None;
            return;
        }
        self.refused = PATIENCE;
        lock(&self.doc).failed(&self.bridge, message);
    }

    async fn capture(&mut self, link: &Workspace, head: wire::Head) -> Result<(), String> {
        let buffer = head.buffer;
        // A save whose outcome is open holds back the look at the disk.
        if let Some(pending) = &head.pending_save {
            let settle = wire::Save {
                buffer,
                operation: pending.operation,
            };
            ask::<rpc::ReconcileTextSave>(link, &settle).await?;
        }
        let capture = ask::<rpc::CaptureText>(link, &wire::Buffer { buffer }).await?;
        let bytes = link.download(capture.content.clone()).await;
        let _ = link.call::<rpc::Release>(&capture.content).await;
        let bytes = bytes.ok_or(CLOSED)?;
        let text = verify_text_capture(buffer, &capture, &bytes)
            .ok_or("The file did not arrive whole.")?;
        lock(&self.doc).opened(&self.bridge, capture.head.clone(), text.text);
        self.opened = Some(capture.head);
        self.stale = false;
        Ok(())
    }

    async fn resolve(
        &mut self,
        link: &Workspace,
        head: &wire::Head,
        how: &str,
    ) -> Result<(), String> {
        let Some(external) = head.external else {
            // Deleted: keeping the draft brings the file back on save.
            if how == "keep" && head.disk_observation == wire::DiskObservation::Missing {
                lock(&self.doc).restore = true;
                return Ok(());
            }
            return Err("The file no longer differs from the disk.".into());
        };
        if lock(&self.doc).unsent() {
            return Err("Your last edits have not reached the computer.".into());
        }
        let resolution = match how {
            "reload" => wire::Resolution::Reload,
            "keep" => wire::Resolution::Keep,
            _ => return Err("Unknown choice.".into()),
        };
        let resolve = wire::Resolve {
            buffer: head.buffer,
            expected: head.version.clone(),
            external,
            resolution,
        };
        let head = ask::<rpc::ResolveText>(link, &resolve).await?;
        self.capture(link, head).await
    }

    async fn save(&mut self, link: &Workspace, head: &wire::Head) -> Result<(), String> {
        let restore =
            lock(&self.doc).restore && head.disk_observation == wire::DiskObservation::Missing;
        if head.external.is_some() {
            return Err("The file changed on disk.".into());
        }
        if head.disk_observation == wire::DiskObservation::Missing && !restore {
            return Err("The file was deleted on disk.".into());
        }
        if !head.dirty && !restore {
            return Ok(());
        }
        let operation = head
            .save_counter
            .checked_add(1)
            .ok_or("This file cannot be saved again.")?;
        let prepare = wire::PrepareSave {
            recreate: restore,
            create_parents: false,
            destination: None,
            overwrite: None,
            buffer: head.buffer,
            operation,
            expected: head.version.clone(),
            baseline: head.baseline,
        };
        self.stale = true;
        ask::<rpc::PrepareTextSave>(link, &prepare).await?;
        let save = wire::Save {
            buffer: head.buffer,
            operation,
        };
        let saved = ask::<rpc::SaveText>(link, &save).await?;
        if saved.info.status != wire::SaveStatus::Saved {
            return Err("The file changed while it was saved.".into());
        }
        lock(&self.doc).restore = false;
        let buffer = wire::Buffer {
            buffer: head.buffer,
        };
        let head = ask::<rpc::TextHead>(link, &buffer).await?;
        self.capture(link, head).await
    }
}

fn answer(done: Done, result: Result<(), String>) {
    // Its asker may be gone.
    let _ = done.send(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::workspaces::Command;
    use cate_model::{TextBufferId, TextVersion};
    use cate_protocol::{Message, Reply, RpcError};

    type Heard = Arc<Mutex<Vec<(String, Value)>>>;

    /// A computer that answers `replies` in turn, and what it was asked.
    fn computer(replies: Vec<Reply>) -> (Workspace, Heard) {
        let (sender, mut asked) = mpsc::unbounded_channel();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&heard);
        tokio::spawn(async move {
            let mut replies = replies.into_iter();
            while let Some(command) = asked.recv().await {
                let Command::Call { message, done } = command else {
                    continue;
                };
                let Message::Request { method, params, .. } = message else {
                    continue;
                };
                kept.lock().unwrap().push((method, params));
                let _ = done.send(replies.next().expect("one call too many"));
            }
        });
        (Workspace(sender), heard)
    }

    fn refusal(code: RpcErrorCode, message: &str) -> Reply {
        Reply::Error(RpcError {
            code,
            message: message.into(),
        })
    }

    #[tokio::test]
    async fn a_save_the_busy_runtime_refused_is_saved_once_and_a_lost_one_is_not_asked_again() {
        let disk = wire::DiskVersion {
            bytes: 0,
            sha256: [0; 32],
        };
        let version = TextVersion {
            heads: vec![[1; 32]],
        };
        let head = wire::Head {
            buffer: TextBufferId::new([1; 16]).unwrap(),
            version: version.clone(),
            bytes: 1,
            baseline: disk,
            disk_observation: wire::DiskObservation::Present,
            external: None,
            dirty: true,
            read_only: false,
            persistence_blocked: false,
            save_counter: 0,
            pending_save: None,
        };
        let info = wire::SaveInfo {
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
            operation: 1,
            version,
            baseline: disk,
            target: disk,
            status: wire::SaveStatus::Saved,
        };
        let prepared = || rpc::PrepareTextSave::reply(&info).unwrap();
        let saved = rpc::SaveText::reply(&wire::Saved {
            info: info.clone(),
            head: head.clone(),
        })
        .unwrap();
        let busy = || refusal(RpcErrorCode::Conflict, "text owner busy");
        // What the file looks like afterwards is not this test's matter.
        let after = refusal(RpcErrorCode::Gone, "enough");
        let (link, heard) = computer(vec![busy(), prepared(), busy(), saved, after]);
        let (updates, _updated) = mpsc::unbounded_channel();
        let mut task = Task {
            bridge: Bridge::new(|_| {}),
            path: FilePath::Utf8("a".into()),
            doc: Shared::default(),
            updates,
            link: None,
            opened: None,
            stale: false,
            refused: 0,
            saving: Vec::new(),
            flushing: Vec::new(),
            resolving: Vec::new(),
        };
        assert_eq!(task.save(&link, &head).await.unwrap_err(), "enough");
        let asked = heard.lock().unwrap().clone();
        let methods: Vec<_> = asked.iter().map(|(method, _)| method.as_str()).collect();
        let (prepare, save) = (rpc::PrepareTextSave::SPEC.name, rpc::SaveText::SPEC.name);
        assert_eq!(
            methods,
            [prepare, prepare, save, save, rpc::TextHead::SPEC.name]
        );
        // The same operation both times.
        assert_eq!(asked[0].1, asked[1].1);
        assert_eq!(asked[2].1, asked[3].1);

        let lost = refusal(RpcErrorCode::DeadlineExceeded, "late");
        let (link, heard) = computer(vec![prepared(), lost]);
        assert_eq!(task.save(&link, &head).await.unwrap_err(), CLOSED);
        assert_eq!(heard.lock().unwrap().len(), 2);
    }
}
