//! The core the app runs: it takes calls in the order they arrive, asks the
//! app for native primitives, and pushes its whole state on every change.

mod actions;
mod agents;
mod ask;
mod bridge;
mod browser;
mod buffers;
mod chat;
mod computers;
mod device;
mod links;
mod map;
mod map_ops;
mod panel_ops;
mod panels;
mod prompts;
mod review;
mod session;
mod skills;
mod spots;
mod state;
mod streams;
mod terminals;
mod theme;
mod views;
mod words;
mod workspaces;

use actions::Action;
use agents::Agents;
use bridge::{Bridge, Pending};
use cate_client::{computer_of, id_on_computer, remove_warning, workspace_id_on};
use cate_model::PanelId;
use cate_protocol::external_api::TerminalResource;
use cate_protocol::runtime_rpc::KeepAwake;
use cate_protocol::{ClientDeclaration, rendezvous::ConnectService};
use computers::{Dialer, Machines, Update};
use device::LinkOpenTarget;
use links::{NewPanel, SpotRequest};
use panel_ops::PanelAction;
use serde::Deserialize;
use serde_json::{Value, json};
use state::State;
use std::{collections::BTreeMap, thread::JoinHandle, time::Duration};
use terminals::{Ask, Shown};
use tokio::sync::mpsc;
use workspaces::{News, Workspaces};

/// What the core tells the app. It arrives on the core's own thread, in order.
#[derive(Debug)]
pub enum Event {
    /// The core asks the app for something; `Core::answer` replies.
    Request {
        id: u64,
        method: &'static str,
        params: Value,
    },
    /// The answer to a `Core::call`: its result as JSON text, or why it failed.
    Reply {
        id: u64,
        result: Result<String, String>,
    },
}

struct Call {
    id: u64,
    method: String,
    params: String,
}

/// A running core. Dropping it stops it; no event follows.
pub struct Core {
    calls: Option<mpsc::UnboundedSender<Call>>,
    pending: Pending,
    thread: Option<JoinHandle<()>>,
}

impl Core {
    /// Starts the core. It boots by asking the app who and where it is; calls
    /// made before it is ready wait.
    pub fn start(sink: impl Fn(Event) + Send + Sync + 'static) -> std::io::Result<Self> {
        Self::start_with(cate_transport::rendezvous::configured_service(), sink)
    }

    /// The same, reaching computers elsewhere through `service`.
    pub fn start_with(
        service: Option<ConnectService>,
        sink: impl Fn(Event) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let (calls, receiver) = mpsc::unbounded_channel();
        let bridge = Bridge::new(sink);
        let pending = bridge.pending();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread = std::thread::Builder::new()
            .name("cate-core".into())
            .spawn(move || runtime.block_on(run(bridge, service, receiver)))?;
        Ok(Self {
            calls: Some(calls),
            pending,
            thread: Some(thread),
        })
    }

    pub fn call(&self, id: u64, method: &str, params: &str) {
        if let Some(calls) = &self.calls {
            // The core's thread only ends when this sender is dropped.
            let _ = calls.send(Call {
                id,
                method: method.to_owned(),
                params: params.to_owned(),
            });
        }
    }

