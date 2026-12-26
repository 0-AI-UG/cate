//! The computers this phone is paired with: the list it keeps, one connection
//! to each that says what the computer has, and pairing with a new one
//! (Electron `mobile/core/computers` over `client/machines`).

use super::{bridge::Bridge, words};
use cate_client::{
    ComputerState, ComputerTarget, Computers, ComputersFile, forget_warning, pairing_invitation,
};
use cate_protocol::{
    ClientDeclaration, Compatibility, VersionInfo,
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
/// Time to redeem a code, wherever its computer is.
const PAIRING: Duration = Duration::from_secs(20);
/// How long the app looks for a computer on this network.
const BROWSE: Duration = Duration::from_millis(1500);
/// The wait before the first redial of a computer that is down, and the most
/// it grows to.
const FIRST_REDIAL: Duration = Duration::from_millis(500);
const MAX_REDIAL: Duration = Duration::from_secs(30);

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

    fn follow(&mut self, key: &str) {
        let Some(target) = self.list.target(key) else {
            return;
        };
        self.next += 1;
        let number = self.next;
        let (wake, asked) = watch::channel(());
        let task = match self.dialer.endpoint(target) {
            Ok(endpoint) => tokio::spawn(follow(
                key.to_owned(),
                number,
                endpoint,
                self.dialer.declaration.clone(),
                self.updates.clone(),
                asked,
            )),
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
        self.followers
            .insert(key.to_owned(), Follower { number, wake, task });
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

    pub(super) fn forget_warning(&self, key: &str) -> Value {
        let name = self
            .list
            .computer(key)
            .map_or_else(|| "the computer".to_owned(), |computer| computer.name);
        let (message, detail) = forget_warning(&name, true, &[]);
        json!({ "message": message, "detail": detail })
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
    let mut wait = FIRST_REDIAL;
    let mut last_seen = None;
    loop {
        if !tell(News::State(ComputerState::Connecting)) {
            return;
        }
        let before = last_seen;
        let ended = watch_list(&endpoint, declaration.clone(), &tell, &mut last_seen).await;
        // What was asked while this dial or connection lasted is answered.
        asked.mark_unchanged();
        if last_seen != before {
            wait = FIRST_REDIAL;
        }
        let news = match ended {
            Ok((version, newer)) => News::Incompatible { version, newer },
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                News::State(ComputerState::Refused {
                    message: error.to_string(),
                    unpaired: true,
                })
            }
            Err(error) => News::State(ComputerState::Offline {
                last_seen,
                // Only the words written for people.
                error: (error.kind() == io::ErrorKind::NetworkUnreachable)
                    .then(|| error.to_string()),
            }),
        };
        if !tell(news) {
            return;
        }
        match tokio::time::timeout(wait, asked.changed()).await {
            Ok(Err(_)) => return,
            Ok(Ok(())) => wait = FIRST_REDIAL,
            Err(_) => wait = (wait * 2).min(MAX_REDIAL),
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
