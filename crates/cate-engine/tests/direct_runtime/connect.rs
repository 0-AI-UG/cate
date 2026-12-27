//! Access from anywhere: the engine process with a Cate Connect service on
//! loopback. The address it names to others answers nobody, so everything
//! between the devices goes over the relay.

use super::*;
use cate_connect::{Service, ServiceConfig};
use cate_desktop::{
    ConnectionProblem, DesktopDevice, DesktopDeviceConfig, DesktopWorkspace,
    DesktopWorkspaceConnection,
};
use cate_protocol::{MethodScope, RpcErrorCode};
use cate_protocol::{
    pairing::{DirectInvitation, format_direct_device_key},
    rendezvous::ConnectService,
};
use cate_test_support::FixtureProcess;
use cate_transport::{
    pair_relay,
    rendezvous::{Rendezvous, pairing_ticket},
};
use runtime_rpc::{
    CancelDirectInvitation, ConnectState, DirectCancelInvitationRequest, DirectInviteRequest,
    DirectNetwork, DirectNetworkChange, DirectNetworkMode, DirectNetworkSnapshot,
    DirectRevokeRequest, InviteDirectDevice, RevokeDirectDevice, SetDirectNetwork,
};
use std::{num::NonZeroU16, process::Command};
use tokio::io::duplex;

/// Loopback, but nobody listens there.
const NOBODY: &str = "127.0.0.2";
const SETTLE: Duration = Duration::from_secs(12);

struct Host {
    scratch: TestRun,
    config: EngineConfig,
    service: Option<Service>,
}

impl Host {
    async fn new() -> Self {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = scratch.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"from anywhere").unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let service = Service::start(
            ServiceConfig::loopback(root.join("service")),
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        Self {
            scratch,
            config,
            service: Some(service),
        }
    }

    fn service(&self) -> &Service {
        self.service.as_ref().unwrap()
    }

    /// As after a crash: everything but the key is gone.
    async fn restart_service(&mut self) {
        let old = self.service.take().unwrap();
        let mut config =
            ServiceConfig::loopback(self.scratch.root().canonicalize().unwrap().join("service"));
        config.rendezvous = old.rendezvous;
        config.relay = old.relay;
        config.http = old.http;
        drop(old);
        self.service = Some(
            timeout(WAIT, async {
                loop {
                    match Service::start(config.clone(), Arc::new(|_| {})).await {
                        Ok(service) => return service,
                        Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                    }
                }
            })
            .await
            .unwrap(),
        );
    }

    fn named(service: &Service) -> ConnectService {
        ConnectService::new(
            *service.pin.last_chunk().unwrap(),
            "127.0.0.1",
            service.rendezvous.port(),
            service.relay.port(),
        )
        .unwrap()
    }

    fn command(&self, service: Option<&Service>) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
        command
            .env_clear()
            .env(
                "CATE_ENGINE_CONNECT_ADDRESSES",
                format!("127.0.0.1,{NOBODY}"),
            )
            .arg("serve")
            .arg(self.config.runtime.workspace())
            .arg("--data-root")
            .arg(self.config.runtime.data_root());
        if let Some(service) = service {
            command.env("CATE_CONNECT_SERVICE", Self::named(service).to_string());
        } else {
            command.env("CATE_CONNECT_SERVICE", "");
        }
        command
    }

    fn peer(&self, identity: &DirectIdentity) -> Rendezvous {
        let service = self.service();
        Rendezvous::new(service.rendezvous, service.pin, identity.clone())
    }

    async fn open(&self, identity: &DirectIdentity, route: [u8; 32]) -> RelayStream<TcpStream> {
        let service = self.service();
        open_relay_route(
            service.relay,
            service.pin,
            identity,
            route,
            Instant::now() + WAIT,
        )
        .await
        .unwrap()
    }

    /// Present the invitation through the service, as from another network.
    async fn pair(
        &self,
        guest: &DirectIdentity,
        invitation: &DirectInvitation,
        secret: [u8; 32],
    ) -> io::Result<()> {
        let ticket = pairing_ticket(
            &invitation.secret,
            &invitation.workspace,
            invitation.runtime_key,
        )
        .unwrap();
        let offer = settle(async || {
            self.peer(guest)
                .request_pairing(
                    invitation.workspace,
                    invitation.runtime_key,
                    ticket,
                    Instant::now() + WAIT,
                )
                .await
                .unwrap()
        })
        .await;
        let stream = self.open(guest, offer.route).await;
        pair_relay(
            stream,
            guest,
            invitation.runtime_key,
            |binding| hmac_sha256(&secret, &invitation.proof_message(binding)),
            Instant::now() + WAIT,
        )
        .await
    }

    async fn relayed(
        &self,
        guest: &DirectIdentity,
        invitation: &DirectInvitation,
    ) -> (relay_mux::Connection, Peer<relay_mux::Substream>) {
        let offer = settle(async || {
            self.peer(guest)
                .request_relay(
                    invitation.workspace,
                    invitation.runtime_key,
                    Instant::now() + WAIT,
                )
                .await
                .ok()
                .flatten()
        })
        .await;
        let stream = self.open(guest, offer.route).await;
        let (connection, control) = connect_relay_mux(
            stream,
            guest,
            invitation.runtime_key,
            VersionInfo::default(),
            declare(guest),
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        (connection, Peer::new(control))
    }
}

