//! The computers this phone is paired with: the list it keeps, one connection
//! to each that says what the computer has, and pairing with a new one
//! (Electron `mobile/core/computers` over `client/machines`).

use super::links::{NewPanel, SpotRequest};
use super::{actions::NOT_CONNECTED, bridge::Bridge, words, workspaces};
use cate_client::{
    ComputerState, ComputerTarget, Computers, ComputersFile, Redial, computer_of, lost,
    pairing_invitation,
};
use cate_model::PanelId;
use cate_protocol::{
    ClientDeclaration, Compatibility, VersionInfo,
    push::{PushRegistration, PushStatus},
    rendezvous::ConnectService,
    runtime_rpc,
    workspaces_rpc::{self as rpc, WorkspaceEntry},
};
use cate_transport::{
    DirectIdentity, Nearby, NetworkWorkspaceEndpoint, call_method, discovery_hint, pairing_failure,
    redeem_anywhere,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::Instant,
};

const DOCUMENT: &str = "computers";
const PUSH_RETRY: Duration = Duration::from_secs(15);
/// Time to redeem a code, wherever its computer is.
const PAIRING: Duration = Duration::from_secs(20);
/// How long the app looks for a computer on this network.
const BROWSE: Duration = Duration::from_millis(1500);
/// What a task of this list found out.
pub(super) enum Update {
    Followed {
        key: String,
        /// The follower that says it; one since replaced is not heard.
        follower: u64,
        news: News,
    },
    Paired {
        call: u64,
        paired: Result<ComputerTarget, String>,
    },
    Workspace {
        id: String,
        /// The connection that says it.
        number: u64,
        news: workspaces::News,
    },
    /// A call answered by a task; `closes` is a workspace it ended.
    Answer {
        call: u64,
        result: Result<Value, String>,
        closes: Option<String>,
    },
    /// A link's new panel waits for the person to pick its spot.
    AskSpot {
        call: u64,
        request: SpotRequest,
        new: NewPanel,
    },
    /// An open file or a panel changed.
    Edited,
    /// An editor shows the line a link named.
    Reveal {
        workspace: String,
        panel: PanelId,
        line: u32,
        column: Option<u32>,
    },
    /// A tapped push waited long enough for its workspace to be named.
    Waited(u64),
}

impl Update {
    /// The answer to an action: done, or why not.
    pub(super) fn answer(call: u64, failed: Option<String>) -> Self {
        let result = match failed {
            None => json!({ "ok": true }),
            Some(message) => json!({ "ok": false, "message": message }),
        };
        Self::Answer {
            call,
            result: Ok(result),
            closes: None,
        }
    }
}

/// A connected computer, to ask it something.
pub(super) struct Remote {
    endpoint: NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
    pub(super) updates: mpsc::UnboundedSender<Update>,
}

impl Remote {
    pub(super) async fn ask<M: cate_protocol::RpcMethod>(
        &self,
        params: &M::Params,
    ) -> Result<M::Output, String> {
        let asked = async {
            let mut session = self.endpoint.dial(self.declaration.clone()).await?;
            let (read, write) = (&mut session.read, &mut session.write);
            let output = call_method::<M>(read, write, 1, params).await?;
            let _ = call_method::<runtime_rpc::Leave>(read, write, 2, &()).await;
            output.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Update Cate on the computer to do this.",
                )
            })
        };
        asked.await.map_err(|error: io::Error| error.to_string())
    }
}

pub(super) enum News {
    State(ComputerState),
    /// It speaks another protocol, and is the newer one of the two or not.
    Incompatible {
        version: String,
        newer: bool,
    },
    Listed {
        name: Option<String>,
        workspaces: Vec<WorkspaceEntry>,
    },
    Power(runtime_rpc::PowerSnapshot),
    Push(PushStatus),
}

/// Who this phone is to a computer, and how it reaches one.
#[derive(Clone)]
pub(super) struct Dialer {
    pub(super) identity: DirectIdentity,
    pub(super) declaration: ClientDeclaration,
    pub(super) service: Option<ConnectService>,
    pub(super) bridge: Bridge,
}

