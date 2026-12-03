use cate_client::{DocumentConnectionState, EditorCommand, EditorFailure, EditorValue};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{ClientId, TextEdit};
use cate_protocol::{
    ClientDeclaration, RpcErrorCode,
    file_rpc::{FilePath, text},
};
use std::{path::PathBuf, time::Duration};

fn decode_text(encoded: &str) -> String {
    let (pairs, remainder) = encoded.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    let bytes = pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    String::from_utf8(bytes).unwrap()
}

async fn command(client: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
    loop {
        client.submit_editor(command.clone()).unwrap();
        let result = loop {
            if let Some(result) = client.take_editor_result() {
                break result;
            }
            client.step().await.unwrap();
        };
        match result.outcome {
            Ok(value) => return value,
            Err(EditorFailure::Remote(error))
                if error.code == RpcErrorCode::Conflict && error.message == "text owner busy" =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("native desktop peer editor command failed: {error:?}"),
        }
    }
}

#[test]
#[ignore = "private peer for the signed desktop editor conflict probe"]
fn edit_native_desktop_shared_draft() {
    super::run(async {
        let workspace =
            PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap());
        let root = workspace.parent().unwrap();
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("cate-w-")
        );
        let paths =
            WorkspacePaths::new(&workspace, &DataPaths::new(&root.join("d")).unwrap()).unwrap();
        let expected =
            decode_text(&std::env::var("CATE_TEST_DESKTOP_EDITOR_EXPECTED_HEX").unwrap());
        let replacement = std::env::var("CATE_TEST_DESKTOP_EDITOR_REPLACEMENT_HEX")
            .ok()
            .map(|encoded| decode_text(&encoded));
        let path = FilePath::Utf8("fixture-folder/fixture-shared-draft.txt".into());
        let mut peer = LocalDocumentSession::new(ClientId::new("native-editor-peer").unwrap());
        peer.connect(
            &paths.socket(),
            ClientDeclaration {
                public_key: vec![2],
                name: "Native shared-draft fixture peer".into(),
                features: vec![],
            },
        )
        .await
        .unwrap();
        while peer.core().state() != DocumentConnectionState::Live {
            peer.step().await.unwrap();
        }
        let EditorValue::Head(head) =
            command(&mut peer, EditorCommand::Open(text::Open { path })).await
        else {
            panic!("peer did not attach to the shared draft")
        };
        let buffer = text::Buffer {
            buffer: head.buffer,
        };
        let until = tokio::time::Instant::now() + Duration::from_secs(4);
        let before = loop {
            let EditorValue::Capture(capture) =
                command(&mut peer, EditorCommand::Capture(buffer.clone())).await
            else {
                panic!("peer did not capture the shared draft")
            };
            if replacement.is_some()
                || capture.text == expected
                || tokio::time::Instant::now() >= until
            {
                break capture;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        assert_eq!(before.text, expected);
        assert!(before.external.is_none());
        if let Some(replacement) = replacement {
            let EditorValue::Head(edited) = command(
                &mut peer,
                EditorCommand::Edit(text::Edit {
                    buffer: before.head.buffer,
                    edit: TextEdit {
                        expected: before.head.version.clone(),
                        start: 0,
                        delete_bytes: before.head.bytes,
                        insert: replacement.clone(),
                    },
                }),
            )
            .await
            else {
                panic!("peer did not edit the shared draft")
            };
            let EditorValue::Capture(after) =
                command(&mut peer, EditorCommand::Capture(buffer)).await
            else {
                panic!("peer did not observe its committed edit")
            };
            assert_ne!(before.head.version, edited.version);
            assert_eq!(after.head, edited);
            assert_eq!(after.text, replacement);
            assert!(after.head.dirty && after.external.is_none());
        }
    });
}
