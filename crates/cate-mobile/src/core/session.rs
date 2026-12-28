//! What an open, trusted workspace is read through: several parts of the client
//! core over the one connection, each asking and hearing under its own numbers.

use super::computers::Update;
use super::terminals::{Part, Terminals};
use super::workspaces::{Command, News, Seen, Tell};
use cate_client::{
    AgentNotificationRequests, AgentReviewConnection, DocumentConnection, PresenceConnection,
    PresenceView, WorkspaceWarningRequests,
};
use cate_foundation::WorkspaceStopped;
use cate_model::{ClientId, Document};
use cate_protocol::{
    BulkHandle, ClientDeclaration, Message, Reply, RpcMethod,
    agent_rpc::{self, SourceLines},
    presence_rpc::{Attention, PresenceEntry},
    repository_rpc::{CheckoutsWatch, WatchCheckouts},
    runtime_rpc, trust_rpc as trust,
};
use cate_transport::{BulkTransferLimits, Frame, NetworkResources, NetworkSession};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::timeout,
};

/// No request is held this long unless its method may take longer; one
/// unanswered means the link is gone.
const DEADLINE: Duration = Duration::from_secs(45);
/// Beyond what a method may take, for its answer to arrive.
const ANSWER: Duration = Duration::from_secs(15);

/// How long `method` is waited for. Starting an agent may take longer than
/// any other question.
fn wait(method: &str) -> Duration {
    [agent_rpc::Start::SPEC, agent_rpc::Types::SPEC]
        .iter()
        .find(|spec| spec.name == method)
        .map_or(DEADLINE, |spec| {
            Duration::from_millis(spec.timeout_ms.into()) + ANSWER
        })
}
/// A snapshot too large for a message arrives whole within this.
const FETCH: Duration = Duration::from_secs(60);
/// How long leaving waits for the computer to take note.
const LEAVE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Trust,
    Document,
    Activity,
    Warnings,
    Lines,
    Presence,
    Checkouts,
    /// A question of a task.
    Asked,
    Terminal(Part),
    Leave,
}

/// Numbers every part's requests for the wire and back.
#[derive(Default)]
struct Wire {
    next: u64,
    pending: BTreeMap<u64, (Source, u64, Instant)>,
    queue: VecDeque<Message>,
}

impl Wire {
    fn push(&mut self, source: Source, message: Message) {
        match message {
            Message::Request { id, method, params } => {
                self.next += 1;
                let deadline = Instant::now() + wait(&method);
                self.pending.insert(self.next, (source, id, deadline));
                self.queue.push_back(Message::Request {
                    id: self.next,
                    method,
                    params,
                });
            }
            Message::Cancel { id } => {
                let sent = self
                    .pending
                    .iter()
                    .find(|(_, (from, local, _))| *from == source && *local == id)
                    .map(|(wire, _)| *wire);
                if let Some(wire) = sent {
                    self.pending.remove(&wire);
                    self.queue.push_back(Message::Cancel { id: wire });
                }
            }
            _ => {}
        }
    }

    fn asked(&self, source: Source) -> bool {
        self.pending.values().any(|(from, ..)| *from == source)
    }
}

