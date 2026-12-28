//! A phone for host tests: it keeps what the app keeps, answers what the core
//! asks, and records what the core tells it.
#![allow(dead_code)]

mod computer;
mod desk;
#[allow(unused_imports)]
pub use computer::{Computer, Service, kind, listed, machine, pair, paired};
#[allow(unused_imports)]
pub use desk::Desk;

use cate_mobile::{Core, Event};
use cate_protocol::rendezvous::ConnectService;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::mpsc,
    time::{Duration, Instant},
};

/// What the app keeps between launches.
#[derive(Default)]
pub struct Stored {
    pub keychain: HashMap<String, String>,
    pub files: HashMap<String, String>,
}

pub struct Phone {
    core: Core,
    events: mpsc::Receiver<Event>,
    pub stored: Stored,
    /// The last state pushed.
    pub state: Value,
    pub ready: bool,
    /// What the core asked the app to show, and to take back.
    pub notifications: Vec<Value>,
    pub withdrawn: Vec<String>,
    /// What the core asked the person, and what they will say.
    pub questions: Vec<Value>,
    pub confirms: bool,
    /// What they will pick instead, where there is more than yes and no.
    pub picks: Option<Value>,
    /// What the core told the app's terminals.
    pub terminals: Vec<Value>,
    /// What the core told the app's panel and text views.
    pub views: Vec<(String, Value)>,
    /// What the core told the app's loopback streams.
    pub streams: Vec<Value>,
    replies: HashMap<u64, Result<String, String>>,
    next: u64,
}

const WAIT: Duration = Duration::from_secs(60);

impl Phone {
    pub fn start(stored: Stored) -> Self {
        Self::start_with(stored, None)
    }

    /// A phone that reaches computers elsewhere through `service`.
    pub fn start_with(stored: Stored, service: Option<ConnectService>) -> Self {
        let (sender, events) = mpsc::channel();
        let core = Core::start_with(service, move |event| {
            let _ = sender.send(event);
        })
        .unwrap();
        Self {
            core,
            events,
            stored,
            state: Value::Null,
            ready: false,
            notifications: Vec::new(),
            withdrawn: Vec::new(),
            questions: Vec::new(),
            confirms: false,
            picks: None,
            terminals: Vec::new(),
            views: Vec::new(),
            streams: Vec::new(),
            replies: HashMap::new(),
            next: 1,
        }
    }

    /// Stops the core and keeps what the app keeps.
    pub fn stop(self) -> Stored {
        self.stored
    }

    pub fn booted() -> Self {
        let mut phone = Self::start(Stored::default());
        phone.until("ready", |phone| phone.ready);
        phone
    }

    /// Takes the core's events until `met`.
    pub fn until(&mut self, what: &str, met: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !met(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).unwrap_or_else(|_| {
                panic!(
                    "waited for {what}; terminals: {:?}; state: {}",
                    self.terminals, self.state
                )
            });
            self.take(event);
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Reply { id, result } => {
                self.replies.insert(id, result);
            }
            Event::Request { id, method, params } => {
                let text = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
                let answer = match method {
                    "app.info" => json!({ "device": "Test phone", "features": ["webview"] }),
                    "keychain.get" => json!(self.stored.keychain.get(&text("name"))),
                    "keychain.set" => {
                        self.stored.keychain.insert(text("name"), text("value"));
                        Value::Null
                    }
                    "device.get" => json!(self.stored.files.get(&text("name"))),
                    "device.set" => {
                        self.stored.files.insert(text("name"), text("json"));
                        Value::Null
                    }
                    "core.state" => {
                        self.state = serde_json::from_str(&text("json")).unwrap();
                        Value::Null
                    }
                    "app.confirm" => {
                        self.questions.push(params.clone());
                        self.picks.clone().unwrap_or(json!(self.confirms))
                    }
                    "terminal.event" => {
                        self.terminals.push(params.clone());
                        Value::Null
                    }
                    "view.event" => {
                        let event = serde_json::from_str(&text("json")).unwrap();
                        self.views.push((text("viewId"), event));
                        Value::Null
                    }
                    "stream.event" => {
                        self.streams.push(params.clone());
                        Value::Null
                    }
                    "notification.show" => {
                        self.notifications.push(params.clone());
                        Value::Null
                    }
                    "notification.withdraw" => {
                        self.withdrawn.push(text("id"));
                        Value::Null
                    }
                    "core.ready" => {
                        self.ready = true;
                        Value::Null
                    }
                    // Nothing is advertised to a phone on a test host.
                    "mdns.discover" => json!([]),
                    "core.failed" => panic!("the core failed: {}", text("message")),
                    other => panic!("unexpected request {other}"),
                };
                self.core.answer(id, Ok(&answer.to_string()));
            }
        }
    }

    /// Calls the core and waits for its answer.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.core.call(id, method, &params.to_string());
        self.until(method, |phone| phone.replies.contains_key(&id));
        self.replies
            .remove(&id)
            .unwrap()
            .map(|json| serde_json::from_str(&json).unwrap())
    }
}