async fn settle<T>(mut ask: impl AsyncFnMut() -> Option<T>) -> T {
    timeout(SETTLE, async {
        loop {
            if let Some(value) = ask().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("access from anywhere did not settle")
}

async fn state(owner: &mut Peer<UnixStream>, expected: ConnectState) -> DirectNetworkSnapshot {
    settle(async || {
        let network = owner.call::<DirectNetwork>(&()).await;
        (network.connect == expected).then_some(network)
    })
    .await
}

fn change(current: &DirectNetworkSnapshot, mode: DirectNetworkMode) -> DirectNetworkChange {
    DirectNetworkChange {
        epoch: current.epoch.clone(),
        expected_revision: current.revision,
        mode,
    }
}

async fn invite(owner: &mut Peer<UnixStream>, network: &DirectNetworkSnapshot) -> DirectInvitation {
    let issued = owner
        .call::<InviteDirectDevice>(&DirectInviteRequest {
            epoch: network.epoch.clone(),
            acknowledged: true,
            advertised_ip: None,
        })
        .await;
    DirectInvitation::from_code(&issued.code).unwrap()
}

async fn stop(engine: &mut FixtureProcess) {
    let pid = rustix::process::Pid::from_raw(engine.id().try_into().unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(engine.wait().await.unwrap().success());
}

#[tokio::test]
async fn a_runtime_without_a_service_says_that_anywhere_is_not_set_up() {
    let host = Host::new().await;
    let mut engine = FixtureProcess::spawn(&mut host.command(None)).unwrap();
    engine.read_json("").await.unwrap();
    let mut owner = local(&host.config, &identity()).await;
    let network = owner.call::<DirectNetwork>(&()).await;
    assert_eq!(network.connect, ConnectState::NotSetUp);
    owner
        .send::<SetDirectNetwork>(&change(&network, DirectNetworkMode::Connect))
        .await
        .unwrap();
    let Some(Frame::Control(Message::Response {
        reply: Reply::Error(refused),
        ..
    })) = owner.reader.next_frame().await.unwrap()
    else {
        panic!("access from anywhere needs a service");
    };
    assert_eq!(
        Some(refused.message.as_str()),
        ConnectState::NotSetUp.problem()
    );
    assert_eq!(owner.call::<DirectNetwork>(&()).await, network);
    drop(owner);
    stop(&mut engine).await;
}

#[tokio::test]
async fn a_guest_joins_from_anywhere_until_it_is_removed_and_access_ends() {
    timeout(Duration::from_secs(90), async {
        let mut host = Host::new().await;
        let guest = identity();
        let mut engine = FixtureProcess::spawn(&mut host.command(host.service.as_ref())).unwrap();
        engine.read_json("").await.unwrap();
        let mut owner = local(&host.config, &identity()).await;
        let off = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(
            (off.mode, off.connect),
            (DirectNetworkMode::Off, ConnectState::Off)
        );
        let network = owner
            .call::<SetDirectNetwork>(&change(&off, DirectNetworkMode::Connect))
            .await;
        let port = network.bound.unwrap().port();
        let network = state(&mut owner, ConnectState::Registered).await;

        // A guest who knows the invitation but not its secret stays out, and
        // the invitation still works for the one who does.
        let invitation = invite(&mut owner, &network).await;
        assert_eq!(invitation.direct.to_string(), format!("{NOBODY}:{port}"));
        assert!(host.pair(&identity(), &invitation, [0; 32]).await.is_err());
        host.pair(&guest, &invitation, invitation.secret)
            .await
            .unwrap();
        // Paired means the service already lets it look the workspace up.
        let lookup = async |host: &Host| {
            host.peer(&guest)
                .lookup(
                    invitation.workspace,
                    invitation.runtime_key,
                    Instant::now() + WAIT,
                )
                .await
                .unwrap()
        };
        assert_eq!(lookup(&host).await.unwrap().quic, [invitation.direct]);
        let (_mux, mut joined) = host.relayed(&guest, &invitation).await;
        joined.snapshot().await;

        // Another invitation, withdrawn: its ticket opens nothing any more.
        let second = owner
            .call::<InviteDirectDevice>(&DirectInviteRequest {
                epoch: network.epoch.clone(),
                acknowledged: true,
                advertised_ip: None,
            })
            .await;
        let withdrawn = DirectInvitation::from_code(&second.code).unwrap();
        let ticket = pairing_ticket(
            &withdrawn.secret,
            &withdrawn.workspace,
            withdrawn.runtime_key,
        )
        .unwrap();
        let stranger = host.peer(&identity());
        let ask = async || {
            stranger
                .request_pairing(
                    withdrawn.workspace,
                    withdrawn.runtime_key,
                    ticket,
                    Instant::now() + WAIT,
                )
                .await
                .unwrap()
        };
        settle(ask).await;
        assert!(
            owner
                .call::<CancelDirectInvitation>(&DirectCancelInvitationRequest {
                    epoch: network.epoch.clone(),
                    id: second.id,
                })
                .await
        );
        settle(async || ask().await.is_none().then_some(())).await;

        // The service forgets everything; the runtime comes back by itself.
        host.restart_service().await;
        joined.closed().await;
        let (_mux, mut joined) = host.relayed(&guest, &invitation).await;
        joined.snapshot().await;

        // The choice and the port outlive the runtime.
        drop(owner);
        stop(&mut engine).await;
        assert!(lookup(&host).await.is_none(), "a stopped runtime withdraws");
        let mut engine = FixtureProcess::spawn(&mut host.command(host.service.as_ref())).unwrap();
        engine.read_json("").await.unwrap();
        let mut owner = local(&host.config, &identity()).await;
        let network = state(&mut owner, ConnectState::Registered).await;
        assert_eq!(network.mode, DirectNetworkMode::Connect);
        assert_eq!(network.bound.unwrap().port(), port);
        let (_mux, mut joined) = host.relayed(&guest, &invitation).await;
        joined.snapshot().await;

        assert!(
            owner
                .call::<RevokeDirectDevice>(&DirectRevokeRequest {
                    epoch: network.epoch.clone(),
                    device_key: format_direct_device_key(guest.public_key()).unwrap(),
                })
                .await
        );
        joined.closed().await;
        settle(async || lookup(&host).await.is_none().then_some(())).await;

        // Nearby takes over from Anywhere, and the service forgets the runtime.
        let invitation = invite(&mut owner, &network).await;
        host.pair(&guest, &invitation, invitation.secret)
            .await
            .unwrap();
        assert!(lookup(&host).await.is_some());
        let free = UdpSocket::bind(loopback()).await.unwrap();
        let bind = free.local_addr().unwrap();
        drop(free);
        let network = owner.call::<DirectNetwork>(&()).await;
        let nearby = owner
            .call::<SetDirectNetwork>(&change(&network, DirectNetworkMode::Direct { bind }))
            .await;
        assert_eq!(
            (nearby.bound, nearby.connect),
            (Some(bind), ConnectState::Off)
        );
        assert!(lookup(&host).await.is_none());
        let anywhere = owner
            .call::<SetDirectNetwork>(&change(&nearby, DirectNetworkMode::Connect))
            .await;
        assert_eq!(anywhere.mode, DirectNetworkMode::Connect);
        // The grant from before still stands.
        settle(async || lookup(&host).await.map(drop)).await;

        // Without the service the runtime says so and keeps running.
        host.service = None;
        state(&mut owner, ConnectState::Unreachable).await;
        drop(owner);
        stop(&mut engine).await;
    })
    .await
    .unwrap();
}

async fn refused<S: AsyncRead + AsyncWrite + Unpin>(
    peer: &mut Peer<S>,
    change: &DirectNetworkChange,
) {
    peer.send::<SetDirectNetwork>(change).await.unwrap();
    let response = timeout(WAIT, peer.reader.next_frame())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            &response,
            Some(Frame::Control(Message::Response { reply: Reply::Error(error), .. }))
                if error.code == RpcErrorCode::Unauthorized
        ),
        "a paired device changed the network: {response:?}"
    );
}

#[tokio::test]
async fn a_paired_device_may_turn_cate_connect_on_and_change_nothing_else() {
    timeout(Duration::from_secs(60), async {
        let host = Host::new().await;
        let guest = identity();
        let mut engine = FixtureProcess::spawn(&mut host.command(host.service.as_ref())).unwrap();
        engine.read_json("").await.unwrap();
        let mut owner = local(&host.config, &identity()).await;
        let network = share(&mut owner).await;
        let invitation = invite(&mut owner, &network).await;
        host.pair(&guest, &invitation, invitation.secret)
            .await
            .unwrap();
        let free = UdpSocket::bind(loopback()).await.unwrap();
        let bind = free.local_addr().unwrap();
        drop(free);
        let current = owner.call::<DirectNetwork>(&()).await;
        owner
            .call::<SetDirectNetwork>(&change(&current, DirectNetworkMode::Direct { bind }))
            .await;

        let dialer = DirectDialer::bind(loopback(), &guest, invitation.runtime_key).unwrap();
        let dial = async |address| {
            let declaration = ClientDeclaration {
                kind: Default::default(),
                public_key: guest.public_key().to_vec(),
                name: "Phone".into(),
                features: vec![],
            };
            dialer
                .connect_session(
                    address,
                    VersionInfo::default(),
                    declaration,
                    Instant::now() + WAIT,
                )
                .await
                .unwrap()
        };
        let (_connection, session) = dial(bind).await;
        let mut phone = Peer::new(session);
        let nearby = phone.call::<DirectNetwork>(&()).await;
        let port = NonZeroU16::new(bind.port()).unwrap().get();
        let elsewhere = SocketAddr::new(bind.ip(), port.wrapping_add(1));
        for mode in [
            DirectNetworkMode::Off,
            DirectNetworkMode::Direct { bind },
            DirectNetworkMode::Direct { bind: elsewhere },
        ] {
            refused(&mut phone, &change(&nearby, mode)).await;
        }

        // Its own way in ends with the nearby listener, so the reply may not
        // arrive.
        phone
            .send::<SetDirectNetwork>(&change(&nearby, DirectNetworkMode::Connect))
            .await
            .unwrap();
        let anywhere = state(&mut owner, ConnectState::Registered).await;
        assert_eq!(anywhere.mode, DirectNetworkMode::Connect);

        // Again, over the service: done, and nothing moves.
        let (_route, mut phone) = host.relayed(&guest, &invitation).await;
        let seen = phone.call::<DirectNetwork>(&()).await;
        let again = phone
            .call::<SetDirectNetwork>(&change(&seen, DirectNetworkMode::Connect))
            .await;
        assert_eq!(again.revision, anywhere.revision);
        refused(&mut phone, &change(&seen, DirectNetworkMode::Off)).await;

        // Agents' callers reach no method of this scope, and a device that
        // was never paired reaches no method at all.
        assert_eq!(
            <SetDirectNetwork as RpcMethod>::SPEC.scope,
            MethodScope::Workspace
        );
        assert!(
            host.peer(&identity())
                .request_relay(
                    invitation.workspace,
                    invitation.runtime_key,
                    Instant::now() + WAIT,
                )
                .await
                .is_ok_and(|offer| offer.is_none())
                || host
                    .peer(&identity())
                    .request_relay(
                        invitation.workspace,
                        invitation.runtime_key,
                        Instant::now() + WAIT,
                    )
                    .await
                    .is_err()
        );
        drop(owner);
        stop(&mut engine).await;
    })
    .await
    .unwrap();
}

/// Trusts the workspace, turns access from anywhere on and waits until the
/// service knows it.
async fn share(owner: &mut Peer<UnixStream>) -> DirectNetworkSnapshot {
    let trust = owner.call::<trust::Snapshot>(&()).await;
    owner
        .call::<trust::Change>(&trust::TrustChange {
            expected: trust.cursor,
            trusted: true,
        })
        .await;
    let off = owner.call::<DirectNetwork>(&()).await;
    owner
        .call::<SetDirectNetwork>(&change(&off, DirectNetworkMode::Connect))
        .await;
    state(owner, ConnectState::Registered).await
}

async fn desktop(root: &Path, service: Option<ConnectService>) -> DesktopDevice {
    let config = DesktopDeviceConfig {
        data_root: root.join("data"),
        engine_root: root.join("engines"),
        release_key: *identity().public_key(),
        client_name: "Away".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(30),
        feed: None,
        bundled_engine: None,
    };
    cate_foundation::prepare_private_directory(&config.engine_root).unwrap();
    let mut desktop = DesktopDevice::open(config).await.unwrap();
    desktop.use_connect_service(service);
    desktop
}

/// Joins like a person: the service hears of a new code within moments.
async fn join(desktop: &DesktopDevice, invitation: DirectInvitation) -> DesktopWorkspaceConnection {
    let location = DesktopWorkspace::Direct {
        scope: invitation.workspace,
        workspace: None,
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    let workspaces = desktop.workspaces();
    let pairing = workspaces.pairing();
    pairing.pair(invitation, deadline).await.unwrap();
    workspaces
        .open_saved(&location, None, deadline)
        .await
        .unwrap()
}

async fn refusal(desktop: &DesktopDevice, invitation: DirectInvitation) -> String {
    desktop
        .workspaces()
        .pairing()
        .pair(invitation, Instant::now() + Duration::from_secs(15))
        .await
        .map(drop)
        .unwrap_err()
        .to_string()
        .trim_start_matches("document transport: ")
        .to_owned()
}

/// What the card of a workspace that cannot connect says.
async fn trouble(connection: &mut DesktopWorkspaceConnection) -> ConnectionProblem {
    let client = connection.client_mut().unwrap();
    while client.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
    ConnectionProblem::from_open_error(client.failure().unwrap()).unwrap()
}

fn explanation(problem: ConnectionProblem) -> String {
    match problem {
        ConnectionProblem::Unreachable {
            explanation: Some(explanation),
            ..
        } => explanation,
        problem => panic!("{problem:?} does not explain itself"),
    }
}

#[tokio::test]
async fn a_desktop_joins_from_another_network_and_comes_back_through_the_relay() {
    timeout(Duration::from_secs(110), async {
        let mut host = Host::new().await;
        let root = host.scratch.root().canonicalize().unwrap().join("away");
        fs::create_dir(&root).unwrap();
        let mut engine = FixtureProcess::spawn(&mut host.command(host.service.as_ref())).unwrap();
        engine.read_json("").await.unwrap();
        let mut owner = local(&host.config, &identity()).await;
        let network = share(&mut owner).await;
        let invitation = invite(&mut owner, &network).await;
        let location = DesktopWorkspace::Direct {
            scope: invitation.workspace,
            workspace: None,
        };

        // Without a service the code only works on the same network.
        let stay = desktop(&root.join("without"), None).await;
        assert_eq!(
            refusal(&stay, invitation.clone()).await,
            "Not found on this network. To reach it from elsewhere, share it \"Anywhere\" on its machine."
        );

        let service = Host::named(host.service());
        let away = desktop(&root.join("with"), Some(service.clone())).await;
        let mut forged = invitation.clone();
        forged.runtime_key = *identity().public_key();
        assert_eq!(
            refusal(&away, forged).await,
            "The code was refused or expired, or its machine shares on its own network only."
        );
        let mut joined = join(&away, invitation.clone()).await;
        assert_eq!(
            desktop_file(joined.client_mut().unwrap()).await,
            b"from anywhere"
        );
        // What a page asks of localhost goes to the workspace's machine.
        let origin = TcpListener::bind(loopback()).await.unwrap();
        let port = NonZeroU16::new(origin.local_addr().unwrap().port()).unwrap();
        let page = joined.client_mut().unwrap();
        let opening = page.prepare_loopback_tunnel(port).await.unwrap();
        let channel = opening.connect().await.unwrap();
        let (proxy, application) = duplex(8192);
        let (carried, ()) = tokio::join!(
            channel.forward(proxy),
            tunnel::exchange(&origin, application)
        );
        carried.unwrap();
        // It works once.
        let late = desktop(&root.join("late"), Some(service.clone())).await;
        assert_eq!(
            refusal(&late, invitation).await,
            "The code was refused or expired, or its machine shares on its own network only."
        );

        // A restart of the service ends the connection; the next attempt
        // finds the workspace again, as does the next start of the app.
        host.restart_service().await;
        trouble(&mut joined).await;
        settle(async || {
            joined.client_mut().unwrap().retry().unwrap();
            while !matches!(
                joined.client_mut().unwrap().state(),
                ReconnectState::Live { .. }
            ) {
                if joined.client_mut().unwrap().step().await.unwrap()
                    == LocalReconnectProgress::ConnectionFailed
                {
                    return None;
                }
            }
            Some(())
        })
        .await;
        drop(joined);
        let mut away = away;
        away.finish_exit().await.unwrap();
        drop(away);
        let away = desktop(&root.join("with"), Some(service)).await;
        let open = async || {
            away.workspaces()
                .open_saved(&location, None, Instant::now() + WAIT)
                .await
                .unwrap()
        };
        let mut opened = open().await;
        assert_eq!(
            desktop_file(opened.client_mut().unwrap()).await,
            b"from anywhere"
        );

        // Removed, it is cut off, and the service tells it nothing.
        assert!(
            owner
                .call::<RevokeDirectDevice>(&DirectRevokeRequest {
                    epoch: network.epoch.clone(),
                    device_key: format_direct_device_key(
                        away.workspaces().identity().public_key()
                    )
                    .unwrap(),
                })
                .await
        );
        trouble(&mut opened).await;
        opened.client_mut().unwrap().retry().unwrap();
        assert_eq!(
            explanation(trouble(&mut opened).await),
            "Its machine is asleep or off, or shares on its own network only."
        );
        host.service = None;
        opened.client_mut().unwrap().retry().unwrap();
        assert_eq!(
            explanation(trouble(&mut opened).await),
            "Cate Connect is unreachable. Check your internet connection."
        );
        drop(opened);
        drop(owner);
        stop(&mut engine).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_reachable_workspace_connects_directly_also_at_a_new_address() {
    timeout(Duration::from_secs(60), async {
        let host = Host::new().await;
        let root = host.scratch.root().canonicalize().unwrap().join("near");
        let start = || {
            let mut command = host.command(host.service.as_ref());
            command.env("CATE_ENGINE_CONNECT_ADDRESSES", "127.0.0.1,127.0.0.1");
            FixtureProcess::spawn(&mut command).unwrap()
        };
        let mut engine = start();
        engine.read_json("").await.unwrap();
        let mut owner = local(&host.config, &identity()).await;
        let network = share(&mut owner).await;
        let first = network.bound.unwrap();
        let invitation = invite(&mut owner, &network).await;
        // Nothing listens at this service's relay port.
        let closed = TcpListener::bind(loopback()).await.unwrap();
        let service = ConnectService::new(
            *host.service().pin.last_chunk().unwrap(),
            "127.0.0.1",
            host.service().rendezvous.port(),
            closed.local_addr().unwrap().port(),
        )
        .unwrap();
        drop(closed);
        let near = desktop(&root, Some(service)).await;
        let mut forged = invitation.clone();
        forged.runtime_key = *identity().public_key();
        assert_eq!(
            refusal(&near, forged).await,
            "The workspace that answered is not the one in the code."
        );
        let mut guessed = invitation.clone();
        guessed.secret = [7; 32];
        assert_eq!(
            refusal(&near, guessed).await,
            "The code was refused or expired. Ask for a new one."
        );
        let mut joined = join(&near, invitation).await;
        assert_eq!(
            desktop_file(joined.client_mut().unwrap()).await,
            b"from anywhere"
        );
        drop(owner);
        stop(&mut engine).await;

        // Another program took the port. The service names the new one.
        let _taken = UdpSocket::bind(first).await.unwrap();
        let mut engine = start();
        engine.read_json("").await.unwrap();
        let mut owner = local(&host.config, &identity()).await;
        let network = state(&mut owner, ConnectState::Registered).await;
        assert_ne!(network.bound, Some(first));
        trouble(&mut joined).await;
        let client = joined.client_mut().unwrap();
        client.retry().unwrap();
        while !matches!(client.state(), ReconnectState::Live { .. }) {
            if client.step().await.unwrap() == LocalReconnectProgress::ConnectionFailed {
                client.retry().unwrap();
            }
        }
        assert_eq!(desktop_file(client).await, b"from anywhere");
        drop(joined);
        drop(owner);
        stop(&mut engine).await;
    })
    .await
    .unwrap();
}