impl Dialer {
    fn endpoint(&self, target: &ComputerTarget) -> io::Result<NetworkWorkspaceEndpoint> {
        let ComputerTarget::Paired {
            scope,
            runtime_key,
            direct,
        } = target
        else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a phone reaches only computers it paired with",
            ));
        };
        let runtime: [u8; 44] = runtime_key.as_slice().try_into().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid stored runtime key")
        })?;
        let (bind, identity) = (bind(*direct), self.identity.clone());
        let endpoint = match &self.service {
            Some(service) => NetworkWorkspaceEndpoint::from_anywhere(
                bind,
                *direct,
                runtime,
                identity,
                *scope,
                service,
                #[cfg(target_os = "macos")]
                None,
            )?,
            None => NetworkWorkspaceEndpoint::direct(bind, *direct, runtime, identity)?,
        };
        Ok(endpoint.with_nearby(self.nearby(&runtime)))
    }

    /// The app browses this network for what the computer advertises.
    fn nearby(&self, runtime: &[u8; 44]) -> Arc<Nearby> {
        let (bridge, hint) = (self.bridge.clone(), discovery_hint(runtime));
        Arc::new(move || {
            let (bridge, hint) = (bridge.clone(), hint.clone());
            Box::pin(async move {
                let params = json!({ "machineId": hint, "timeoutMs": BROWSE.as_millis() as u64 });
                let found: Vec<String> = bridge
                    .ask("mdns.discover", params)
                    .await
                    .unwrap_or_default();
                found.iter().filter_map(|one| one.parse().ok()).collect()
            })
        })
    }
}

fn bind(address: SocketAddr) -> SocketAddr {
    if address.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    }
}

struct Follower {
    number: u64,
    wake: watch::Sender<()>,
    endpoint: NetworkWorkspaceEndpoint,
    task: JoinHandle<()>,
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct Machines {
    list: Computers,
    followers: BTreeMap<String, Follower>,
    /// How each connected computer keeps itself awake.
    power: BTreeMap<String, runtime_rpc::PowerSnapshot>,
    /// How this phone's pushes stand at each connected computer.
    push: BTreeMap<String, PushStatus>,
    /// Where this phone's pushes go, once the app said.
    push_device: watch::Sender<Option<PushRegistration>>,
    /// Computers that speak a newer protocol than this app.
    newer: std::collections::BTreeSet<String>,
    dialer: Dialer,
    updates: mpsc::UnboundedSender<Update>,
    next: u64,
}

impl Machines {
    /// Reads the list and starts following every computer on it.
    pub(super) async fn load(
        dialer: Dialer,
        updates: mpsc::UnboundedSender<Update>,
    ) -> Result<Self, String> {
        let stored: Option<String> = dialer
            .bridge
            .ask("device.get", json!({ "name": DOCUMENT }))
            .await?;
        let file = stored
            .and_then(|json| serde_json::from_str::<ComputersFile>(&json).ok())
            .filter(ComputersFile::valid)
            .unwrap_or_default();
        let mut machines = Self {
            list: Computers::new(file, false),
            followers: BTreeMap::new(),
            power: BTreeMap::new(),
            push: BTreeMap::new(),
            push_device: watch::Sender::new(None),
            newer: Default::default(),
            dialer,
            updates,
            next: 0,
        };
        for computer in machines.list.computers() {
            machines.follow(&computer.key);
        }
        Ok(machines)
    }

    pub(super) fn list(&self) -> &Computers {
        &self.list
    }

    pub(super) fn connection(&self, key: &str) -> words::Connection {
        words::computer(
            self.list
                .computer(key)
                .and_then(|computer| computer.state)
                .as_ref(),
            self.newer.contains(key),
            std::time::Instant::now(),
        )
    }

    /// Connected, so its list is what it says now.
    pub(super) fn live(&self, key: &str) -> bool {
        self.list
            .computer(key)
            .is_some_and(|computer| computer.live)
    }

    /// `PowerState`, while connected.
    pub(super) fn power(&self, key: &str) -> Option<Value> {
        let power = self.power.get(key).filter(|_| self.live(key))?;
        let requested = power.mode != runtime_rpc::KeepAwake::Off;
        Some(json!({
            "requested": requested,
            "endsAt": power.expires_at_ms,
            "busy": power.automatic,
            "holding": requested || power.automatic,
        }))
    }

