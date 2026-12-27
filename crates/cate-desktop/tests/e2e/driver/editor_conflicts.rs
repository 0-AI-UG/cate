//! A file that changes elsewhere while the Editor holds a draft of it.

use super::App;
use cate_client::{DocumentConnectionState, EditorCommand, EditorFailure, EditorValue};
use cate_desktop::{FilesView, LocalDocumentSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{ClientId, TextEdit};
use cate_protocol::{
    ClientDeclaration, RpcErrorCode,
    file_rpc::{FilePath, text},
};
use std::{fs, time::Duration};

impl App {
    /// Replaces the whole text of the open file by typing.
    fn retype(&mut self, text: &str) {
        self.click("AXTextArea", "File contents");
        self.key("cmd-a");
        self.text(text);
        self.wait_shown(text, true);
    }

    /// Another program writes the open file, and this answers the Editor.
    fn answer_disk(&mut self, disk: &str, answer: &str) {
        let draft = self.wait_element("AXTextArea", "File contents").value;
        let file = self.project().join("notes.txt");
        fs::write(&file, disk).unwrap();
        for choice in ["Reload", "Keep mine", "Keep both"] {
            self.wait_element("AXButton", choice);
        }
        self.wait_file(&draft);
        self.click("AXButton", answer);
        self.wait_gone("AXButton", "Reload");
        self.wait_gone("AXButton", "Keep mine");
        assert_eq!(fs::read_to_string(&file).unwrap(), disk, "{answer}");
    }

    /// The shared text of `notes.txt` at a second client, once it is
    /// `expected`. The client then writes `replacement` over it.
    fn second_client(&mut self, expected: &str, replacement: Option<&str>) {
        let data = DataPaths::new(self.fixture.root()).unwrap();
        let paths = WorkspacePaths::new(&self.project(), &data).unwrap();
        let work = async {
            let mut peer = LocalDocumentSession::new(ClientId::new("second").unwrap());
            let declaration = ClientDeclaration {
                kind: Default::default(),
                public_key: vec![9],
                name: "Second client".into(),
                features: vec![],
            };
            peer.connect(&paths.socket(), declaration).await.unwrap();
            while peer.core().state() != DocumentConnectionState::Live {
                peer.step().await.unwrap();
            }
            let path = FilePath::Utf8("notes.txt".into());
            let open = EditorCommand::Open(text::Open { path });
            let EditorValue::Head(head) = command(&mut peer, open).await else {
                panic!("the second client did not open the file")
            };
            let buffer = text::Buffer {
                buffer: head.buffer,
            };
            let head = loop {
                let capture = EditorCommand::Capture(buffer.clone());
                let EditorValue::Capture(shared) = command(&mut peer, capture).await else {
                    panic!("the second client did not read the text")
                };
                if shared.text == expected {
                    break shared.head;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            };
            if let Some(replacement) = replacement {
                let edit = EditorCommand::Edit(text::Edit {
                    buffer: head.buffer,
                    edit: TextEdit {
                        expected: head.version,
                        start: 0,
                        delete_bytes: head.bytes,
                        insert: replacement.into(),
                    },
                });
                command(&mut peer, edit).await;
            }
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { tokio::time::timeout(Duration::from_secs(10), work).await })
            .unwrap_or_else(|_| panic!("the second client never saw {expected:?}"));
    }
}

async fn command(client: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
    let view = FilesView::new(1);
    loop {
        client.submit_editor(view, command.clone()).unwrap();
        let result = loop {
            if let Some(result) = client.take_editor_result(view) {
                break result;
            }
            client.step().await.unwrap();
        };
        match result.outcome {
            Ok(value) => return value,
            // The app is changing the text just now.
            Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("the second client failed: {error:?}"),
        }
    }
}

#[test]
fn reload_keep_mine_and_keep_both_answer_a_change_on_disk_and_only_save_writes() {
    let mut app = App::start("disk-conflict", &[("notes.txt", "base\n")], None);
    let file = app.project().join("notes.txt");
    app.edit_notes();

    app.retype("dropped\n");
    app.answer_disk("Gr\u{fc}\u{df}e\nlast\n", "Reload");
    app.wait_shown("Gr\u{fc}\u{df}e\nlast\n", false);

    app.retype("mine \u{4e2d}\n");
    app.answer_disk("theirs\n", "Keep mine");
    app.wait_shown("mine \u{4e2d}\n", true);
    assert_eq!(fs::read_to_string(&file).unwrap(), "theirs\n");
    app.click("AXTextArea", "File contents");
    app.key("cmd-s");
    app.wait_shown("mine \u{4e2d}\n", false);
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine \u{4e2d}\n");

    app.retype("one\nmiddle\ntwo\n");
    app.key("cmd-s");
    app.wait_shown("one\nmiddle\ntwo\n", false);
    app.retype("ONE\nmiddle\ntwo\n");
    app.answer_disk("one\nmiddle\nTWO\n", "Keep both");
    app.wait_shown("ONE\nmiddle\nTWO\n", true);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\nmiddle\nTWO\n");
}

#[test]
fn a_draft_survives_its_folder_moving_away_and_merges_when_it_returns() {
    let mut app = App::start("folder-away", &[], None);
    let folder = app.project().join("watched");
    let away = app.project().join("away");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("notes.txt"), "one\nmiddle\ntwo\n").unwrap();
    app.click("AXButton", "Files");
    app.click("AXButton", "watched");
    app.click("AXButton", "notes.txt");
    app.wait_file("one\nmiddle\ntwo\n");
    app.retype("ONE\nmiddle\ntwo\n");

    fs::rename(&folder, &away).unwrap();
    app.wait_element("AXButton", "Save to restore");
    app.wait_file("ONE\nmiddle\ntwo\n");
    assert!(!folder.exists());

    let next = app.fixture.root().join("next");
    fs::create_dir(&next).unwrap();
    fs::write(next.join("notes.txt"), "one\nmiddle\nTWO\n").unwrap();
    fs::rename(&next, &folder).unwrap();
    app.click("AXButton", "Keep both");
    app.wait_shown("ONE\nmiddle\nTWO\n", true);
    let read = |folder: &std::path::Path| fs::read_to_string(folder.join("notes.txt")).unwrap();
    assert_eq!(read(&folder), "one\nmiddle\nTWO\n");
    assert_eq!(read(&away), "one\nmiddle\ntwo\n");
}

/// A draft over the limit of one edit waits in the app, so that a second
/// client can change the shared text meanwhile.
#[test]
fn a_draft_of_a_second_client_is_taken_or_overwritten_without_writing_the_file() {
    let mut app = App::start("shared-conflict", &[("notes.txt", "base\n")], None);
    let file = app.project().join("notes.txt");
    let long = "local draft 0123456789 abcdefghijklmnopqrstuvwxyz\n".repeat(3_000);
    app.edit_notes();
    let hold = |app: &mut App, shared: &str, theirs: &str| {
        let paste = super::DriverRequest::SetClipboard(long.clone());
        app.driver.send(&paste).unwrap();
        app.click("AXTextArea", "File contents");
        app.key("cmd-a");
        app.key("cmd-v");
        app.wait_file(&long);
        app.second_client(shared, Some(theirs));
        app.wait_element("AXButton", "Reload");
        app.wait_element("AXButton", "Keep mine");
        app.wait_file(&long);
    };

    hold(&mut app, "base\n", "theirs \u{4e2d}\n");
    app.click("AXButton", "Reload");
    app.wait_gone("AXButton", "Reload");
    app.wait_file("theirs \u{4e2d}\n");
    app.second_client("theirs \u{4e2d}\n", None);

    hold(&mut app, "theirs \u{4e2d}\n", "theirs again\n");
    app.click("AXTextArea", "File contents");
    app.key("cmd-a");
    app.text("mine\n");
    app.wait_file("mine\n");
    app.click("AXButton", "Keep mine");
    app.wait_gone("AXButton", "Keep mine");
    app.wait_shown("mine\n", true);
    app.second_client("mine\n", None);
    assert_eq!(fs::read_to_string(&file).unwrap(), "base\n");
}
