use cate_engine::EngineConfig;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
    file_rpc::FilePath,
    terminal_rpc::{Launch, LaunchOutcome, LaunchPalette, LaunchRequest, SessionState, Sessions},
    terminal_screen::Size,
};
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[test]
#[ignore = "launches the source command on the private engine for signed desktop verification"]
fn launch_native_desktop_command_fixture() {
    super::run(async {
        let root = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
        let workspace =
            PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap());
        let temporary = Path::new("/tmp").canonicalize().unwrap();
        assert_eq!(root.parent(), Some(temporary.as_path()));
        assert!(
            root.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("cate-w-")
        );
        assert_eq!(workspace.parent(), Some(root.as_path()));
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let connection = NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "Native desktop fixture".into(),
                features: vec![],
            },
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (mut reader, mut writer) = connection.into_parts();
        macro_rules! call {
            ($method:ty, $id:expr, $params:expr) => {{
                writer
                    .enqueue(&Frame::Control(<$method>::request($id, $params).unwrap()))
                    .unwrap();
                writer.flush().await.unwrap();
                let Some(Frame::Control(Message::Response {
                    id,
                    reply: Reply::Ok(value),
                })) = reader.next_frame().await.unwrap()
                else {
                    panic!("fixture engine did not accept the terminal request");
                };
                assert_eq!(id, $id);
                <$method>::decode_output(value).unwrap()
            }};
        }
        let catalog = call!(Sessions, 1, &());
        let source = catalog
            .sessions
            .iter()
            .find(|session| session.id.panel.as_str() == "fixture-terminal")
            .expect("seeded native terminal panel");
        assert_eq!(source.state, SessionState::Idle);
        let witness = root.join("terminal-command-runs");
        assert!(!witness.exists());
        let request = LaunchRequest {
            session: source.id.clone(),
            operation: source.launch_operation.checked_add(1).unwrap(),
            program: FilePath::Utf8("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "printf x >> \"$1\" || exit 1; printf 'CATECOMMANDOUTPUT\\n'; exit 7".into(),
                "fixture".into(),
                witness.to_str().unwrap().into(),
            ],
            environment: Default::default(),
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 64,
            palette: LaunchPalette {
                ansi: [[0; 3]; 16],
                foreground: [229; 3],
                background: [0; 3],
                cursor: [229; 3],
            },
        };
        let launched = call!(Launch, 2, &request);
        assert!(launched.matches(&request));
        let LaunchOutcome::Started { terminal } = launched.outcome else {
            panic!("fixture command did not start");
        };
        for id in 3.. {
            let catalog = call!(Sessions, id, &());
            let current = catalog
                .sessions
                .iter()
                .find(|session| session.id == source.id)
                .expect("source command session");
            assert_eq!(current.terminal, Some(terminal));
            if current.state == SessionState::Exited && current.can_continue {
                assert_eq!(std::fs::read(witness).unwrap(), b"x");
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });
}
