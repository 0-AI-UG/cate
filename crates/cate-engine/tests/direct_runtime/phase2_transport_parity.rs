use super::*;
use cate_model::TextEdit;
use cate_protocol::{ClientFeature, file_rpc::text, presence_rpc};
use std::{collections::BTreeSet, process::Stdio};
use tokio::process::{Child, Command};

async fn bridge(
    config: &EngineConfig,
    guest: &DirectIdentity,
) -> (Child, Peer<impl AsyncRead + AsyncWrite + Unpin>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .env_clear()
        .arg("bridge")
        .arg(config.runtime.workspace())
        .arg("--data-root")
        .arg(&config.data.root)
        .arg("--existing-only")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdio = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
    let connection = NegotiatedConnection::connect_client(
        stdio,
        VersionInfo::default(),
        declare(guest),
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    (child, Peer::new(connection))
}

async fn create_panel<S: AsyncRead + AsyncWrite + Unpin>(
    author: &mut Peer<S>,
    client: &str,
    counter: u64,
    name: String,
) -> PanelId {
    let id = PanelId::new(name.clone()).unwrap();
    let snapshot = author.snapshot().await;
    let stack = DockId::new("transport-fixture").unwrap();
    let count = snapshot.document.panels.len();
    let target = if count == 0 {
        PlacementTarget::Window {
            window: WindowId::main(),
            stack,
        }
    } else {
        PlacementTarget::Tab {
            stack,
            index: count,
        }
    };
    let result = author
        .call::<document::Apply>(&DocumentMutation {
            epoch: snapshot.epoch,
            base_sequence: snapshot.sequence,
            key: OperationKey {
                client: ClientId::new(client).unwrap(),
                counter,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: id.clone(),
                    panel: Panel {
                        kind: PanelKind::Surface,
                        title: name,
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target,
                }],
                discard: Default::default(),
            },
        })
        .await;
    assert!(
        matches!(result, document::DocumentRpcResult::Value(_)),
        "{result:?}"
    );
    id
}

async fn visit<S: AsyncRead + AsyncWrite + Unpin>(
    visitor: &mut Peer<S>,
    owner: &mut Peer<UnixStream>,
    guest: &DirectIdentity,
    files: &cate_engine::TextBuffers,
    route: &str,
    counter: u64,
) -> BTreeSet<ClientFeature> {
    let shared = create_panel(owner, "route-owner", counter, format!("{route}-owner")).await;
    assert!(
        visitor
            .snapshot()
            .await
            .document
            .panels
            .contains_key(&shared)
    );
    let created = create_panel(visitor, route, 1, format!("{route}-guest")).await;
    assert!(
        owner
            .snapshot()
            .await
            .document
            .panels
            .contains_key(&created)
    );

    let open = text::Open {
        path: FilePath::Utf8(format!("{route}.md")),
    };
    let initial = visitor.call::<file::OpenText>(&open).await;
    assert_eq!(owner.call::<file::OpenText>(&open).await, initial);
    let text_buffer = text::Buffer {
        buffer: initial.buffer,
    };
    let edited = visitor
        .call::<file::EditText>(&text::Edit {
            buffer: initial.buffer,
            edit: TextEdit {
                expected: initial.version,
                start: initial.bytes,
                delete_bytes: 0,
                insert: "guest\n".into(),
            },
        })
        .await
        .head;
    assert_eq!(
        owner.call::<file::TextHead>(&text_buffer).await.version,
        edited.version
    );
    let edited = owner
        .call::<file::EditText>(&text::Edit {
            buffer: initial.buffer,
            edit: TextEdit {
                expected: edited.version,
                start: edited.bytes,
                delete_bytes: 0,
                insert: "owner\n".into(),
            },
        })
        .await
        .head;
    assert_eq!(
        visitor.call::<file::TextHead>(&text_buffer).await.version,
        edited.version
    );
    assert_eq!(
        files.snapshot(initial.buffer).await.unwrap().text.text,
        "base\nguest\nowner\n"
    );

    let cursor = visitor
        .call::<presence_rpc::Update>(&presence_rpc::PresenceReport {
            report: 1,
            viewed: [created.clone()].into(),
            focused: Some(created.clone()),
            attention: presence_rpc::Attention::Active,
            active: true,
        })
        .await;
    let presence = owner
        .call::<presence_rpc::Poll>(&presence_rpc::PresencePollRequest { after: None })
        .await;
    assert_eq!(presence.cursor.epoch, cursor.epoch);
    let admitted = presence
        .entries
        .iter()
        .find(|entry| entry.device == device_id(guest.public_key()))
        .unwrap();
    assert_eq!(admitted.name, declare(guest).name);
    assert_eq!(admitted.focused.as_ref(), Some(&created));
    assert_eq!(admitted.viewed, [created].into());
    admitted.features.clone()
}

