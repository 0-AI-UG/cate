//! The workspaces this phone is in (Electron `mobile/core/opening` over
//! `client/machines/opening`). The person opens them; one that is open on its
//! computer anyway is joined without a question. A phone sleeps for hours, and
//! connecting to a workspace opens it: while a computer is away the phone is
//! only in the workspace the person opened last, and joins the others again
//! when they still run.

use super::computers::{Machines, Update};
use cate_client::{ComputerState, Redial, computer_of, id_on_computer, lost};
use cate_foundation::WorkspaceStopped;
use cate_protocol::{
    ClientDeclaration, Compatibility, runtime_rpc, trust_rpc as trust,
    workspaces_rpc::WorkspaceRefusal,
};
use cate_transport::{NetworkSession, NetworkWorkspaceEndpoint, call_method};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Duration,
};
use tokio::sync::mpsc;

pub(super) enum Command {
    /// The person trusts it; answers this call.
    Trust(u64),
}

pub(super) enum News {
    Connecting,
    /// Its computer answers and waits to be told whether it may run anything.
    Untrusted,
    Connected,
    /// The connection ended, or never began.
    Ended(ComputerState),
}

struct Open {
    /// Which connection is heard.
    number: u64,
    /// Closing its commands makes the connection say goodbye and end.
    connection: Option<mpsc::UnboundedSender<Command>>,
    state: ComputerState,
    /// The person opened it, so it may ask them.
    asks: bool,
    waits_for_trust: bool,
    /// Its computer said it was open there; if it then says it is not,
    /// someone closed it.
    was_open: bool,
    redial: Redial,
}

#[derive(Default)]
pub(super) struct Workspaces {
    opened: BTreeMap<String, Open>,
    /// The one the person opened last, which stays while its computer is away.
    last: Option<String>,
    /// What connected computers said is open.
    running: BTreeSet<String>,
    next: u64,
}

impl Workspaces {
    pub(super) fn state(&self, id: &str) -> Option<&ComputerState> {
        self.opened.get(id).map(|open| &open.state)
    }

    /// The workspace whose trust is asked about.
    pub(super) fn trust_question(&self) -> Option<&str> {
        self.opened
            .iter()
            .find(|(_, open)| open.waits_for_trust)
            .map(|(id, _)| id.as_str())
    }

    pub(super) fn open_on(&self, computer: &str) -> Vec<String> {
        self.opened
            .keys()
            .filter(|id| computer_of(id) == computer)
            .cloned()
            .collect()
    }

    fn enter(&mut self, machines: &Machines, id: &str, asks: bool) {
        self.opened.insert(
            id.to_owned(),
            Open {
                number: 0,
                connection: None,
                state: ComputerState::Connecting,
                asks,
                waits_for_trust: false,
                was_open: false,
                redial: Redial::default(),
            },
        );
        self.dial(machines, id, Duration::ZERO);
    }

    fn dial(&mut self, machines: &Machines, id: &str, after: Duration) {
        let Some(open) = self.opened.get_mut(id) else {
            return;
        };
        self.next += 1;
        open.number = self.next;
        open.waits_for_trust = false;
        open.connection = None;
        let endpoint = match machines.workspace_endpoint(id) {
            Ok(endpoint) => endpoint,
            Err(message) => {
                open.state = ComputerState::Refused {
                    message,
                    unpaired: false,
                };
                return;
            }
        };
        let (commands, received) = mpsc::unbounded_channel();
        tokio::spawn(connect(
            Tell {
                id: id.to_owned(),
                number: open.number,
                updates: machines.updates(),
            },
            endpoint,
            machines.declaration(),
            after,
            received,
        ));
        open.connection = Some(commands);
    }

    /// The person opens it.
    pub(super) fn open(&mut self, machines: &Machines, id: &str) -> Result<(), String> {
        if machines.list().get(id).is_none() {
            return Err("This phone does not know the workspace.".into());
        }
        self.last = Some(id.to_owned());
        match self.opened.get_mut(id) {
            Some(open) => {
                open.asks = true;
                if open.connection.is_none() {
                    self.retry(machines, id);
                }
            }
            None => self.enter(machines, id, true),
        }
        Ok(())
    }