    /// `PushStatus`, while connected.
    pub(super) fn push(&self, key: &str) -> Option<Value> {
        let push = self.push.get(key).filter(|_| self.live(key))?;
        serde_json::to_value(push).ok()
    }

    /// Every computer is told, now and whenever it is connected again.
    pub(super) fn set_push_device(&self, device: PushRegistration) {
        self.push_device.send_replace(Some(device));
    }

    /// For what changes whether a computer can push.
    pub(super) fn push_refresh(&self) -> watch::Sender<Option<PushRegistration>> {
        self.push_device.clone()
    }

    /// A computer that is being forgotten sends nothing more.
    pub(super) fn unregister_push(&self, key: &str) {
        if let Ok(remote) = self.remote(key) {
            tokio::spawn(async move {
                // One that is gone drops the target when delivery fails.
                let _ = remote.ask::<runtime_rpc::UnregisterDevicePush>(&()).await;
            });
        }
    }

    pub(super) fn remote(&self, key: &str) -> Result<Remote, String> {
        let follower = self.followers.get(key).filter(|_| self.live(key));
        Ok(Remote {
            endpoint: follower.ok_or(NOT_CONNECTED)?.endpoint.clone(),
            declaration: self.declaration(),
            updates: self.updates(),
        })
    }

    pub(super) fn bridge(&self) -> Bridge {
        self.dialer.bridge.clone()
    }

    pub(super) fn declaration(&self) -> ClientDeclaration {
        self.dialer.declaration.clone()
    }

    pub(super) fn updates(&self) -> mpsc::UnboundedSender<Update> {
        self.updates.clone()
    }

    /// A way of its own to the computer of this workspace.
    pub(super) fn workspace_endpoint(
        &self,
        workspace: &str,
    ) -> Result<NetworkWorkspaceEndpoint, String> {
        let target = self
            .list
            .target(computer_of(workspace))
            .ok_or("This phone does not know the computer.")?;
        self.dialer
            .endpoint(target)
            .map_err(|error| error.to_string())
    }

    fn follow(&mut self, key: &str) {
        let Some(target) = self.list.target(key) else {
            return;
        };
        self.next += 1;
        let number = self.next;
        let (wake, asked) = watch::channel(());
        let endpoint = match self.dialer.endpoint(target) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let message = error.to_string();
                self.list.set_state(
                    key,
                    Some(ComputerState::Refused {
                        message,
                        unpaired: true,
                    }),
                );
                return;
            }
        };
        let task = tokio::spawn(follow(
            key.to_owned(),
            number,
            endpoint.clone(),
            self.declaration(),
            self.updates(),
            asked,
            self.push_device.subscribe(),
        ));
        self.followers.insert(
            key.to_owned(),
            Follower {
                number,
                wake,
                endpoint,
                task,
            },
        );
    }

    /// Dials a computer that is down now.
    pub(super) fn wake(&self, key: &str) {
        if let Some(follower) = self.followers.get(key) {
            follower.wake.send_replace(());
        }
    }

    pub(super) fn wake_all(&self) {
        for follower in self.followers.values() {
            follower.wake.send_replace(());
        }
    }

    /// Redeems a code on a task of its own: other calls go on meanwhile.
    pub(super) fn pair(&self, call: u64, input: String) {
        let (dialer, updates) = (self.dialer.clone(), self.updates.clone());
        tokio::spawn(async move {
            let paired = redeem(&dialer, &input).await;
            // Unheard only when the core stops.
            let _ = updates.send(Update::Paired { call, paired });
        });
    }

    /// Keeps a computer just paired with; one paired again is dialled over
    /// its new way.
    pub(super) async fn add(&mut self, target: ComputerTarget) -> Result<(), String> {
        let key = self.list.add(target);
        self.follow(&key);
        self.save().await
    }

    /// Drops it with everything kept about it and returns its workspaces.
    pub(super) async fn forget(&mut self, key: &str) -> Result<Vec<String>, String> {
        let workspaces = self
            .list
            .recent()
            .into_iter()
            .filter(|row| row.computer == key)
            .map(|row| row.id)
            .collect();
        self.followers.remove(key);
        self.newer.remove(key);
        self.list.forget(key);
        self.save().await?;
        Ok(workspaces)
    }

    pub(super) async fn followed(
        &mut self,
        key: &str,
        follower: u64,
        news: News,
    ) -> Result<(), String> {
        if self
            .followers
            .get(key)
            .is_none_or(|one| one.number != follower)
        {
            return Ok(());
        }
        match news {
            News::State(state) => self.list.set_state(key, Some(state)),
            News::Incompatible { version, newer } => {
                if newer {
                    self.newer.insert(key.to_owned());
                } else {
                    self.newer.remove(key);
                }
                self.list
                    .set_state(key, Some(ComputerState::Incompatible { version }));
            }
            News::Push(push) => {
                self.push.insert(key.to_owned(), push);
            }
            News::Power(power) => {
                self.power.insert(key.to_owned(), power);
            }
            News::Listed { name, workspaces } => {
                self.list.set_state(key, Some(ComputerState::Connected));
                self.list.learned(key, name.as_deref());
                self.list.received(key, &workspaces);
            }
        }
        self.save().await
    }

    async fn save(&mut self) -> Result<(), String> {
        let Some(file) = self.list.take_changed() else {
            return Ok(());
        };
        let json = serde_json::to_string(&file).map_err(|error| error.to_string())?;
        let saved = self
            .dialer
            .bridge
            .ask::<()>("device.set", json!({ "name": DOCUMENT, "json": json }))
            .await;
        if saved.is_err() {
            self.list.not_written();
        }
        saved
    }
}

