//! The machine's one network access: one listener and one set of paired
//! devices for all its workspaces.
use super::*;
use cate_desktop::{DeviceIdentity, join_direct_workspace, parse_direct_invitation};
use cate_protocol::{
    pairing::format_direct_device_key,
    push::{PushRegistration, encode_push_key},
    runtime_rpc::{self as runtime, DirectNetworkChange, DirectNetworkMode},
};
use cate_transport::{DirectDialer, DirectIdentity, DirectStream};
use std::{net::SocketAddr, os::unix::fs::PermissionsExt};

fn loopback() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

struct Device {
    desktop: DeviceIdentity,
}

impl Device {
    async fn new(machine: &Machine, name: &str) -> Self {
        let directory = machine.fixture.root().join(name);
        let desktop = DeviceIdentity::open(directory).await.unwrap();
        Self { desktop }
    }

    fn identity(&self) -> DirectIdentity {
        self.desktop.tls_identity()
    }

    /// Join with a fresh invitation; the runtime key to pin and its address.
    async fn pair(&self, machine: &Machine, control: &mut Peer) -> ([u8; 44], SocketAddr) {
        let access = control.call::<runtime::DirectAccess>(&()).await;
        let invite = control
            .call::<runtime::InviteDirectDevice>(&runtime::DirectInviteRequest {
                epoch: access.epoch,
                acknowledged: true,
                advertised_ip: None,
            })
            .await;
        let invitation = parse_direct_invitation(&invite.code).unwrap();
        let runtime_key = invitation.runtime_key;
        let record = machine.fixture.root().join(format!("record-{}", invite.id));
        join_direct_workspace(record, loopback(), invitation, &self.desktop, deadline())
            .await
            .unwrap();
        (runtime_key, access.bound.unwrap())
    }

    /// A session naming `workspace`, or the machine's without one.
    async fn dial(
        &self,
        (runtime_key, address): ([u8; 44], SocketAddr),
        workspace: Option<&str>,
    ) -> io::Result<(DirectDialer, Peer<DirectStream>)> {
        let identity = self.identity();
        let dialer = DirectDialer::bind(loopback(), &identity, runtime_key)?
            .naming(workspace.map(str::to_owned));
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: identity.public_key().to_vec(),
            name: "Paired".into(),
            features: vec![],
        };
        let connection = dialer
            .connect(address, VersionInfo::default(), declaration, deadline())
            .await?;
        Ok((dialer, Peer::new(connection)))
    }
}

#[test]
fn a_paired_device_reaches_every_workspace_it_names_and_only_what_a_device_may() {
    run(async {
        let mut machine = Machine::new();
        let one = machine.folder("one");
        let two = machine.folder("two");
        machine.direct = Some(loopback());
        machine.start();
        let mut control = machine.control().await;
        let first = control.add(&one).await;
        let second = control.add(&two).await;
        let device = Device::new(&machine, "device").await;
        let way = device.pair(&machine, &mut control).await;

        // The hello names the workspace.
        for (id, root) in [(&first, &one), (&second, &two)] {
            let (_dialer, mut peer) = device.dial(way, Some(id)).await.unwrap();
            let location = peer.call::<runtime::WorkspaceLocation>(&()).await;
            assert_eq!(location.as_deref(), Some(root.as_str()));
            // Nothing of the machine's list from inside a workspace.
            assert!(!matches!(
                peer.send::<rpc::List>(&()).await,
                Ok(Reply::Ok(_))
            ));
        }
        assert_eq!(
            device
                .dial(way, Some(&"0".repeat(32)))
                .await
                .err()
                .map(refusal),
            Some(WorkspaceRefusal::NotListed)
        );

        // Without one it is the machine's, where no device runs the host's
        // part.
        let (_dialer, mut peer) = device.dial(way, None).await.unwrap();
        assert_eq!(peer.call::<rpc::List>(&()).await.workspaces.len(), 2);
        let access = peer.call::<runtime::DirectAccess>(&()).await;
        assert!(!access.can_manage);
        let network = peer.call::<runtime::DirectNetwork>(&()).await;
        assert!(!network.can_change);
        let invite = runtime::DirectInviteRequest {
            epoch: access.epoch.clone(),
            acknowledged: true,
            advertised_ip: None,
        };
        assert_eq!(
            peer.error::<runtime::InviteDirectDevice>(&invite).await,
            RpcErrorCode::Unauthorized
        );
        assert_eq!(
            peer.error::<runtime::SetDirectNetwork>(&DirectNetworkChange {
                epoch: access.epoch.clone(),
                expected_revision: network.revision,
                mode: DirectNetworkMode::Off,
            })
            .await,
            RpcErrorCode::Unauthorized
        );
        let (_dialer, mut inside) = device.dial(way, Some(&first)).await.unwrap();
        assert_eq!(
            inside.error::<runtime::InviteDirectDevice>(&invite).await,
            RpcErrorCode::Unauthorized
        );
        // From inside a workspace too, a device may only turn Cate Connect on.
        let seen = inside.call::<runtime::DirectNetwork>(&()).await;
        let change = |revision, mode| DirectNetworkChange {
            epoch: seen.epoch.clone(),
            expected_revision: revision,
            mode,
        };
        let moved = DirectNetworkMode::Direct { bind: loopback() };
        for mode in [DirectNetworkMode::Off, moved] {
            assert_eq!(
                inside
                    .error::<runtime::SetDirectNetwork>(&change(seen.revision, mode))
                    .await,
                RpcErrorCode::Unauthorized
            );
        }
        // Turning it on passes that gate. This daemon was started on a fixed
        // address, so it still refuses, for another reason, and reaches no
        // service.
        let asked = change(seen.revision + 1, DirectNetworkMode::Connect);
        assert_ne!(
            inside.error::<runtime::SetDirectNetwork>(&asked).await,
            RpcErrorCode::Unauthorized
        );

        // A device that never paired reaches nothing.
        let stranger = Device::new(&machine, "stranger").await;
        for workspace in [None, Some(first.as_str())] {
            assert!(stranger.dial(way, workspace).await.is_err());
        }

        // Its push registration is the machine's, whichever workspace took it.
        inside
            .call::<runtime::RegisterDevicePush>(&PushRegistration {
                target: format!("apns:sandbox:{}", "ab".repeat(32)),
                key: encode_push_key(&[7; 32]),
            })
            .await;
        let (_dialer, mut other) = device.dial(way, Some(&second)).await.unwrap();
        assert!(
            other
                .call::<runtime::DevicePushStatus>(&())
                .await
                .registered
        );
        assert!(peer.call::<runtime::DevicePushStatus>(&()).await.registered);

        // Each workspace lists the machine's devices, and revoking one ends
        // every session of it.
        let key = format_direct_device_key(device.identity().public_key()).unwrap();
        let listed = other.call::<runtime::DirectAccess>(&()).await;
        assert!(listed.approved_devices.contains(&key));
        assert!(
            control
                .call::<runtime::RevokeDirectDevice>(&runtime::DirectRevokeRequest {
                    epoch: access.epoch,
                    device_key: key,
                })
                .await
        );
        peer.ended().await;
        inside.ended().await;
        other.ended().await;
        assert!(device.dial(way, None).await.is_err());
        machine.stop().await;
    });
}

