#![cfg(target_os = "macos")]

use cate_client::DocumentConnectionState;
use cate_desktop::LocalDocumentSession;
use cate_model::{
    Batch, ClientId, DockId, Operation, PanelId, Placement, PlacementTarget, WindowId,
};
use cate_protocol::ClientDeclaration;
use std::{env, fs, os::unix::fs::FileTypeExt, path::PathBuf, time::Duration};

#[test]
#[ignore = "isolated document peer used by the signed detached panel replay"]
fn edit_the_signed_detached_panel_from_the_fixture_peer() {
    let socket = PathBuf::from(env::var_os("CATE_TEST_DETACHED_FIXTURE_SOCKET").unwrap())
        .canonicalize()
        .unwrap();
    let root = socket.ancestors().nth(4).unwrap();
    assert_eq!(root.parent().unwrap(), fs::canonicalize("/tmp").unwrap());
    assert!(
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("cate-w-")
    );
    assert_eq!(socket.file_name().unwrap(), "runtime.sock");
    assert!(fs::metadata(&socket).unwrap().file_type().is_socket());
    let panel = PanelId::new(env::var("CATE_TEST_DETACHED_FIXTURE_PANEL").unwrap()).unwrap();
    let action = env::var("CATE_TEST_DETACHED_FIXTURE_OPERATION").unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(8), async {
                let mut peer = LocalDocumentSession::new(
                    ClientId::new(format!("detached-panel-fixture-{action}")).unwrap(),
                );
                peer.connect(
                    &socket,
                    ClientDeclaration {
                        public_key: vec![3],
                        name: "Detached panel fixture peer".into(),
                        features: vec![],
                    },
                )
                .await
                .unwrap();
                while peer.core().state() != DocumentConnectionState::Live {
                    peer.step().await.unwrap();
                }
                let before = &peer.core().projection().unwrap().confirmed().document;
                let placements = before.placements().unwrap();
                let expected_main = action == "detach";
                assert!(
                    matches!(placements.get(&panel), Some(Placement::Window { window, .. })
                    if (*window == WindowId::main()) == expected_main)
                );
                let detached = WindowId::new("detached-peer-window").unwrap();
                let stack = DockId::new("detached-peer-stack").unwrap();
                let operation = match action.as_str() {
                    "detach" => Operation::MovePanel {
                        id: panel.clone(),
                        target: PlacementTarget::Window {
                            window: detached.clone(),
                            stack: stack.clone(),
                        },
                    },
                    "rename" => Operation::SetTitle {
                        id: panel.clone(),
                        title: "Renamed from main".into(),
                    },
                    "remove" => {
                        assert_eq!(before.panels[&panel].title, "Renamed from main");
                        Operation::RemovePanel { id: panel.clone() }
                    }
                    _ => panic!("unknown detached fixture operation"),
                };
                peer.submit(Batch {
                    operations: vec![operation],
                    discard: Default::default(),
                })
                .unwrap();
                loop {
                    let document = &peer.core().projection().unwrap().confirmed().document;
                    if action == "detach"
                        && document.placements().unwrap()[&panel]
                            == (Placement::Window {
                                window: detached.clone(),
                                stack: stack.clone(),
                                index: 0,
                            })
                    {
                        assert_eq!(document.windows.len(), 2);
                        break;
                    }
                    if action == "rename" && document.panels[&panel].title == "Renamed from main" {
                        assert_eq!(document.placements().unwrap(), placements);
                        break;
                    }
                    if action == "remove" && !document.panels.contains_key(&panel) {
                        assert_eq!(
                            document.windows.keys().collect::<Vec<_>>(),
                            [&WindowId::main()]
                        );
                        break;
                    }
                    peer.step().await.unwrap();
                }
            })
            .await
            .expect("the isolated runtime did not confirm the detached-panel operation");
        });
}
