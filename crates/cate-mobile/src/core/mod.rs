//! The core the app runs: it takes calls in the order they arrive, asks the
//! app for native primitives, and pushes its whole state on every change.

mod bridge;
mod device;
mod state;
mod theme;

use bridge::{Bridge, Pending};
use serde::Deserialize;
use serde_json::{Value, json};
use state::State;
use std::thread::JoinHandle;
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
        let (calls, receiver) = mpsc::unbounded_channel();
        let bridge = Bridge::new(sink);
        let pending = bridge.pending();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let thread = std::thread::Builder::new()
            .name("cate-core".into())
            .spawn(move || runtime.block_on(run(bridge, receiver)))?;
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

async fn run(bridge: Bridge, mut calls: mpsc::UnboundedReceiver<Call>) {
    let mut app = match App::boot(bridge.clone()).await {
        Ok(app) => app,
        Err(message) => {
            bridge.tell("core.failed", json!({ "message": message }));
            return;
        }
    };
    app.push();
    bridge.tell("core.ready", json!({}));
    while let Some(call) = calls.recv().await {
        let result = app.handle(&call.method, &call.params).await;
        app.push();
        bridge.reply(call.id, result);
    }
}

#[derive(Deserialize)]
struct AppInfo {
    #[serde(rename = "device")]
    _device: String,
}

struct App {
    bridge: Bridge,
    state: State,
    /// The state last pushed; one that did not change is not pushed again.
    pushed: String,
}

impl App {
    async fn boot(bridge: Bridge) -> Result<Self, String> {
        let _info: AppInfo = bridge.ask("app.info", json!({})).await?;
        let identity = device::identity(&bridge).await?;
        let settings = device::settings(&bridge).await?;
        Ok(Self {
            state: State::new(identity.client_id, settings),
            bridge,
            pushed: String::new(),
        })
    }

    async fn handle(&mut self, method: &str, params: &str) -> Result<String, String> {
        let result = self.dispatch(method, params).await?;
        serde_json::to_string(&result).map_err(|error| error.to_string())
    }

    async fn dispatch(&mut self, method: &str, params: &str) -> Result<Value, String> {
        match method {
            // There is nothing to wake or repaint yet: no connection, and the
            // one theme is dark whatever the system says.
            "app.setActive" => parse::<Active>(method, params).map(|_| Value::Null),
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
            other => Err(format!("unknown core method {other}")),
        }
    }

    fn push(&mut self) {
        let json = self.state.json();
        if json != self.pushed {
            self.bridge.tell("core.state", json!({ "json": json }));
            self.pushed = json;
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(method: &str, params: &str) -> Result<T, String> {
    serde_json::from_str(params).map_err(|error| format!("{method}: {error}"))
}

#[derive(Deserialize)]
struct Active {
    #[serde(rename = "active")]
    _active: bool,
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