#[tokio::test]
async fn panels_text_and_declared_presence_match_across_local_machine_and_network_routes() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        for route in ["local", "machine", "network"] {
            fs::write(workspace.join(format!("{route}.md")), b"base\n").unwrap();
        }
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        assert!(
            trust
                .change(trust::TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap()
                .trusted
        );
        let files = runtime.text_buffers();
        let host = identity();
        let local_guest = identity();
        let machine_guest = identity();
        let network_guest = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(network_guest.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = local(&config, &host).await;

        let mut visitor = local(&config, &local_guest).await;
        let local_features =
            visit(&mut visitor, &mut owner, &local_guest, &files, "local", 1).await;
        drop(visitor);
        let away = create_panel(&mut owner, "route-owner", 2, "away-local".into()).await;
        let mut local_reopened = local(&config, &local_guest).await;
        assert!(
            local_reopened
                .snapshot()
                .await
                .document
                .panels
                .contains_key(&away)
        );

        let (mut child, mut visitor) = bridge(&config, &machine_guest).await;
        let machine_features = visit(
            &mut visitor,
            &mut owner,
            &machine_guest,
            &files,
            "machine",
            3,
        )
        .await;
        drop(visitor);
        assert!(child.wait().await.unwrap().success());
        let away = create_panel(&mut owner, "route-owner", 4, "away-machine".into()).await;
        let (mut child, mut machine_reopened) = bridge(&config, &machine_guest).await;
        assert!(
            machine_reopened
                .snapshot()
                .await
                .document
                .panels
                .contains_key(&away)
        );

        let (dialer, mut visitor) = direct(access.local_addr(), &host, &network_guest)
            .await
            .unwrap();
        let network_features = visit(
            &mut visitor,
            &mut owner,
            &network_guest,
            &files,
            "network",
            5,
        )
        .await;
        drop((visitor, dialer));
        let away = create_panel(&mut owner, "route-owner", 6, "away-network".into()).await;
        let (_dialer, mut network_reopened) = direct(access.local_addr(), &host, &network_guest)
            .await
            .unwrap();
        assert!(
            network_reopened
                .snapshot()
                .await
                .document
                .panels
                .contains_key(&away)
        );

        assert_eq!(local_features, [ClientFeature::Canvas].into());
        assert_eq!(machine_features, local_features);
        assert_eq!(network_features, local_features);

        let state = owner.call::<runtime_rpc::DirectAccess>(&()).await;
        let device_key = |guest: &DirectIdentity| {
            cate_protocol::pairing::format_direct_device_key(guest.public_key()).unwrap()
        };
        assert!(state.can_manage);
        assert_eq!(state.approved_devices, [device_key(&network_guest)]);
        assert!(
            local_reopened
                .call::<runtime_rpc::DirectAccess>(&())
                .await
                .can_manage
        );
        assert!(
            machine_reopened
                .call::<runtime_rpc::DirectAccess>(&())
                .await
                .can_manage
        );
        assert!(
            !network_reopened
                .call::<runtime_rpc::DirectAccess>(&())
                .await
                .can_manage
        );

        let records = config.runtime.directory().join("devices.json");
        let recorded: serde_json::Value =
            serde_json::from_slice(&fs::read(&records).unwrap()).unwrap();
        for (guest, paired) in [
            (&host, false),
            (&local_guest, false),
            (&machine_guest, false),
            (&network_guest, true),
        ] {
            let device = &recorded["devices"][device_id(guest.public_key())];
            assert_eq!(
                device["public_key"],
                serde_json::json!(guest.public_key().as_slice())
            );
            assert_eq!(device["name"], declare(guest).name);
            assert_eq!(device["paired"].as_bool().unwrap_or(false), paired);
            assert!(device["last_seen_ms"].as_u64().is_some());
        }
        // The runtime's own key is no device.
        let mut listed: Vec<_> = state
            .devices
            .iter()
            .map(|device| device.device_key.clone())
            .collect();
        let mut expected = [&local_guest, &machine_guest, &network_guest].map(device_key);
        listed.sort();
        expected.sort();
        assert_eq!(listed, expected);

        let latest = owner.snapshot().await.sequence;
        assert_eq!(
            owner.call::<document::Flush>(&()).await,
            document::DocumentRpcResult::Value(latest)
        );
        let unchanged = owner.snapshot().await;
        let revoke = |guest| runtime_rpc::DirectRevokeRequest {
            epoch: state.epoch.clone(),
            device_key: device_key(guest),
        };
        // Removing a device ends its connection, however it got in. A user of
        // the machine comes back when it connects again.
        for guest in [&local_guest, &machine_guest] {
            assert!(
                owner
                    .call::<runtime_rpc::RevokeDirectDevice>(&revoke(guest))
                    .await
            );
            assert!(
                !owner
                    .call::<runtime_rpc::RevokeDirectDevice>(&revoke(guest))
                    .await
            );
        }
        local_reopened.closed().await;
        machine_reopened.closed().await;
        assert_eq!(network_reopened.snapshot().await, unchanged);
        let left = owner.call::<runtime_rpc::DirectAccess>(&()).await;
        assert_eq!(left.devices.len(), 1);
        assert_eq!(left.devices[0].device_key, device_key(&network_guest));
        drop(local_reopened);
        drop(machine_reopened);
        assert!(child.wait().await.unwrap().success());

        let mut local_reopened = local(&config, &local_guest).await;
        let (mut child, mut machine_reopened) = bridge(&config, &machine_guest).await;
        assert!(
            owner
                .call::<runtime_rpc::RevokeDirectDevice>(&revoke(&network_guest))
                .await
        );
        network_reopened.closed().await;
        assert!(
            direct(access.local_addr(), &host, &network_guest)
                .await
                .is_err()
        );
        assert!(
            owner
                .call::<runtime_rpc::DirectAccess>(&())
                .await
                .approved_devices
                .is_empty()
        );
        assert_eq!(machine_reopened.snapshot().await, unchanged);
        assert_eq!(local_reopened.snapshot().await, unchanged);
        let remaining: serde_json::Value =
            serde_json::from_slice(&fs::read(&records).unwrap()).unwrap();
        assert!(remaining["devices"][device_id(network_guest.public_key())].is_null());
        assert!(remaining["devices"][device_id(local_guest.public_key())].is_object());
        drop(local_reopened);
        drop(machine_reopened);
        assert!(child.wait().await.unwrap().success());
        drop(owner);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("local, machine and network parity deadline");
}