/// Reads the workspace until the person leaves it or the connection ends.
pub(super) async fn follow(
    tell: &Tell,
    session: &mut NetworkSession,
    declaration: ClientDeclaration,
    mut trusted: trust::TrustSnapshot,
    // The last number the connection has used.
    used: u64,
    mut active: bool,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> io::Result<()> {
    let client = ClientId::new(cate_foundation::device_id(&declaration.public_key))
        .map_err(io::Error::other)?;
    let mut document = DocumentConnection::new(client);
    let attachment = document.attach().map_err(io::Error::other)?;
    let mut activity = AgentNotificationRequests::default();
    let mut warnings = WorkspaceWarningRequests::default();
    let mut presence = PresenceConnection::default();
    let present = presence.attach().map_err(io::Error::other)?;
    let mut others: Vec<PresenceEntry> = Vec::new();
    let mut checkouts: Option<String> = None;
    // A workspace without a repository has none to watch.
    let mut watching = true;
    let mut asked: BTreeMap<u64, oneshot::Sender<Reply>> = BTreeMap::new();
    let mut next_asked = 0;
    let mut publish = true;
    let mut lines = AgentReviewConnection::default();
    lines.watch_changed_lines(true);
    let mut wire = Wire {
        next: used,
        ..Wire::default()
    };
    let mut shown: Option<Document> = None;
    let mut reveals = BTreeMap::new();
    let mut changed: Vec<SourceLines> = Vec::new();
    let mut writing = false;
    let lifetime = watch::Sender::new(());
    let mut terminals = Terminals::new(tell.bridge.clone()).map_err(io::Error::other)?;
    loop {
        if !wire.asked(Source::Trust) {
            let after = trust::TrustPoll {
                after: Some(trusted.cursor.clone()),
            };
            wire.push(
                Source::Trust,
                trust::Poll::request(1, &after).map_err(io::Error::other)?,
            );
        }
        // A part that cannot go on has said so in its state; the others do.
        for outbound in document.take_requests().unwrap_or_default() {
            wire.push(Source::Document, outbound.message);
        }
        activity.watch(
            document
                .projection()
                .map(|projection| projection.confirmed().epoch.clone()),
        );
        while let Some(message) = activity.take_request() {
            wire.push(Source::Activity, message);
        }
        warnings.watch(
            document
                .projection()
                .map(|projection| projection.confirmed().epoch.clone()),
        );
        while let Some(message) = warnings.take_request(Instant::now(), true) {
            wire.push(Source::Warnings, message);
        }
        while let Some(message) = lines.take_request() {
            wire.push(Source::Lines, message);
        }
        if std::mem::take(&mut publish) {
            let view = PresenceView {
                viewed: Default::default(),
                focused: None,
                attention: if active {
                    Attention::Active
                } else {
                    Attention::Away
                },
            };
            let _ = presence.publish(view, active);
        }
        for outbound in presence.take_requests().unwrap_or_default() {
            wire.push(Source::Presence, outbound.message);
        }
        if watching && !wire.asked(Source::Checkouts) {
            let watch = CheckoutsWatch {
                after: checkouts.clone(),
            };
            wire.push(
                Source::Checkouts,
                WatchCheckouts::request(1, &watch).map_err(io::Error::other)?,
            );
        }
        if let Some(projection) = document.projection() {
            terminals.drive(&projection.confirmed().epoch);
        }
        for (part, message) in terminals.requests() {
            wire.push(Source::Terminal(part), message);
        }
        if !writing && let Some(message) = wire.queue.pop_front() {
            session.write.enqueue(&Frame::Control(message))?;
            writing = true;
        }
        if let Some(fetch) = document.take_bulk_fetch() {
            match download(&session.resources, &declaration, fetch.handle.clone()).await {
                Some(bytes) => {
                    let _ = document.complete_bulk_fetch(&fetch, &bytes);
                }
                None => document.bulk_fetch_failed(&fetch),
            }
            continue;
        }
        if let Some(fetch) = terminals.take_bulk_fetch() {
            let bytes = download(&session.resources, &declaration, fetch.handle.clone()).await;
            terminals.fetched(&fetch, bytes);
            continue;
        }
        if let Some(read) = activity.take_snapshot() {
            tell.tell(News::Seen(Seen::Activity(Arc::new(read))));
            if lines.changed_lines_failed() {
                lines.retry_changed_lines();
            }
            continue;
        }
        if let Some(read) = warnings.take_snapshot() {
            tell.tell(News::Seen(Seen::Warnings(Arc::new(read))));
            continue;
        }
        let deadline = wire.pending.values().map(|(.., at)| *at).min();
        let wake = deadline
            .into_iter()
            .chain(activity.retry_at())
            .chain(warnings.retry_at())
            .chain(terminals.wake())
            .min();
        tokio::select! {
            frame = session.read.next_frame() => {
                let (id, reply) = match frame? {
                    Some(Frame::Control(Message::Response { id, reply })) => (id, reply),
                    Some(Frame::Control(Message::RuntimeStopped(notice))) => {
                        return Err(io::Error::other(WorkspaceStopped { epoch: notice.epoch }));
                    }
                    _ => return Err(io::ErrorKind::ConnectionAborted.into()),
                };
                let Some((source, id, _)) = wire.pending.remove(&id) else {
                    continue;
                };
                match source {
                    Source::Trust => match reply {
                        Reply::Ok(value) => {
                            trusted = trust::Poll::decode_output(value)
                                .map_err(io::Error::other)?;
                        }
                        Reply::Error(error) => return Err(io::Error::other(error.message)),
                    },
                    Source::Document => {
                        let _ = document.receive(attachment, Message::Response { id, reply });
                        let now = document
                            .projection()
                            .map(|projection| projection.editor_reveals());
                        if let Some(now) = now
                            && *now != reveals
                        {
                            reveals = now.clone();
                            tell.tell(News::Seen(Seen::Reveals(reveals.clone())));
                        }
                        let visible = document.projection().map(|projection| projection.visible());
                        if let Some(visible) = visible
                            && shown.as_ref() != Some(visible)
                        {
                            shown = Some(visible.clone());
                            tell.tell(News::Seen(Seen::Document(Arc::new(visible.clone()))));
                        }
                    }
                    Source::Activity => activity.receive(id, reply, Instant::now()),
                    Source::Warnings => warnings.receive(id, reply, Instant::now()),
                    Source::Lines => {
                        lines.receive(id, reply);
                        let now = lines.changed_lines().unwrap_or_default();
                        if changed != now {
                            changed = now.to_vec();
                            tell.tell(News::Seen(Seen::Lines(changed.clone())));
                        }
                    }
                    Source::Presence => {
                        let _ = presence.receive(present, Message::Response { id, reply });
                        if let Some(snapshot) = presence.projection().snapshot() {
                            let now: Vec<_> = snapshot
                                .entries
                                .iter()
                                .filter(|entry| entry.connection != snapshot.connection)
                                .cloned()
                                .collect();
                            if others != now {
                                others = now;
                                tell.tell(News::Seen(Seen::Others(others.clone())));
                            }
                        }
                    }
                    Source::Checkouts => match reply {
                        Reply::Ok(value) => {
                            let state = WatchCheckouts::decode_output(value)
                                .map_err(io::Error::other)?;
                            if checkouts.as_ref() != Some(&state.cursor) {
                                checkouts = Some(state.cursor);
                                let found = Arc::new(state.checkouts);
                                tell.tell(News::Seen(Seen::Checkouts(found)));
                            }
                        }
                        Reply::Error(_) => watching = false,
                    },
                    Source::Asked => {
                        if let Some(done) = asked.remove(&id) {
                            // Its task may be gone.
                            let _ = done.send(reply);
                        }
                    }
                    Source::Terminal(part) => terminals.receive(part, id, reply),
                    Source::Leave => {}
                }
            }
            flushed = session.write.flush(), if writing => {
                flushed?;
                writing = false;
            }
            Some(view) = terminals.done.recv() => terminals.drawn(view),
            command = commands.recv() => match command {
                Some(Command::Terminal { terminal, ask }) => terminals.ask(terminal, ask),
                Some(Command::Trust(call)) => {
                    let _ = tell.updates.send(Update::answer(call, None));
                }
                Some(Command::Call { message, done }) => {
                    if let Message::Request { method, params, .. } = message {
                        next_asked += 1;
                        asked.insert(next_asked, done);
                        let id = next_asked;
                        wire.push(Source::Asked, Message::Request { id, method, params });
                    }
                }
                Some(Command::Abandoned) => asked.retain(|id, done| {
                    let gone = done.is_closed();
                    if gone {
                        wire.push(Source::Asked, Message::Cancel { id: *id });
                    }
                    !gone
                }),
                Some(Command::Resources { done }) => {
                    let _ = done.send((session.resources.clone(), lifetime.subscribe()));
                }
                Some(Command::Download { handle, done }) => {
                    let _ = done.send(download(&session.resources, &declaration, handle).await);
                }
                Some(Command::Submit { batch, done }) => {
                    let taken = document.submit(batch).is_ok();
                    let visible = document.projection().map(|projection| projection.visible());
                    if let Some(visible) = visible
                        && shown.as_ref() != Some(visible)
                    {
                        shown = Some(visible.clone());
                        tell.tell(News::Seen(Seen::Document(Arc::new(visible.clone()))));
                    }
                    let _ = done.send(taken);
                }
                Some(Command::Active(now)) => {
                    active = now;
                    publish = true;
                }
                None => {
                    leave(session, &mut wire, writing).await;
                    return Ok(());
                }
            },
            () = sleep_until(wake) => {
                let now = Instant::now();
                if deadline.is_some_and(|deadline| deadline <= now) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                if activity.retry_at().is_some_and(|at| at <= now) {
                    activity.retry_ready();
                }
                terminals.retry_due();
            }
        }
    }
}

pub(super) async fn download(
    resources: &NetworkResources,
    declaration: &ClientDeclaration,
    handle: BulkHandle,
) -> Option<Vec<u8>> {
    let fetched = timeout(FETCH, async {
        let channel = resources
            .bulk(
                declaration.clone(),
                handle.clone(),
                tokio::time::Instant::now() + FETCH,
            )
            .await?;
        let limits = BulkTransferLimits {
            max_bytes: handle.descriptor.length,
            idle_timeout: DEADLINE,
        };
        channel
            .receive(
                Vec::new(),
                handle.descriptor.clone(),
                limits,
                std::future::pending(),
            )
            .await
    })
    .await;
    fetched.ok()?.ok()
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

/// Gone on purpose, so a workspace nothing else holds does not wait for this
/// phone.
async fn leave(session: &mut NetworkSession, wire: &mut Wire, writing: bool) {
    let Ok(request) = runtime_rpc::Leave::request(1, &()) else {
        return;
    };
    wire.queue.clear();
    wire.push(Source::Leave, request);
    let _ = timeout(LEAVE, async {
        if writing {
            session.write.flush().await?;
        }
        if let Some(message) = wire.queue.pop_front() {
            session.write.enqueue(&Frame::Control(message))?;
            session.write.flush().await?;
        }
        while let Some(frame) = session.read.next_frame().await? {
            if let Frame::Control(Message::Response { id, .. }) = frame
                && wire.pending.get(&id).map(|(source, ..)| *source) == Some(Source::Leave)
            {
                break;
            }
        }
        io::Result::Ok(())
    })
    .await;
}