async fn redeem(dialer: &Dialer, input: &str) -> Result<ComputerTarget, String> {
    let invitation = pairing_invitation(input)?;
    redeem_anywhere(
        bind(invitation.direct),
        &dialer.identity,
        &invitation,
        dialer.service.as_ref(),
        Instant::now() + PAIRING,
    )
    .await
    .map_err(|error| pairing_failure(error).to_string())?;
    Ok(ComputerTarget::Paired {
        scope: invitation.workspace,
        runtime_key: invitation.runtime_key.to_vec(),
        direct: invitation.direct,
    })
}

/// Keeps what one computer says current, dialling it again when it drops.
async fn follow(
    key: String,
    number: u64,
    endpoint: NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
    updates: mpsc::UnboundedSender<Update>,
    mut asked: watch::Receiver<()>,
    device: watch::Receiver<Option<PushRegistration>>,
) {
    let tell = |news| {
        updates
            .send(Update::Followed {
                key: key.clone(),
                follower: number,
                news,
            })
            .is_ok()
    };
    let mut redial = Redial::default();
    let mut last_seen = None;
    loop {
        if !tell(News::State(ComputerState::Connecting)) {
            return;
        }
        let before = last_seen;
        // What is asked while this dial fails is still to be done.
        asked.mark_unchanged();
        let ended = tokio::select! {
            ended = watch_list(&endpoint, declaration.clone(), &tell, &mut last_seen) => ended,
            () = watch_power(&endpoint, declaration.clone(), &tell) => unreachable!(),
            () = register_push(&endpoint, declaration.clone(), device.clone(), &tell) => unreachable!(),
        };
        let reached = last_seen != before;
        // A connection that worked answered what was asked while it lasted.
        if reached {
            asked.mark_unchanged();
        }
        let wait = redial.after(reached);
        let news = match ended {
            Ok((version, newer)) => News::Incompatible { version, newer },
            Err(error) => {
                let mut state = lost(&error, last_seen, || ComputerState::Refused {
                    message: error.to_string(),
                    unpaired: true,
                });
                // Only the words written for people.
                if let ComputerState::Offline { error: words, .. } = &mut state
                    && error.kind() != io::ErrorKind::NetworkUnreachable
                {
                    *words = None;
                }
                News::State(state)
            }
        };
        if !tell(news) {
            return;
        }
        match tokio::time::timeout(wait, asked.changed()).await {
            Ok(Err(_)) => return,
            Ok(Ok(())) => redial = Redial::default(),
            Err(_) => {}
        }
    }
}