    /// Dials it again now.
    pub(super) fn retry(&mut self, machines: &Machines, id: &str) {
        if let Some(open) = self.opened.get_mut(id)
            && open.state != ComputerState::Connected
        {
            open.state = ComputerState::Connecting;
            open.was_open = false;
            open.redial = Redial::default();
            self.dial(machines, id, Duration::ZERO);
        }
    }

    /// Dials what waits for a redial on this computer, or on every one.
    pub(super) fn wake(&mut self, machines: &Machines, computer: Option<&str>) {
        let waiting: Vec<_> = self
            .opened
            .iter()
            .filter(|(id, open)| {
                computer.is_none_or(|computer| computer_of(id) == computer)
                    && matches!(open.state, ComputerState::Offline { .. })
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in waiting {
            self.retry(machines, &id);
        }
    }

    pub(super) fn close(&mut self, id: &str) {
        self.opened.remove(id);
        if self.last.as_deref() == Some(id) {
            self.last = None;
        }
    }

    /// The person's answer to the trust question; the call to answer later,
    /// if the computer has to store it first.
    pub(super) fn answer_trust(&mut self, call: u64, trusted: bool) -> bool {
        let Some(id) = self.trust_question().map(str::to_owned) else {
            return false;
        };
        if !trusted {
            self.close(&id);
            return false;
        }
        self.opened
            .get(&id)
            .and_then(|open| open.connection.as_ref())
            .is_some_and(|commands| commands.send(Command::Trust(call)).is_ok())
    }

    pub(super) fn heard(&mut self, machines: &Machines, id: &str, number: u64, news: News) {
        let Some(open) = self.opened.get_mut(id) else {
            return;
        };
        if open.number != number {
            return;
        }
        match news {
            News::Connecting => open.state = ComputerState::Connecting,
            News::Connected => {
                open.state = ComputerState::Connected;
                open.waits_for_trust = false;
                open.redial = Redial::default();
            }
            News::Untrusted => {
                // Its computer answers; only its trust is missing.
                open.state = ComputerState::Connected;
                if open.asks {
                    open.waits_for_trust = true;
                } else {
                    self.close(id);
                }
            }
            News::Ended(state) => {
                let again = matches!(state, ComputerState::Offline { .. });
                open.state = state;
                open.connection = None;
                open.waits_for_trust = false;
                // While its computer is away, the computer's return dials it.
                if again && machines.live(computer_of(id)) {
                    let after = open.redial.after(false);
                    self.dial(machines, id, after);
                }
            }
        }
    }

    /// Takes what the computers now say.
    pub(super) fn follow(&mut self, machines: &Machines) {
        let ids: Vec<_> = self.opened.keys().cloned().collect();
        for id in ids {
            let live = machines.live(computer_of(&id));
            let last = self.last.as_deref() == Some(id.as_str());
            let entry = machines.list().get(&id);
            let Some(open) = self.opened.get_mut(&id) else {
                continue;
            };
            if entry.is_none() || (!live && !last) {
                self.close(&id);
                continue;
            }
            if !live {
                open.was_open = false;
                continue;
            }
            let runs = entry.is_some_and(|entry| entry.open);
            if runs {
                open.was_open = true;
            } else if open.was_open {
                open.was_open = false;
                open.number = 0;
                open.state = ComputerState::Stopped;
                open.connection = None;
                open.waits_for_trust = false;
                continue;
            }
            if open.connection.is_none()
                && matches!(
                    open.state,
                    ComputerState::Offline { .. } | ComputerState::Connecting
                )
            {
                open.state = ComputerState::Connecting;
                self.dial(machines, &id, Duration::ZERO);
            }
        }
        let running: BTreeSet<_> = machines
            .list()
            .entries()
            .into_iter()
            .filter(|row| row.open && machines.live(&row.computer))
            .map(|row| row.id)
            .collect();
        let new: Vec<_> = running.difference(&self.running).cloned().collect();
        self.running = running;
        for id in new {
            if !self.opened.contains_key(&id) {
                self.enter(machines, &id, false);
            }
        }
    }
}

struct Tell {
    id: String,
    number: u64,
    updates: mpsc::UnboundedSender<Update>,
}

impl Tell {
    fn tell(&self, news: News) {
        // Unheard only when the core stops.
        let _ = self.updates.send(Update::Workspace {
            id: self.id.clone(),
            number: self.number,
            news,
        });
    }
}

/// One connection to one workspace, from the dial until it ends.
async fn connect(
    tell: Tell,
    endpoint: NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
    after: Duration,
    mut commands: mpsc::UnboundedReceiver<Command>,
) {
    let workspace = id_on_computer(&tell.id).to_owned();
    let dialed = async {
        tokio::time::sleep(after).await;
        tell.tell(News::Connecting);
        endpoint.naming(Some(workspace)).dial(declaration).await
    };
    // Nothing is told before it connects, so this ends only when it is left.
    let dialed = tokio::select! {
        dialed = dialed => dialed,
        _ = commands.recv() => return,
    };
    let run = async {
        let mut session = dialed?;
        if session.compatibility != Compatibility::Compatible {
            return Ok(ComputerState::Incompatible {
                version: session.version.product.clone(),
            });
        }
        if let Some(address) = session.pending_address.take() {
            address.confirm()?;
        }
        hold(&tell, &mut session, &mut commands).await
    };
    let ended = match run.await {
        Ok(state) => state,
        Err(error) => ended(&error),
    };
    tell.tell(News::Ended(ended));
}

fn ended(error: &io::Error) -> ComputerState {
    if error
        .get_ref()
        .is_some_and(|inner| inner.is::<WorkspaceStopped>())
    {
        return ComputerState::Stopped;
    }
    // A computer that will not open it says why.
    if let Some(refusal) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<WorkspaceRefusal>())
    {
        return ComputerState::Refused {
            message: refusal.to_string(),
            unpaired: false,
        };
    }
    lost(error, None, || ComputerState::Refused {
        message: error.to_string(),
        unpaired: true,
    })
}

async fn hold(
    tell: &Tell,
    session: &mut NetworkSession,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> io::Result<ComputerState> {
    let missing = || io::Error::new(io::ErrorKind::Unsupported, "no trust there");
    let mut id = 1;
    let (read, write) = (&mut session.read, &mut session.write);
    let mut snapshot = call_method::<trust::Snapshot>(read, write, id, &())
        .await?
        .ok_or_else(missing)?;
    if !snapshot.trusted {
        tell.tell(News::Untrusted);
        while !snapshot.trusted {
            let Some(Command::Trust(call)) = commands.recv().await else {
                return leave(read, write, id + 1).await;
            };
            id += 1;
            let change = trust::TrustChange {
                expected: snapshot.cursor.clone(),
                trusted: true,
            };
            let stored = call_method::<trust::Change>(read, write, id, &change).await;
            let message = match &stored {
                Ok(Some(after)) if after.trusted => None,
                Ok(_) => Some("The answer could not be saved.".to_owned()),
                Err(error) => Some(error.to_string()),
            };
            if let Ok(Some(after)) = stored {
                snapshot = after;
            }
            let _ = tell.updates.send(Update::answer(call, message));
        }
    }
    tell.tell(News::Connected);
    loop {
        id += 1;
        let after = trust::TrustPoll {
            after: Some(snapshot.cursor.clone()),
        };
        let polled = tokio::select! {
            polled = call_method::<trust::Poll>(read, write, id, &after) => Some(polled),
            command = commands.recv() => {
                if let Some(Command::Trust(call)) = command {
                    let _ = tell.updates.send(Update::answer(call, None));
                }
                None
            }
        };
        match polled {
            Some(polled) => snapshot = polled?.ok_or_else(missing)?,
            None => return leave(read, write, id + 1).await,
        }
    }
}

/// Gone on purpose, so a workspace nothing else holds does not wait for this
/// phone.
async fn leave(
    read: &mut cate_transport::FrameReader<cate_transport::NetworkReader>,
    write: &mut cate_transport::FrameWriter<cate_transport::NetworkWriter>,
    id: u64,
) -> io::Result<ComputerState> {
    let _ = call_method::<runtime_rpc::Leave>(read, write, id, &()).await;
    Ok(ComputerState::Closed)
}
