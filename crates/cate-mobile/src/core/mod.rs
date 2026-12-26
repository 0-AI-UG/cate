//! The core the app runs: it takes calls in the order they arrive, asks the
//! app for native primitives, and pushes its whole state on every change.

mod bridge;
mod computers;
mod device;
mod state;
mod theme;
mod words;

use bridge::{Bridge, Pending};
use cate_protocol::{ClientDeclaration, rendezvous::ConnectService};
use computers::{Dialer, Machines, Update};
use serde::Deserialize;
use serde_json::{Value, json};
use state::State;
use std::{thread::JoinHandle, time::Duration};
use tokio::sync::mpsc;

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
                if let Some(result) = app.handle(&call).await {
                    app.push();
                    bridge.reply(call.id, result);
                } else {
                    app.push();
                }
            }
            Some(update) = updates.recv() => {
                let answered = app.update(update).await;
                app.push();
                if let Some((call, result)) = answered {
                    bridge.reply(call, result);
                }
            }
            _ = refresh.tick() => app.push(),
        }
    }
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
            public_key: identity.tls.public_key().to_vec(),
            name: info.device,
            features: info.features,
        };
        if !declaration.valid() {
            return Err("the device's name cannot be shown to a computer".into());
        }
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
            bridge,
            pushed: String::new(),
        })
    }

    /// The answer to a call, or none yet for one that goes on by itself.
    async fn handle(&mut self, call: &Call) -> Option<Result<String, String>> {
        if call.method == "machines.pair" {
            return match parse::<Pair>(&call.method, &call.params) {
                Ok(pair) => {
                    self.machines.pair(call.id, pair.input);
                    None
                }
                Err(error) => Some(Err(error)),
            };
        }
        let result = self.dispatch(&call.method, &call.params).await;
        Some(result.and_then(|result| text(&result)))
    }

    /// Takes what a task found out, and returns the call it answers.
    async fn update(&mut self, update: Update) -> Option<(u64, Result<String, String>)> {
        match update {
            Update::Followed {
                key,
                follower,
                news,
            } => {
                // A list that cannot be written is still what the computer
                // says; the next change writes it.
                let _ = self.machines.followed(&key, follower, news).await;
                None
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
                Some((call, text(&result)))
            }
        }
    }

    async fn dispatch(&mut self, method: &str, params: &str) -> Result<Value, String> {
        match method {
            // Back in front: a connection may have died while the app was away.
            "app.setActive" => {
                if parse::<Active>(method, params)?.active {
                    self.machines.wake_all();
                }
                Ok(Value::Null)
            }
            // The one theme is dark whatever the system says.
            "app.setAppearance" => parse::<Appearance>(method, params).map(|_| Value::Null),
            "search.set" => {
                let search: Search = parse(method, params)?;
                self.state.set_query(&search.query);
                Ok(Value::Null)
            }
            "links.setTarget" => {
                let link: LinkTarget = parse(method, params)?;
                self.state.settings.link_open_target = link.target;
                device::save_settings(&self.bridge, &self.state.settings).await?;
                Ok(Value::Null)
            }
            "machines.forgetWarning" => {
                let one: Machine = parse(method, params)?;
                Ok(self.machines.forget_warning(&one.machine))
            }
            "machines.forget" => {
                let one: Machine = parse(method, params)?;
                let workspaces = self.machines.forget(&one.machine).await?;
                Ok(json!({ "workspaceIds": workspaces }))
            }
            "machines.retry" => {
                let one: Machine = parse(method, params)?;
                self.machines.wake(&one.machine);
                Ok(Value::Null)
            }
            "machines.retryAll" => {
                self.machines.wake_all();
                Ok(Value::Null)
            }
            other => Err(format!("unknown core method {other}")),
        }
    }

    fn push(&mut self) {
        let json = self.state.json(&self.machines);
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
struct Pair {
    input: String,
}

#[derive(Deserialize)]
struct Machine {
    machine: String,
}

#[derive(Deserialize)]
struct Active {
    active: bool,
}

#[derive(Deserialize)]
struct Appearance {
    #[serde(rename = "dark")]
    _dark: bool,
}

#[derive(Deserialize)]
struct Search {
    query: String,
}

#[derive(Deserialize)]
struct LinkTarget {
    target: device::LinkOpenTarget,
}