/// Reports the computer's list until the connection ends; its version when it
/// speaks another protocol.
async fn watch_list(
    endpoint: &NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
    tell: &impl Fn(News) -> bool,
    last_seen: &mut Option<std::time::Instant>,
) -> io::Result<(String, bool)> {
    let mut session = endpoint.dial(declaration).await?;
    if session.compatibility != Compatibility::Compatible {
        let newer = session.version.compatibility > VersionInfo::default().compatibility;
        return Ok((session.version.product.clone(), newer));
    }
    if let Some(address) = session.pending_address.take() {
        address.confirm()?;
    }
    let (read, write) = (&mut session.read, &mut session.write);
    // The list is all this connection is for: when it ends, nothing was lost
    // that the computer should wait for.
    let _ = call_method::<runtime_rpc::Leave>(read, write, 1, &()).await?;
    let host = call_method::<runtime_rpc::Machine>(read, write, 2, &()).await?;
    let name = host
        .as_ref()
        .and_then(|host| host.name())
        .map(str::to_owned);
    let unlisted = || io::Error::new(io::ErrorKind::Unsupported, "that computer lists nothing");
    let mut id = 3;
    let mut listed = call_method::<rpc::List>(read, write, id, &())
        .await?
        .ok_or_else(unlisted)?;
    loop {
        *last_seen = Some(std::time::Instant::now());
        let revision = listed.revision;
        if !tell(News::Listed {
            name: name.clone(),
            workspaces: listed.workspaces,
        }) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        id += 1;
        let cursor = rpc::WorkspaceListCursor { revision };
        listed = call_method::<rpc::Poll>(read, write, id, &cursor)
            .await?
            .ok_or_else(unlisted)?;
    }
}

/// Reports how the computer keeps itself awake, beside its list. A computer
/// that cannot say is only shown without it.
async fn watch_power(
    endpoint: &NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
    tell: &impl Fn(News) -> bool,
) {
    let watched = async {
        let mut session = endpoint.dial(declaration).await?;
        let (read, write) = (&mut session.read, &mut session.write);
        let _ = call_method::<runtime_rpc::Leave>(read, write, 1, &()).await?;
        let mut id = 2;
        let mut power = call_method::<runtime_rpc::PowerStatus>(read, write, id, &()).await?;
        while let Some(now) = power {
            let cursor = now.cursor();
            if !tell(News::Power(now)) {
                break;
            }
            id += 1;
            power = call_method::<runtime_rpc::PollPowerStatus>(read, write, id, &cursor).await?;
        }
        Ok::<_, io::Error>(())
    };
    // The list's connection says when the computer is gone.
    let _ = watched.await;
    std::future::pending::<()>().await;
}

/// Registers this phone's pushes with a connected computer, and again while
/// they are blocked, as Cate Connect registers a moment after network access
/// changes, or failing, which only the computer can tell has ended.
async fn register_push(
    endpoint: &NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
    mut device: watch::Receiver<Option<PushRegistration>>,
    tell: &impl Fn(News) -> bool,
) {
    let registered = async {
        loop {
            let wanted = device.borrow_and_update().clone();
            let mut retry = false;
            if let Some(wanted) = wanted {
                let mut session = endpoint.dial(declaration.clone()).await?;
                let (read, write) = (&mut session.read, &mut session.write);
                let _ = call_method::<runtime_rpc::Leave>(read, write, 1, &()).await?;
                let status =
                    call_method::<runtime_rpc::RegisterDevicePush>(read, write, 2, &wanted).await?;
                if let Some(status) = status {
                    retry = status.blocked.is_some() || status.failing;
                    if !tell(News::Push(status)) {
                        break;
                    }
                }
            }
            tokio::select! {
                changed = device.changed() => if changed.is_err() { break },
                () = tokio::time::sleep(PUSH_RETRY), if retry => {}
            }
        }
        Ok::<_, io::Error>(())
    };
    // The list's connection says when the computer is gone.
    let _ = registered.await;
    std::future::pending::<()>().await;
}
