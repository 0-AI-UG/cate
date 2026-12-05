use super::*;
use cate_desktop::{
    forget_direct_workspace, format_direct_invitation, join_direct_workspace,
    parse_direct_invitation, restore_direct_workspace,
};
use cate_protocol::pairing::DirectInvitation;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn portable_pairing_binds_invitation_metadata_and_restores_after_restart() {
    timeout(Duration::from_secs(22), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"paired workspace").unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host_dir = runtime.endpoint().paths().directory().to_owned();
        let grants_path = host_dir.join("direct-devices.json");
        let scope_path = host_dir.join("direct-pairing-scope.json");
        assert!(!scope_path.exists());
        let host = identity();
        let device_path = scratch.root().join("device");
        let record_dir = scratch.root().join("pairing");
        let record_path = record_dir.join("pairing.json");
        let device = DeviceIdentity::open(device_path.clone()).await.unwrap();
        let wrong_device = DeviceIdentity::open(scratch.root().join("other"))
            .await
            .unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let address = access.local_addr();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let offer = access.invite_portable(None).unwrap();
        let scope = offer.workspace;
        assert_eq!(offer.direct, address);
        assert_eq!(offer.runtime_key, *host.public_key());
        assert_ne!(offer.endpoint, offer.direct);
        let deadline = || Instant::now() + WAIT;

        // A wrong code is refused and leaves the real one redeemable.
        for tamper in [
            (|invitation: &mut DirectInvitation| invitation.workspace[0] ^= 1)
                as fn(&mut DirectInvitation),
            |invitation| invitation.secret[0] ^= 1,
        ] {
            let mut tampered = offer.clone();
            tamper(&mut tampered);
            assert!(
                join_direct_workspace(
                    record_dir.clone(),
                    loopback(),
                    tampered,
                    &device,
                    Instant::now() + Duration::from_millis(500),
                )
                .await
                .is_err()
            );
        }
        assert!(!record_path.exists());
        assert!(!grants_path.exists());

        let code = format_direct_invitation(&offer).unwrap();
        assert!(parse_direct_invitation(&format!("{code}=")).is_err());
        assert!(parse_direct_invitation(&code[..code.len() - 1]).is_err());
        let endpoint = join_direct_workspace(
            record_dir.clone(),
            loopback(),
            parse_direct_invitation(&code).unwrap(),
            &device,
            deadline(),
        )
        .await
        .unwrap();
        // The code works once: another device cannot reuse it.
        assert!(
            join_direct_workspace(
                scratch.root().join("reused-pairing"),
                loopback(),
                parse_direct_invitation(&code).unwrap(),
                &wrong_device,
                Instant::now() + Duration::from_millis(500),
            )
            .await
            .is_err()
        );
        let declaration = |device: &DeviceIdentity| {
            device
                .declaration("Portable pairing fixture".into(), vec![])
                .unwrap()
        };
        let session = |device: &DeviceIdentity, endpoint| {
            LocalReconnectSession::network(
                LocalDocumentSession::new(device.client_id().clone()),
                endpoint,
                declaration(device),
            )
        };
        let mut first = session(&device, endpoint);
        assert_eq!(desktop_file(&mut first).await, b"paired workspace");
        drop(first);
        let bytes = fs::read(&record_path).unwrap();
        let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let mut fields: Vec<_> = record
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            ["device_key", "direct", "format", "runtime_key", "workspace"]
        );
        assert_eq!(
            fs::metadata(&record_path).unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(
            fs::metadata(&scope_path).unwrap().permissions().mode() & 0o077,
            0
        );
        let scope_bytes = fs::read(&scope_path).unwrap();
        assert_eq!(
            fs::metadata(&grants_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let grant_bytes = fs::read(&grants_path).unwrap();
        let grants: serde_json::Value = serde_json::from_slice(&grant_bytes).unwrap();
        assert_eq!(
            grants["approved"],
            serde_json::json!([device.public_key().as_slice()])
        );

        // The host can recover a missed client save with a fresh invitation
        // for the exact same approved device, without editing its live grant.
        assert!(
            forget_direct_workspace(record_dir.clone(), scope, &device)
                .await
                .unwrap()
        );
        assert!(!record_path.exists());
        let retry = timeout(WAIT, async {
            loop {
                match access.invite_portable(None) {
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        tokio::time::sleep(Duration::from_millis(10)).await
                    }
                    result => break result.unwrap(),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(retry.workspace, scope);
        let retry_code = format_direct_invitation(&retry).unwrap();
        let _ = join_direct_workspace(
            record_dir.clone(),
            loopback(),
            parse_direct_invitation(&retry_code).unwrap(),
            &device,
            deadline(),
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&record_path).unwrap(), bytes);
        assert_eq!(fs::read(&grants_path).unwrap(), grant_bytes);
        let recovered_endpoint =
            restore_direct_workspace(record_dir.clone(), loopback(), scope, &device)
                .await
                .unwrap()
                .unwrap();
        let mut recovered_session = session(&device, recovered_endpoint);
        assert_eq!(
            desktop_file(&mut recovered_session).await,
            b"paired workspace"
        );
        drop(recovered_session);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let mut wrong_scope = scope;
        wrong_scope[0] ^= 1;
        let wrong =
            restore_direct_workspace(record_dir.clone(), loopback(), wrong_scope, &device).await;
        assert_eq!(wrong.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        let wrong =
            restore_direct_workspace(record_dir.clone(), loopback(), scope, &wrong_device).await;
        assert_eq!(wrong.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        drop(device);

        let mut runtime = config.start_local_terminals().await.unwrap();
        let restored_access = timeout(WAIT, async {
            loop {
                match runtime.configure_direct(address, &host).await {
                    Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                        tokio::time::sleep(Duration::from_millis(10)).await
                    }
                    result => break result.unwrap(),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(restored_access.local_addr(), address);
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let device = DeviceIdentity::open(device_path).await.unwrap();
        let endpoint = restore_direct_workspace(record_dir.clone(), loopback(), scope, &device)
            .await
            .unwrap()
            .unwrap();
        let mut reopened = session(&device, endpoint);
        assert_eq!(desktop_file(&mut reopened).await, b"paired workspace");
        assert_eq!(fs::read(&record_path).unwrap(), bytes);
        drop(reopened);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        // Occupy the old address so the next runtime must advertise a new one.
        let stale = timeout(WAIT, async {
            loop {
                match UdpSocket::bind(address).await {
                    Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                        tokio::time::sleep(Duration::from_millis(10)).await
                    }
                    result => break result.unwrap(),
                }
            }
        })
        .await
        .unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let changed = access.local_addr();
        assert_ne!(changed, stale.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let offer = access.invite_portable(None).unwrap();
        assert_eq!(offer.workspace, scope);
        assert_eq!(offer.direct, changed);
        join_direct_workspace(record_dir.clone(), loopback(), offer, &device, deadline())
            .await
            .unwrap();
        let endpoint = restore_direct_workspace(record_dir.clone(), loopback(), scope, &device)
            .await
            .unwrap()
            .unwrap();
        let mut moved = session(&device, endpoint);
        assert_eq!(desktop_file(&mut moved).await, b"paired workspace");
        drop(moved);
        let mut expected = record;
        expected["direct"] = serde_json::json!(changed);
        let refreshed: serde_json::Value =
            serde_json::from_slice(&fs::read(record_path).unwrap()).unwrap();
        assert_eq!(refreshed, expected);
        assert_eq!(fs::read(&grants_path).unwrap(), grant_bytes);
        assert_eq!(fs::read(scope_path).unwrap(), scope_bytes);
        assert!(
            forget_direct_workspace(record_dir.clone(), scope, &device)
                .await
                .unwrap()
        );
        assert!(
            restore_direct_workspace(record_dir, loopback(), scope, &device)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read(grants_path).unwrap(), grant_bytes);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}