    /// The app's answer to the request `id`: JSON text, or why it failed.
    pub fn answer(&self, id: u64, result: Result<&str, &str>) {
        self.pending.answer(id, result);
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.pending.close();
        self.calls = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How long a tapped push waits for its computer to name a workspace this
/// phone has not heard of.
const PUSHED: Duration = Duration::from_secs(5);

/// The app's duration: minutes, null until turned off, false for off.
fn keep_awake(duration: &Value) -> Result<KeepAwake, String> {
    match duration {
        Value::Null => Ok(KeepAwake::UntilStopped),
        Value::Bool(false) => Ok(KeepAwake::Off),
        minutes => minutes
            .as_u64()
            .and_then(|minutes| u32::try_from(minutes.checked_mul(60)?).ok())
            .map(|seconds| KeepAwake::Timed { seconds })
            .ok_or_else(|| "power.set: invalid duration".to_owned()),
    }
}

/// How often words that age ("Last connected 5 minutes ago") are redone.
const REFRESH: Duration = Duration::from_secs(30);

async fn run(
    bridge: Bridge,
    service: Option<ConnectService>,
    mut calls: mpsc::UnboundedReceiver<Call>,
) {
    let (sender, mut updates) = mpsc::unbounded_channel();
    let mut app = match App::boot(bridge.clone(), service, sender).await {
        Ok(app) => app,
        Err(message) => {
            bridge.tell("core.failed", json!({ "message": message }));
            return;
        }
    };
    app.push();
    bridge.tell("core.ready", json!({}));
    let mut refresh = tokio::time::interval(REFRESH);
    loop {
        tokio::select! {
            // Dropping the core closes the calls, which ends it at once.
            biased;
            call = calls.recv() => {
                let Some(call) = call else { return };
                let result = app.handle(&call).await;
                if !leaves_state(&call.method) {
                    app.push();
                }
                if let Some(result) = result {
                    bridge.reply(call.id, result);
                }
            }
            Some(update) = updates.recv() => {
                let answered = app.update(update).await;
                app.push();
                for (call, result) in answered {
                    bridge.reply(call, result);
                }
            }
            () = due(app.agents.deadline()) => {
                app.agents.notify();
                app.push();
            }
            _ = refresh.tick() => app.push(),
        }
    }
}

/// Whether a call only speaks to a terminal. What it changes comes back as an
/// update, so typing need not have the whole state built and compared again.
fn leaves_state(method: &str) -> bool {
    matches!(method, "terminal.input" | "terminal.fit" | "terminal.show")
}

async fn due(at: Option<std::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenTerminal {
    terminal_id: String,
    workspace_id: String,
    panel_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Terminal {
    terminal_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalInput {
    terminal_id: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FitTerminal {
    terminal_id: String,
    cols: u16,
    rows: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShowTerminal {
    terminal_id: String,
    shown: bool,
}

struct PendingLink {
    call: u64,
    workspace: String,
    from: Option<PanelId>,
    url: String,
}

struct PendingSpot {
    call: u64,
    request: SpotRequest,
    new: NewPanel,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenTerminalLink {
    terminal_id: String,
    uri: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenLink {
    workspace_id: String,
    panel_id: Option<String>,
    href: String,
    file_path: Option<String>,
}

#[derive(Deserialize)]
struct LinkAnswer {
    choice: String,
}

#[derive(Deserialize)]
struct SpotAnswer {
    id: String,
    spot: Option<spots::Spot>,
}

#[derive(Deserialize)]
struct AppInfo {
    device: String,
    #[serde(default)]
    features: Vec<String>,
}

struct App {
    bridge: Bridge,
    state: State,
    machines: Machines,
    workspaces: Workspaces,
    agents: Agents,
    views: views::Views,
    streams: streams::Streams,
    chats: chat::Chats,
    /// The terminals the app has open, by its name for each: the workspace
    /// and what it last said.
    terminals: BTreeMap<String, (String, Shown)>,
    /// A web link waiting for the person to say where it opens.
    link: Option<PendingLink>,
    /// A link's new panel waiting for its spot.
    spot: Option<PendingSpot>,
    /// This device's name.
    device: String,
    /// Tapped pushes waiting for their workspace to be named: call and id.
    pushed_for: Vec<(u64, String)>,
    /// The state last pushed; one that did not change is not pushed again.
    pushed: String,
}

impl App {
    async fn boot(
        bridge: Bridge,
        service: Option<ConnectService>,
        updates: mpsc::UnboundedSender<Update>,
    ) -> Result<Self, String> {
        let info: AppInfo = bridge.ask("app.info", json!({})).await?;
        let identity = device::identity(&bridge).await?;
        let settings = device::settings(&bridge).await?;
        let declaration = ClientDeclaration {
            kind: cate_protocol::DeviceKind::Phone,
            public_key: identity.tls.public_key().to_vec(),
            name: info.device.clone(),
            features: info.features,
        };
        if !declaration.valid() {
            return Err("the device's name cannot be shown to a computer".into());
        }
        let views = views::Views::new(bridge.clone(), updates.clone());
        let machines = Machines::load(
            Dialer {
                identity: identity.tls,
                declaration,
                service,
                bridge: bridge.clone(),
            },
            updates,
        )
        .await?;
        Ok(Self {
            state: State::new(identity.client_id, settings),
            machines,
            workspaces: Workspaces::default(),
            agents: Agents::new(bridge.clone()),
            views,
            streams: streams::Streams::default(),
            chats: chat::Chats::default(),
            terminals: BTreeMap::new(),
            link: None,
            spot: None,
            device: info.device,
            pushed_for: Vec::new(),
            bridge,
            pushed: String::new(),
        })
    }

    /// The answer to a call, or none yet for one that goes on by itself.
    async fn handle(&mut self, call: &Call) -> Option<Result<String, String>> {
        match self.begin(call) {
            Ok(true) => return None,
            Ok(false) => {}
            Err(message) => return Some(Err(message)),
        }
        let result = self.dispatch(&call.method, &call.params).await;
        Some(result.and_then(|result| text(&result)))
    }

    /// Starts a call that waits for a computer; false for one that does not.
    fn begin(&mut self, call: &Call) -> Result<bool, String> {
        let (method, params) = (call.method.as_str(), call.params.as_str());
        let (computer, action) = match method {
            "machines.pair" => {
                let pair: Pair = parse(method, params)?;
                self.machines.pair(call.id, pair.input);
                return Ok(true);
            }
            "machines.forgetWarning" => {
                let one: Machine = parse(method, params)?;
                self.forget_warning(call.id, &one.machine);
                return Ok(true);
            }
            "machines.folders" => {
                let folders: Folders = parse(method, params)?;
                // It rejects, as a reading does.
                let remote = self.machines.remote(&folders.machine)?;
                let action = Action::Folders { path: folders.path };
                tokio::spawn(actions::run(call.id, Ok(remote), action));
                return Ok(true);
            }
            "machines.addFolder" => {
                let folder: AddFolder = parse(method, params)?;
                let work = self
                    .machines
                    .list()
                    .entries()
                    .into_iter()
                    .filter(|row| row.computer == folder.machine)
                    .map(|row| (id_on_computer(&row.id).to_owned(), row.work))
                    .collect();
                let action = Action::AddFolder {
                    computer: folder.machine.clone(),
                    root: folder.root,
                    work,
                };
                (folder.machine, action)
            }
            "power.set" => {
                let power: Power = parse(method, params)?;
                (
                    power.machine,
                    Action::KeepAwake(keep_awake(&power.duration)?),
                )
            }
            "push.useCateConnect" => {
                let one: Machine = parse(method, params)?;
                let refresh = self.machines.push_refresh();
                (one.machine, Action::UseCateConnect(refresh))
            }
            "workspaces.rename" => {
                let rename: Rename = parse(method, params)?;
                let action = Action::Rename {
                    workspace: id_on_computer(&rename.workspace_id).into(),
                    name: rename.name,
                };
                (computer_of(&rename.workspace_id).to_owned(), action)
            }
            "workspaces.remove" | "workspaces.stop" => {
                let one: Workspace = parse(method, params)?;
                let workspace = one.workspace_id;
                let computer = computer_of(&workspace).to_owned();
                let action = if method == "workspaces.stop" {
                    Action::Stop { workspace }
                } else {
                    Action::Remove { workspace }
                };
                (computer, action)
            }
            method if map_ops::METHODS.contains(&method) => {
                let (workspace, action) = map_ops::parse(method, params)?;
                self.change_panels(call.id, &workspace, PanelAction::Map(action));
                return Ok(true);
            }
            "panel.create" => {
                let create: CreatePanel = parse(method, params)?;
                // A type nobody knows makes nothing.
                let Ok(kind) = serde_json::from_value(create.kind.into()) else {
                    return Ok(false);
                };
                let action = PanelAction::Create {
                    kind,
                    placement: create.placement,
                };
                self.change_panels(call.id, &create.workspace_id, action);
                return Ok(true);
            }
            "panel.remove" => {
                let one: Panel = parse(method, params)?;
                let saver = self.views.saver(
                    &self.machines,
                    &self.workspaces,
                    &one.workspace_id,
                    &one.panel_id,
                );
                let action = PanelAction::Remove {
                    panel: one.panel_id,
                    saver,
                };
                self.change_panels(call.id, &one.workspace_id, action);
                return Ok(true);
            }
            "panel.setWorktree" => {
                let set: SetWorktree = parse(method, params)?;
                let action = PanelAction::SetWorktree {
                    panel: set.panel_id,
                    worktree: set.worktree_id,
                };
                self.change_panels(call.id, &set.workspace_id, action);
                return Ok(true);
            }
            "surface.pick" => {
                let pick: PickSurface = parse(method, params)?;
                let Ok(kind) = serde_json::from_value(pick.kind.into()) else {
                    return Ok(false);
                };
                let action = PanelAction::PickSurface {
                    panel: pick.panel_id,
                    kind,
                };
                self.change_panels(call.id, &pick.workspace_id, action);
                return Ok(true);
            }
            "agents.preview" => {
                let file: ChatFile = parse(method, params)?;
                let panel =
                    PanelId::new(file.panel_id.as_str()).map_err(|error| error.to_string())?;
                let preview = self.chats.preview(
                    self.workspaces.ask(&file.workspace_id),
                    self.machines.declaration(),
                    &panel,
                    file,
                );
                self.answer_later(call.id, preview);
                return Ok(true);
            }
            "agents.openFile" => {
                let file: ChatFile = parse(method, params)?;
                let from = PanelId::new(file.panel_id).map_err(|error| error.to_string())?;
                let Some(open) = self.opened(&file.workspace_id) else {
                    return Err(ask::CLOSED.into());
                };
                let request =
                    self.chats
                        .openable(&file.workspace_id, &from, file.id, file.subagent_id);
                tokio::spawn(chat::open_file(
                    open,
                    call.id,
                    file.workspace_id,
                    from,
                    request,
                    self.machines.updates(),
                ));
                return Ok(true);
            }
            "agents.send" => {
                let send: prompts::Send = parse(method, params)?;
                let asked = self.answering(&send.workspace_id, &send.panel_id)?;
                self.answer_later(call.id, async {
                    prompts::send(asked.0, asked.1, send).await
                });
                return Ok(true);
            }
            "agents.withdraw" => {
                let withdraw: prompts::Withdraw = parse(method, params)?;
                let asked = self.answering(&withdraw.workspace_id, &withdraw.panel_id);
                match asked {
                    Ok(asked) => self.answer_later(call.id, async {
                        prompts::withdraw(asked.0, asked.1, withdraw).await
                    }),
                    // Nothing was taken back.
                    Err(_) => self.answer_later(call.id, async { Value::Null }),
                }
                return Ok(true);
            }
            "agents.answer" => {
                let answer: prompts::Answer = parse(method, params)?;
                match self.answering(&answer.workspace_id, &answer.panel_id) {
                    Ok(asked) => {
                        self.answer_later(call.id, prompts::answer(asked.0, asked.1, answer));
                    }
                    Err(message) => self.answer_later(call.id, async move {
                        json!({ "ok": false, "message": message })
                    }),
                }
                return Ok(true);
            }
            "agents.interrupt" => {
                let one: Panel = parse(method, params)?;
                match self.answering(&one.workspace_id, &one.panel_id) {
                    Ok(asked) => self.answer_later(call.id, prompts::interrupt(asked.0, asked.1)),
                    Err(message) => self.answer_later(call.id, async move {
                        json!({ "ok": false, "message": message })
                    }),
                }
                return Ok(true);
            }
            "agents.attach" => {
                let attach: prompts::Attach = parse(method, params)?;
                let workspace = self.workspaces.ask(&attach.workspace_id);
                let declaration = self.machines.declaration();
                self.answer_later(call.id, async {
                    match workspace {
                        Some(workspace) => prompts::attach(workspace, declaration, attach).await,
                        None => json!({ "ok": false, "message": ask::CLOSED }),
                    }
                });
                return Ok(true);
            }
            "agents.choices" => {
                let one: Workspace = parse(method, params)?;
                let workspace = self.workspaces.ask(&one.workspace_id);
                let repository = self
                    .workspaces
                    .contents(&one.workspace_id)
                    .and_then(|contents| contents.checkouts.as_ref())
                    .is_some_and(|checkouts| checkouts.primary.is_some());
                self.answer_later(call.id, async move {
                    match workspace {
                        Some(workspace) => prompts::choices(workspace, repository).await,
                        None => json!({ "choices": [], "canCreateWorktree": false }),
                    }
                });
                return Ok(true);
            }
            "agents.start" => {
                let start: prompts::Start = parse(method, params)?;
                let open = self.opened(&start.workspace_id);
                self.answer_later(call.id, async {
                    match open {
                        Some(open) => prompts::start(open, start, terminals::palette()).await,
                        None => json!({ "ok": false, "message": ask::CLOSED }),
                    }
                });
                return Ok(true);
            }
            "stream.open" => {
                let open: streams::OpenStream = parse(method, params)?;
                let workspace = self.workspaces.ask(&open.workspace_id);
                self.streams.open(
                    call.id,
                    open,
                    workspace.ok_or(ask::CLOSED)?,
                    self.machines.declaration(),
                    self.bridge.clone(),
                    self.machines.updates(),
                );
                return Ok(true);
            }
            "stream.write" => {
                let write = parse(method, params)?;
                let updates = self.machines.updates();
                self.streams.write(call.id, &write, &updates)?;
                return Ok(true);
            }
            "panel.op"
            | "files.list"
            | "files.url"
            | "files.search"
            | "review.agents"
            | "browser.passwordSuggestions"
            | "browser.passwordForFill"
            | "browser.passwordSaveDisposition"
            | "browser.savePassword" => {
                let open = self
                    .views
                    .workspace_of(params)
                    .and_then(|workspace| self.opened(&workspace));
                return self.views.start(
                    &self.machines,
                    &self.workspaces,
                    open,
                    call.id,
                    method,
                    params,
                );
            }
            "review.openFile" => {
                let (workspace, from, target) = self.views.review_file(params)?;
                self.follow_link(call.id, workspace, Some(from), target);
                return Ok(true);
            }
            "agents.review" => {
                let one: Panel = parse(method, params)?;
                let terminal = PanelId::new(one.panel_id).map_err(|error| error.to_string())?;
                self.open_review(call.id, &one.workspace_id, move |document| {
                    links::changes_of(document, terminal)
                });
                return Ok(true);
            }
            "canvas.reviewArea" => {
                let one: ReviewArea = parse(method, params)?;
                let area =
                    cate_model::AreaId::new(one.area_id).map_err(|error| error.to_string())?;
                self.open_review(call.id, &one.workspace_id, move |document| {
                    links::changes_in(document, &area)
                });
                return Ok(true);
            }
            "terminal.openLink" => {
                let link: OpenTerminalLink = parse(method, params)?;
                let Some((workspace, shown)) = self.terminals.get(&link.terminal_id) else {
                    return Ok(false);
                };
                let (workspace, from) = (workspace.clone(), shown.panel.clone());
                let target = links::terminal_target(&link.uri);
                self.open_link(call.id, workspace, Some(from), target);
                return Ok(true);
            }
            "links.open" => {
                let link: OpenLink = parse(method, params)?;
                let root = self.machines.list().get(&link.workspace_id);
                let root = root.map(|row| row.root).unwrap_or_default();
                let target = links::markdown_target(&link.href, link.file_path.as_deref(), &root);
                let from = link.panel_id.and_then(|id| PanelId::new(id).ok());
                self.open_link(call.id, link.workspace_id, from, target);
                return Ok(true);
            }
            "workspaces.answerTrust" => {
                let answer: Trust = parse(method, params)?;
                return Ok(self.workspaces.answer_trust(call.id, answer.trusted));
            }
            "workspaces.pushed" => {
                let pushed: Pushed = parse(method, params)?;
                let computer = format!("paired:{}", pushed.machine_id);
                let id = workspace_id_on(&computer, &pushed.workspace);
                // Its computer may still name it.
                if self.machines.list().get(&id).is_some()
                    || self.machines.list().computer(&computer).is_none()
                    || self.machines.live(&computer)
                {
                    return Ok(false);
                }
                self.pushed_for.push((call.id, id));
                let (updates, call) = (self.machines.updates(), call.id);
                tokio::spawn(async move {
                    tokio::time::sleep(PUSHED).await;
                    let _ = updates.send(Update::Waited(call));
                });
                return Ok(true);
            }
            _ => return Ok(false),
        };
        match self.machines.remote(&computer) {
            Ok(remote) => {
                tokio::spawn(actions::run(call.id, Ok(remote), action));
            }
            Err(message) => {
                let _ = self
                    .machines
                    .updates()
                    .send(Update::answer(call.id, Some(message)));
            }
        }
        Ok(true)
    }

    /// Opens a tapped link, or first asks where a web page goes.
    fn open_link(
        &mut self,
        call: u64,
        workspace: String,
        from: Option<PanelId>,
        target: Option<links::Target>,
    ) {
        let setting = self.state.settings.link_open_target;
        match target {
            None => self.answer_null(call),
            Some(links::Target::Url(url)) if !cate_client::is_loopback_url(&url) => {
                match setting {
                    LinkOpenTarget::Cate => {
                        self.follow_link(call, workspace, from, links::Target::Url(url));
                    }
                    LinkOpenTarget::External => self.open_outside(call, &url),
                    LinkOpenTarget::Ask => {
                        let pending = PendingLink {
                            call,
                            workspace,
                            from,
                            url,
                        };
                        // A newer question cancels an older one.
                        if let Some(old) = self.link.replace(pending) {
                            self.answer_null(old.call);
                        }
                    }
                }
            }
            Some(target) => self.follow_link(call, workspace, from, target),
        }
    }

    /// Answered once what is running now is done with.
    fn answer_null(&self, call: u64) {
        let _ = self.machines.updates().send(Update::Answer {
            call,
            result: Ok(Value::Null),
            closes: None,
        });
    }

    fn open_outside(&self, call: u64, url: &str) {
        self.bridge.tell("app.openUrl", json!({ "url": url }));
        self.answer_null(call);
    }

    fn follow_link(
        &mut self,
        call: u64,
        workspace: String,
        from: Option<PanelId>,
        target: links::Target,
    ) {
        match self.opened(&workspace) {
            Some(open) => {
                let updates = self.machines.updates();
                tokio::spawn(links::open(open, call, workspace, from, target, updates));
            }
            None => self.answer_null(call),
        }
    }

    /// Makes a review panel and answers the call with it.
    fn open_review(
        &mut self,
        call: u64,
        workspace: &str,
        new: impl FnOnce(&cate_model::Document) -> Option<links::NewPanel>,
    ) {
        let Some(open) = self.opened(workspace) else {
            return self.answer_null(call);
        };
        let Some(new) = new(&open.document) else {
            return self.answer_null(call);
        };
        let updates = self.machines.updates();
        tokio::spawn(async move {
            let panel = open.create_linked(new, None).await;
            let _ = updates.send(Update::Answer {
                call,
                result: Ok(json!(panel)),
                closes: None,
            });
        });
    }

    /// What an action on the connected workspace works on.
    fn opened(&self, workspace: &str) -> Option<panel_ops::Open> {
        let connection = self.workspaces.ask(workspace)?;
        let contents = self.workspaces.contents(workspace)?;
        let entries = contents.activity.iter();
        let entries = entries.flat_map(|known| &known.activity.entries);
        Some(panel_ops::Open {
            document: contents.document.clone()?,
            agents: entries
                .map(|entry| {
                    let agent = TerminalResource {
                        session: entry.session.clone(),
                        terminal: entry.terminal,
                    };
                    (entry.session.panel.clone(), agent)
                })
                .collect(),
            root: self.machines.list().get(workspace)?.root,
            bridge: self.bridge.clone(),
            device: self.device.clone(),
            workspace: connection,
        })
    }

    /// Runs it in a task, which answers the call: it may ask the person.
    fn change_panels(&mut self, call: u64, workspace: &str, action: PanelAction) {
        let open = self.opened(workspace);
        let updates = self.machines.updates();
        tokio::spawn(async move {
            let result = match open {
                Some(open) => panel_ops::run(open, action).await,
                None => Err(ask::CLOSED.to_owned()),
            };
            let _ = updates.send(Update::Answer {
                call,
                result,
                closes: None,
            });
        });
    }

    fn answer_later(&self, call: u64, result: impl Future<Output = Value> + Send + 'static) {
        let updates = self.machines.updates();
        tokio::spawn(async move {
            views::answer(&updates, call, Ok(result.await));
        });
    }

    /// The agent a person answers: the one a chat of the panel shows, else
    /// the one in it now. Never a newer one than they saw.
    fn answering(
        &self,
        workspace: &str,
        panel: &str,
    ) -> Result<(ask::Workspace, TerminalResource), String> {
        let link = self.workspaces.ask(workspace).ok_or(ask::CLOSED)?;
        let panel = PanelId::new(panel).map_err(|error| error.to_string())?;
        let now = || {
            let read = self.workspaces.contents(workspace)?.activity.as_deref()?;
            let entry = cate_client::panel_agent_entry(read, &panel)?;
            Some(TerminalResource {
                session: entry.session.clone(),
                terminal: entry.terminal,
            })
        };
        let terminal = self
            .chats
            .answered(workspace, &panel, now)
            .ok_or("No agent is in this panel.")?;
        Ok((link, terminal))
    }

    fn document(&self, workspace: &str) -> Option<std::sync::Arc<cate_model::Document>> {
        self.workspaces.contents(workspace)?.document.clone()
    }

    fn forget_warning(&mut self, call: u64, computer: &str) {
        let name = self
            .machines
            .list()
            .computer(computer)
            .map_or_else(|| "the computer".to_owned(), |computer| computer.name);
        let open = self
            .workspaces
            .open_on(computer)
            .into_iter()
            .filter_map(|id| {
                let row = self.machines.list().get(&id)?;
                Some((id_on_computer(&id).to_owned(), row.name))
            })
            .collect();
        tokio::spawn(actions::warn_before_forgetting(
            call,
            self.machines.remote(computer),
            self.machines.updates(),
            name,
            open,
        ));
    }

    /// The tapped push's answer, once its workspace is named or cannot be.
    fn pushed(&mut self, waited: Option<u64>) -> Vec<(u64, Result<String, String>)> {
        let mut answered = Vec::new();
        let machines = &self.machines;
        self.pushed_for.retain(|(call, id)| {
            let named = machines.list().get(id).is_some();
            if !named && !machines.live(computer_of(id)) && waited != Some(*call) {
                return true;
            }
            let found = named.then(|| id.clone());
            answered.push((*call, text(&json!(found))));
            false
        });
        answered
    }

    /// Takes what a task found out, and returns the calls it answers.
    async fn update(&mut self, update: Update) -> Vec<(u64, Result<String, String>)> {
        let mut answered = Vec::new();
        let mut waited = None;
        match update {
            Update::Followed {
                key,
                follower,
                news,
            } => {
                // A list that cannot be written is still what the computer
                // says; the next change writes it.
                let _ = self.machines.followed(&key, follower, news).await;
                self.workspaces.follow(&self.machines);
            }
            Update::Workspace { id, number, news } => {
                let connected = matches!(news, News::Connected);
                self.workspaces.heard(&self.machines, &id, number, news);
                // A new connection starts every terminal's screen again and
                // opens every file again.
                if connected {
                    self.views.connected(&self.workspaces, &id);
                    for (terminal, (workspace, shown)) in &self.terminals {
                        if *workspace == id {
                            let open = Ask::Open(shown.clone());
                            self.workspaces.terminal(workspace, terminal.clone(), open);
                        }
                    }
                }
            }
            Update::Paired { call, paired } => {
                let added = match paired {
                    Ok(target) => self.machines.add(target).await,
                    Err(message) => Err(message),
                };
                let result = match added {
                    Ok(()) => json!({ "ok": true }),
                    Err(message) => json!({ "ok": false, "message": message }),
                };
                answered.push((call, text(&result)));
            }
            Update::Answer {
                call,
                result,
                closes,
            } => {
                if let Some(workspace) = closes {
                    self.workspaces.close(&workspace);
                }
                answered.push((call, result.and_then(|result| text(&result))));
            }
            Update::AskSpot { call, request, new } => {
                // A newer question cancels an older one.
                if let Some(old) = self.spot.replace(PendingSpot { call, request, new }) {
                    answered.push((old.call, text(&Value::Null)));
                }
            }
            Update::Waited(call) => waited = Some(call),
            // `push` tells the panel views.
            Update::Edited => {}
            Update::Reveal {
                workspace,
                panel,
                line,
                column,
            } => self.views.reveal(workspace, panel, line, column),
        }
        answered.extend(self.pushed(waited));
        answered
    }

    async fn dispatch(&mut self, method: &str, params: &str) -> Result<Value, String> {
        match method {
            // Back in front: a connection may have died while the app was away.
            "app.setActive" => {
                let active = parse::<Active>(method, params)?.active;
                self.workspaces.set_active(active);
                if active {
                    self.machines.wake_all();
                    self.workspaces.wake(&self.machines, None);
                }
                Ok(Value::Null)
            }
            "app.setAppearance" => {
                let dark = parse::<Appearance>(method, params)?.dark;
                self.state.set_dark(dark);
                Ok(Value::Null)
            }
            "agents.watch" => {
                let watch: WatchChat = parse(method, params)?;
                let panel = PanelId::new(watch.panel_id).map_err(|error| error.to_string())?;
                self.chats.watch(
                    self.bridge.clone(),
                    watch.view_id,
                    watch.workspace_id,
                    panel,
                    watch.subagent_id,
                    watch.pending,
                );
                Ok(Value::Null)
            }
            "agents.unwatch" => {
                self.chats.unwatch(&parse::<View>(method, params)?.view_id);
                Ok(Value::Null)
            }
            "agents.more" => {
                self.chats.more(&parse::<View>(method, params)?.view_id);
                Ok(Value::Null)
            }
            "stream.close" => {
                let close: streams::StreamData = parse(method, params)?;
                self.streams.close(&close.stream_id);
                Ok(Value::Null)
            }
            "panel.open" | "panel.close" | "buffer.open" | "buffer.edit" | "buffer.text"
            | "buffer.close" | "buffer.warm" | "browser.open" | "browser.navigated"
            | "browser.loading" | "browser.title" | "loopback.port" => self
                .views
                .handle(&self.workspaces, method, params)
                .unwrap_or(Ok(Value::Null)),
            "panel.creatable" => Ok(json!(panels::choices(false))),
            "canvas.plan" => {
                let ask = parse::<PlanSpot>(method, params)?;
                let document = self.document(&ask.workspace_id);
                Ok(json!(document.and_then(|document| spots::plan(
                    &document,
                    &ask.canvas_panel_id,
                    &ask.subject,
                    ask.visible.into(),
                    ask.source_panel_id.as_deref(),
                ))))
            }
            "canvas.freeSpot" => {
                let ask = parse::<FreeSpot>(method, params)?;
                let document = self.document(&ask.workspace_id);
                Ok(json!(document.and_then(|document| spots::free_spot(
                    &document,
                    &ask.canvas_panel_id,
                    &ask.subject,
                    ask.point,
                    ask.source_panel_id.as_deref(),
                ))))
            }
            "surface.choices" => {
                let one: Panel = parse(method, params)?;
                let document = self
                    .workspaces
                    .contents(&one.workspace_id)
                    .and_then(|contents| contents.document.as_deref());
                let choices = document
                    .and_then(|document| {
                        let id = cate_model::PanelId::new(one.panel_id).ok()?;
                        Some(panels::choices(document.canvas_node_of(&id).is_some()))
                    })
                    .unwrap_or_default();
                Ok(json!(choices))
            }
            // Answered already: a type nobody knows.
            "panel.create" => Ok(Value::Null),
            "surface.pick" => Ok(json!(false)),
            "search.set" => {
                let search: Search = parse(method, params)?;
                self.state.set_query(&search.query);
                Ok(Value::Null)
            }
            "terminal.open" => {
                let open: OpenTerminal = parse(method, params)?;
                let shown = Shown {
                    panel: PanelId::new(open.panel_id).map_err(|error| error.to_string())?,
                    wanted: None,
                    shown: true,
                };
                let ask = Ask::Open(shown.clone());
                self.workspaces
                    .terminal(&open.workspace_id, open.terminal_id.clone(), ask);
                self.terminals
                    .insert(open.terminal_id, (open.workspace_id, shown));
                Ok(Value::Null)
            }
            "terminal.input" => {
                let input: TerminalInput = parse(method, params)?;
                self.terminal(input.terminal_id, Ask::Input(input.data));
                Ok(Value::Null)
            }
            "terminal.fit" => {
                let fit: FitTerminal = parse(method, params)?;
                if let Some(size) = terminals::grid(fit.cols, fit.rows) {
                    if let Some((_, shown)) = self.terminals.get_mut(&fit.terminal_id) {
                        shown.wanted = Some(size);
                    }
                    self.terminal(fit.terminal_id, Ask::Fit(size));
                }
                Ok(Value::Null)
            }
            "terminal.show" => {
                let show: ShowTerminal = parse(method, params)?;
                if let Some((_, shown)) = self.terminals.get_mut(&show.terminal_id) {
                    shown.shown = show.shown;
                }
                self.terminal(show.terminal_id, Ask::Show(show.shown));
                Ok(Value::Null)
            }
            "terminal.take" => {
                let one: Terminal = parse(method, params)?;
                self.terminal(one.terminal_id, Ask::Take);
                Ok(Value::Null)
            }
            "terminal.close" => {
                let one: Terminal = parse(method, params)?;
                self.terminal(one.terminal_id.clone(), Ask::Close);
                self.terminals.remove(&one.terminal_id);
                Ok(Value::Null)
            }
            // A panel's screen starts when it is opened: nothing to warm.
            "panel.warm" => Ok(Value::Null),
            "links.answer" => {
                let answer: LinkAnswer = parse(method, params)?;
                if let Some(pending) = self.link.take() {
                    let choice = match answer.choice.as_str() {
                        "cate" => Some(LinkOpenTarget::Cate),
                        "external" => Some(LinkOpenTarget::External),
                        _ => None,
                    };
                    match choice {
                        None => self.answer_null(pending.call),
                        Some(choice) => {
                            self.state.settings.link_open_target = choice;
                            device::save_settings(&self.bridge, &self.state.settings).await?;
                            if choice == LinkOpenTarget::External {
                                self.open_outside(pending.call, &pending.url);
                            } else {
                                let target = links::Target::Url(pending.url);
                                self.follow_link(
                                    pending.call,
                                    pending.workspace,
                                    pending.from,
                                    target,
                                );
                            }
                        }
                    }
                }
                Ok(Value::Null)
            }
            "canvas.answerSpot" => {
                let answer: SpotAnswer = parse(method, params)?;
                if let Some(pending) = self.spot.take_if(|spot| spot.request.id == answer.id) {
                    let workspace = pending.request.workspace_id.clone();
                    let placed = answer
                        .spot
                        .and_then(|spot| Some((self.opened(&workspace)?, spot)));
                    match placed {
                        Some((open, spot)) => {
                            let placement = pending.request.placement(spot);
                            let updates = self.machines.updates();
                            tokio::spawn(links::place(
                                open,
                                pending.call,
                                workspace.clone(),
                                pending.new,
                                placement,
                                updates,
                            ));
                        }
                        None => self.answer_null(pending.call),
                    }
                }
                Ok(Value::Null)
            }
            "links.setTarget" => {
                let link: LinkTarget = parse(method, params)?;
                self.state.settings.link_open_target = link.target;
                device::save_settings(&self.bridge, &self.state.settings).await?;
                Ok(Value::Null)
            }
            "machines.forget" => {
                let one: Machine = parse(method, params)?;
                for id in self.workspaces.open_on(&one.machine) {
                    self.workspaces.close(&id);
                }
                self.machines.unregister_push(&one.machine);
                let workspaces = self.machines.forget(&one.machine).await?;
                self.workspaces.follow(&self.machines);
                Ok(json!({ "workspaceIds": workspaces }))
            }
            "machines.retry" => {
                let one: Machine = parse(method, params)?;
                self.machines.wake(&one.machine);
                self.workspaces.wake(&self.machines, Some(&one.machine));
                Ok(Value::Null)
            }
            "machines.retryAll" => {
                self.machines.wake_all();
                self.workspaces.wake(&self.machines, None);
                Ok(Value::Null)
            }
            "push.device" => {
                self.machines.set_push_device(parse(method, params)?);
                Ok(Value::Null)
            }
            // The app looks at a computer's push status: ask for it anew.
            "push.refresh" => {
                parse::<Machine>(method, params)?;
                self.machines.push_refresh().send_modify(|_| {});
                Ok(Value::Null)
            }
            // The Rust engine takes no update from a paired device.
            "machines.update" => {
                parse::<Machine>(method, params)?;
                Ok(json!({ "ok": false, "message": "Update Cate on the computer itself." }))
            }
            "workspaces.open" => {
                let one: Workspace = parse(method, params)?;
                self.workspaces.open(&self.machines, &one.workspace_id)?;
                Ok(Value::Null)
            }
            "workspaces.retry" => {
                let one: Workspace = parse(method, params)?;
                self.machines.wake(computer_of(&one.workspace_id));
                self.workspaces.retry(&self.machines, &one.workspace_id);
                Ok(Value::Null)
            }
            "workspaces.removeWarning" => {
                let one: Workspace = parse(method, params)?;
                let row = self
                    .machines
                    .list()
                    .get(&one.workspace_id)
                    .ok_or("This phone does not know the workspace.")?;
                let computer = self
                    .machines
                    .list()
                    .computer(&row.computer)
                    .map_or_else(String::new, |computer| computer.name);
                let removing = cate_client::StoppingWorkspace {
                    name: row.name,
                    work: row.work,
                };
                let (message, detail) = remove_warning(&computer, &[removing]);
                Ok(json!({ "message": message, "detail": detail }))
            }
            // `begin` took it: a trust answer with nothing to store.
            "workspaces.answerTrust" => Ok(json!({ "ok": true })),
            // Named already, or never will be.
            "workspaces.pushed" => {
                let pushed: Pushed = parse(method, params)?;
                let computer = format!("paired:{}", pushed.machine_id);
                let id = workspace_id_on(&computer, &pushed.workspace);
                Ok(json!(self.machines.list().get(&id).map(|row| row.id)))
            }
            other => Err(format!("unknown core method {other}")),
        }
    }

    fn terminal(&self, terminal: String, ask: Ask) {
        if let Some((workspace, _)) = self.terminals.get(&terminal) {
            self.workspaces.terminal(workspace, terminal, ask);
        }
    }

    fn push(&mut self) {
        self.agents.sync(&self.workspaces);
        self.views.sync(&self.machines, &self.workspaces);
        self.chats.sync(&self.workspaces, |workspace, panel| {
            self.agents.asking(workspace, panel)
        });
        let json = self.state.json(
            &self.machines,
            &self.workspaces,
            &mut self.agents,
            self.link.as_ref().map(|link| link.url.as_str()),
            self.spot.as_ref().map(|spot| &spot.request),
        );
        if json != self.pushed {
            self.bridge.tell("core.state", json!({ "json": json }));
            self.pushed = json;
        }
    }
}

fn text(value: &Value) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

fn parse<T: serde::de::DeserializeOwned>(method: &str, params: &str) -> Result<T, String> {
    serde_json::from_str(params).map_err(|error| format!("{method}: {error}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WatchChat {
    view_id: String,
    workspace_id: String,
    panel_id: String,
    subagent_id: Option<String>,
    pending: Option<String>,
}

/// A file a chat shows.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatFile {
    workspace_id: String,
    panel_id: String,
    subagent_id: Option<String>,
    id: String,
    /// How long a previewed image's longer side needs to be.
    #[serde(default)]
    max_pixels: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    view_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatePanel {
    workspace_id: String,
    #[serde(rename = "type")]
    kind: String,
    placement: Option<spots::Placement>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Panel {
    workspace_id: String,
    panel_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewArea {
    workspace_id: String,
    area_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanSpot {
    workspace_id: String,
    canvas_panel_id: String,
    subject: spots::Subject,
    visible: map::AppRect,
    source_panel_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FreeSpot {
    workspace_id: String,
    canvas_panel_id: String,
    subject: spots::Subject,
    point: cate_model::Point,
    source_panel_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetWorktree {
    workspace_id: String,
    panel_id: String,
    worktree_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PickSurface {
    workspace_id: String,
    panel_id: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Pair {
    input: String,
}

#[derive(Deserialize)]
struct Machine {
    machine: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workspace {
    workspace_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rename {
    workspace_id: String,
    name: String,
}

#[derive(Deserialize)]
struct Folders {
    machine: String,
    path: String,
}

#[derive(Deserialize)]
struct AddFolder {
    machine: String,
    root: String,
}

#[derive(Deserialize)]
struct Power {
    machine: String,
    duration: Value,
}

#[derive(Deserialize)]
struct Trust {
    trusted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pushed {
    machine_id: String,
    workspace: String,
}

#[derive(Deserialize)]
struct Active {
    active: bool,
}

#[derive(Deserialize)]
struct Appearance {
    dark: bool,
}

#[derive(Deserialize)]
struct Search {
    query: String,
}

#[derive(Deserialize)]
struct LinkTarget {
    target: device::LinkOpenTarget,
}

#[cfg(test)]
mod tests {
    #[test]
    fn typing_and_sizing_a_terminal_leave_the_state_as_it_is() {
        for method in ["terminal.input", "terminal.fit", "terminal.show"] {
            assert!(super::leaves_state(method));
        }
        for method in [
            "terminal.open",
            "terminal.close",
            "panel.create",
            "search.set",
        ] {
            assert!(!super::leaves_state(method));
        }
    }
}