#[test]
fn network_access_is_off_until_chosen_and_keeps_its_files_private_to_the_user() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        let network = control.call::<runtime::DirectNetwork>(&()).await;
        assert_eq!(network.mode, DirectNetworkMode::Off);
        assert_eq!(network.bound, None);
        assert!(network.can_change);
        // A workspace's connection knows the daemon's policy under its own
        // epoch, and changes it with that.
        let mut inside = machine.workspace(&id, 1).await.unwrap();
        let access = inside.call::<runtime::DirectAccess>(&()).await;
        let seen = inside.call::<runtime::DirectNetwork>(&()).await;
        assert_eq!(seen.epoch, access.epoch);
        let set = inside
            .call::<runtime::SetDirectNetwork>(&DirectNetworkChange {
                epoch: access.epoch.clone(),
                expected_revision: seen.revision,
                mode: DirectNetworkMode::Off,
            })
            .await;
        assert_eq!(set.epoch, access.epoch);
        drop(inside);
        machine.stop().await;

        machine.direct = Some(loopback());
        machine.start();
        let mut control = machine.control().await;
        let device = Device::new(&machine, "device").await;
        let way = device.pair(&machine, &mut control).await;
        // Joining asked the machine for its workspaces and kept the one to name.
        let record = std::fs::read_dir(machine.fixture.root())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("record-")
            })
            .unwrap();
        let record = std::fs::read_to_string(record.join("pairing.json")).unwrap();
        assert!(record.contains(&format!("\"{id}\"")), "{record}");
        let (_dialer, mut peer) = device.dial(way, Some(&id)).await.unwrap();
        peer.call::<runtime::WorkspaceLocation>(&()).await;
        let directory = machine.socket().parent().unwrap().to_owned();
        let mode = |path: &Path| {
            std::fs::symlink_metadata(path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&directory), 0o700);
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&directory).unwrap() {
            let entry = entry.unwrap();
            assert_eq!(mode(&entry.path()) & 0o077, 0, "{:?}", entry.path());
            names.push(entry.file_name().into_string().unwrap());
        }
        for file in [
            "devices.json",
            "direct-devices.json",
            "direct-host-identity.json",
            "direct-pairing-scope.json",
        ] {
            assert!(names.iter().any(|name| name == file), "{file}: {names:?}");
        }

        // The pairing is the machine's and outlives the daemon.
        machine.stop().await;
        machine.start();
        let mut control = machine.control().await;
        let bound = control.call::<runtime::DirectNetwork>(&()).await.bound;
        let (_dialer, mut peer) = device
            .dial((way.0, bound.unwrap()), Some(&id))
            .await
            .unwrap();
        peer.call::<runtime::WorkspaceLocation>(&()).await;
        machine.stop().await;
    });
}
