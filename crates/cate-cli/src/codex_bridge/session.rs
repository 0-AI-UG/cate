//! What the bridge knows of the sessions, what it tells Cate of them and what
//! it does with what Cate wants.
use serde_json::{Map, Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};
use tokio::{
    sync::{Notify, watch},
    time::timeout,
};

use super::{
    cate::{Cate, Next},
    client,
    words::{self, given, put, truthy},
};

/// A question Codex asks and waits for.
struct Ask {
    ask_id: String,
    at: Map<String, Value>,
}
/// Questions it asks while it works on. They stay open after its turn. An
/// answer is a message of the person's.
struct Beside {
    ask_id: String,
    session: String,
    /// Each with the id an answer names it by.
    questions: Vec<Value>,
}

#[derive(Default)]
struct State {
    /// The sessions the server has open.
    threads: HashMap<String, Map<String, Value>>,
    /// Those Cate's client joined or joins; true once it did.
    joined: HashMap<String, watch::Receiver<bool>>,
    /// The one the terminal shows.
    shown: Option<String>,
    turns: HashSet<String>,
    /// How the person last let each session work, for when its plan is
    /// approved.
    working: HashMap<String, Value>,
    /// The plan a running turn wrote, by session.
    plans: HashMap<String, String>,
    /// What Cate calls the offer to go on with the last one, by session.
    offers: HashMap<String, String>,
    /// Sessions the person compacts: Codex runs that as a turn, but it is none.
    compacts: HashSet<String>,
    items: HashSet<String>,
    asks: Vec<Ask>,
    patches: HashMap<String, Value>,
    beside: Vec<Beside>,
}

impl State {
    /// Fields of a session's event: an agent it started speaks through it.
    fn from(&self, session: &str) -> Option<Map<String, Value>> {
        let mut thread = self.threads.get(session)?;
        if thread.get("ephemeral").is_some_and(truthy) {
            return None;
        }
        let child = parent(thread).map(|_| thread.get("id").cloned());
        // Bounded, should sessions name each other as parents.
        for _ in 0..self.threads.len() {
            let Some(up) = parent(thread).and_then(|id| self.threads.get(id)) else {
                break;
            };
            thread = up;
        }
        let mut at = about(thread);
        put(&mut at, "agent_id", child.flatten());
        Some(at)
    }

    fn turn_id(&self, session: &str) -> Option<String> {
        let turn = self.threads.get(session)?.get("turnId")?;
        turn.as_str().map(str::to_owned)
    }

    fn set_turn_id(&mut self, session: &str, turn: Option<&Value>) {
        if let Some(thread) = self.threads.get_mut(session) {
            thread.remove("turnId");
            put(thread, "turnId", turn.cloned());
        }
    }

    /// Takes what is newly said of a session.
    fn learn(&mut self, thread: &Value) {
        let (Some(id), Some(fields)) = (thread["id"].as_str(), thread.as_object()) else {
            return;
        };
        let known = self.threads.entry(id.into()).or_default();
        known.extend(fields.clone());
        known.remove("turns");
    }
}

fn parent(thread: &Map<String, Value>) -> Option<&str> {
    let parent = thread.get("parentThreadId")?.as_str()?;
    (!parent.is_empty()).then_some(parent)
}

fn about(thread: &Map<String, Value>) -> Map<String, Value> {
    let mut about = Map::new();
    put(&mut about, "session_id", thread.get("id").cloned());
    put(&mut about, "transcript_path", thread.get("path").cloned());
    put(&mut about, "cwd", thread.get("cwd").cloned());
    about
}

/// An event's payload: its name, the session's fields, and its own.
fn event(name: &str, at: &Map<String, Value>, own: Value) -> Map<String, Value> {
    let mut payload = Map::from_iter([("hook_event_name".to_owned(), json!(name))]);
    payload.extend(at.clone());
    if let Value::Object(own) = own {
        payload.extend(own);
    }
    payload
}

fn words_of(text: &str) -> Value {
    json!([{"type": "text", "text": text, "text_elements": []}])
}

pub struct Bridge {
    state: RefCell<State>,
    pub client: client::Shared,
    cate: Cate,
    /// Where the server listens now.
    server: RefCell<String>,
    over: Cell<bool>,
    /// The terminal has opened its first session.
    opened: Notify,
}

impl Bridge {
    pub fn new(cate: Cate) -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::default(),
            client: client::Shared::default(),
            cate,
            server: RefCell::default(),
            over: Cell::new(false),
            opened: Notify::new(),
        })
    }

    pub fn server(&self) -> String {
        self.server.borrow().clone()
    }

    pub fn serves(&self, address: String) {
        *self.server.borrow_mut() = address;
    }

    pub fn stop(&self) {
        self.over.set(true);
    }

    pub async fn connect(self: &Rc<Self>, token: &str) -> std::io::Result<()> {
        let bridge = self.clone();
        let address = self.server();
        client::connect(&self.client, &address, token, move |message| {
            bridge.heard(&message);
        })
        .await?;
        let hello = json!({
            "clientInfo": {"name": "cate", "title": "Cate", "version": "1"},
            "capabilities": {"experimentalApi": true},
        });
        let answer = client::call(&self.client, "initialize", hello);
        timeout(Duration::from_secs(15), answer)
            .await
            .map_err(std::io::Error::other)?
            .map_err(std::io::Error::other)?;
        client::send(&self.client, &json!({"method": "initialized"}));
        Ok(())
    }

    fn post(&self, payload: Map<String, Value>) {
        self.cate.post(payload);
    }

    // What the door hears of the terminal.

    pub fn compacts(&self, session: &str) {
        self.state.borrow_mut().compacts.insert(session.into());
    }

    pub fn works(&self, session: &str, mode: Value) {
        self.state.borrow_mut().working.insert(session.into(), mode);
    }

    /// The server's answer to the terminal's request for a session.
    pub fn terminal_opened(self: &Rc<Self>, how: &str, thread: &Value) {
        if how == "thread/start" {
            let mut state = self.state.borrow_mut();
            let (Some(id), Some(fields)) = (thread["id"].as_str(), thread.as_object()) else {
                return;
            };
            // What was heard of it since is newer.
            let mut merged = fields.clone();
            merged.extend(state.threads.remove(id).unwrap_or_default());
            merged.remove("turns");
            state.threads.insert(id.into(), merged);
            return;
        }
        // A saved session.
        self.state.borrow_mut().learn(thread);
        let Some(id) = thread["id"].as_str().map(str::to_owned) else {
            return;
        };
        if truthy(&thread["ephemeral"]) {
            return;
        }
        let bridge = self.clone();
        let thread = thread.clone();
        tokio::task::spawn_local(async move {
            bridge.join(&id, true).await;
            bridge.show(&thread);
        });
    }

    fn show(&self, thread: &Value) {
        let id = thread["id"].as_str();
        let child = thread.as_object().and_then(parent).is_some();
        let Some(id) = id.filter(|_| !truthy(&thread["ephemeral"]) && !child) else {
            return;
        };
        let at = {
            let mut state = self.state.borrow_mut();
            if state.shown.as_deref() == Some(id) {
                return;
            }
            if state.shown.replace(id.into()).is_none() {
                self.opened.notify_one();
            }
            thread.as_object().map(about).unwrap_or_default()
        };
        self.post(event("SessionStart", &at, Value::Null));
    }

    fn turn_starts(&self, session: &str, turn: &Value) {
        let (at, thread) = {
            let mut state = self.state.borrow_mut();
            let Some(at) = state.from(session) else {
                return;
            };
            if !state.turns.insert(turn["id"].to_string()) || state.compacts.remove(session) {
                return;
            }
            state.offers.remove(session);
            state.beside.retain(|ask| ask.session != session);
            let thread = state.threads.get(session).cloned();
            (at, thread.map(Value::Object))
        };
        let child = at.contains_key("agent_id");
        if let (false, Some(thread)) = (child, thread) {
            self.show(&thread);
        }
        let name = if child { "SubagentStart" } else { "TurnStart" };
        let mut payload = event(name, &at, Value::Null);
        put(&mut payload, "turn_id", turn.get("id").cloned());
        self.post(payload);
    }

    fn turn_ends(self: &Rc<Self>, session: &str, turn: &Value) {
        let Some(at) = self.state.borrow().from(session) else {
            return;
        };
        self.turn_starts(session, turn);
        if at.contains_key("agent_id") {
            return self.post(event("SubagentStop", &at, Value::Null));
        }
        let status = turn["status"].as_str();
        let plan = self.state.borrow_mut().plans.remove(session);
        let plan = plan.filter(|plan| !plan.is_empty() && status == Some("completed"));
        let mut payload = event("TurnEnd", &at, Value::Null);
        put(&mut payload, "turn_id", turn.get("id").cloned());
        if let Some(plan) = plan {
            let ask_id = format!("plan:{}", turn["id"].as_str().unwrap_or_default());
            self.offer(session.into(), ask_id.clone());
            payload.insert("plan".into(), plan.into());
            payload.insert("ask_id".into(), ask_id.into());
        }
        if status == Some("interrupted") {
            payload.insert("interrupted".into(), true.into());
        }
        if status == Some("failed") {
            let error = given(&turn["error"]["message"]).cloned();
            let error = error.unwrap_or_else(|| json!("The request failed."));
            payload.insert("error".into(), error);
        }
        self.post(payload);
    }

    fn item(&self, session: &str, value: &Value, turn: &Value, done: bool, started_at: &Value) {
        let Some(at) = self.state.borrow().from(session) else {
            return;
        };
        if value["type"] == "contextCompaction" {
            let name = if done { "PostCompact" } else { "PreCompact" };
            let mut payload = event(name, &at, Value::Null);
            put(&mut payload, "turn_id", given(turn).cloned());
            return self.post(payload);
        }
        let Some(call) = words::tool(value) else {
            return;
        };
        let id = value["id"].to_string();
        let late = {
            let mut state = self.state.borrow_mut();
            if done {
                state.items.remove(&id);
            } else if !state.items.insert(id) {
                return;
            }
            // One that ran on ends after its turn, whatever runs by then.
            done && state.turn_id(session).as_deref() != turn.as_str()
        };
        let name = if done { "PostToolUse" } else { "PreToolUse" };
        let mut payload = event(name, &at, Value::Null);
        put(
            &mut payload,
            "turn_id",
            given(turn).filter(|_| !late).cloned(),
        );
        put(&mut payload, "tool_use_id", value.get("id").cloned());
        payload.insert("tool_name".into(), call.name.into());
        put(&mut payload, "tool_input", call.input);
        put(
            &mut payload,
            "cwd",
            Some(&value["cwd"]).filter(|v| truthy(v)).cloned(),
        );
        put(
            &mut payload,
            "started_at_ms",
            Some(started_at).filter(|v| truthy(v)).cloned(),
        );
        if done {
            let mut response = Map::new();
            put(&mut response, "output", call.output);
            put(
                &mut response,
                "status",
                call.failed.then(|| json!("failed")),
            );
            payload.insert("tool_response".into(), response.into());
        }
        self.post(payload);
    }

    // What Codex asks.

    fn asked(self: &Rc<Self>, id: &Value, method: &str, params: &Value) {
        let Some(session) = params["threadId"].as_str() else {
            return;
        };
        let name = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
        let ask_id = format!("{session}:{name}");
        let command = method == "item/commandExecution/requestApproval";
        let files = method == "item/fileChange/requestApproval";
        let questions = (method == "item/tool/requestUserInput")
            .then(|| params["questions"].as_array().cloned())
            .flatten();
        let rule = given(&params["proposedExecpolicyAmendment"])
            .filter(|_| command)
            .cloned();
        let mut input = Map::new();
        let tool = {
            let state = self.state.borrow();
            if command {
                input.insert("command".into(), words::ran(&params["command"]).into());
                put(&mut input, "description", given(&params["reason"]).cloned());
                "Bash"
            } else if files {
                let item = params["itemId"].as_str().unwrap_or_default();
                put(&mut input, "changes", state.patches.get(item).cloned());
                "apply_patch"
            } else if let Some(questions) = &questions {
                input.insert("questions".into(), questions.clone().into());
                "request_user_input"
            } else {
                let reason = given(&params["reason"]).or_else(|| given(&params["message"]));
                put(&mut input, "reason", reason.cloned());
                "request_permissions"
            }
        };
        let answerable = command || files || questions.is_some();
        let at = {
            let mut state = self.state.borrow_mut();
            let Some(at) = state.from(session) else {
                return;
            };
            if state.asks.iter().any(|ask| ask.ask_id == ask_id) {
                return;
            }
            state.asks.push(Ask {
                ask_id: ask_id.clone(),
                at: at.clone(),
            });
            at
        };
        let for_session = files || command && !truthy(&params["networkApprovalContext"]);
        let mut payload = event("Ask", &at, Value::Null);
        put(&mut payload, "turn_id", params.get("turnId").cloned());
        payload.insert("ask_id".into(), ask_id.clone().into());
        put(&mut payload, "tool_use_id", params.get("itemId").cloned());
        payload.insert("answerable".into(), answerable.into());
        payload.insert("tool_name".into(), tool.into());
        payload.insert("tool_input".into(), input.into());
        put(&mut payload, "rule", rule.clone());
        payload.insert("for_session".into(), for_session.into());
        self.post(payload);
        if !answerable {
            return;
        }
        let bridge = self.clone();
        let id = id.clone();
        tokio::task::spawn_local(async move {
            let open = |state: &State| state.asks.iter().any(|ask| ask.ask_id == ask_id);
            let Some(said) = bridge.answered(&ask_id, open).await else {
                return;
            };
            let result = match &questions {
                Some(questions) => words::answers(&said, questions),
                None => json!({"decision": words::decision(&said, rule.as_ref())}),
            };
            client::send(&bridge.client, &json!({"id": id, "result": result}));
        });
    }

    /// Cate's answer, unless it is given in the terminal before.
    async fn answered(&self, ask_id: &str, open: impl Fn(&State) -> bool) -> Option<Value> {
        while !self.over.get() && open(&self.state.borrow()) {
            match self.cate.command(Some(ask_id), false).await {
                Next::Over => break,
                Next::Nothing => {}
                Next::Given(mut next) => {
                    if next["kind"] == "answer" && open(&self.state.borrow()) {
                        return Some(next["answer"].take()).filter(truthy);
                    }
                }
            }
        }
        None
    }

    /// Goes on from a plan as the person says, unless a turn starts before.
    fn offer(self: &Rc<Self>, session: String, ask_id: String) {
        self.state
            .borrow_mut()
            .offers
            .insert(session.clone(), ask_id.clone());
        let bridge = self.clone();
        tokio::task::spawn_local(async move {
            let open = |state: &State| state.offers.get(&session) == Some(&ask_id);
            let Some(said) = bridge.answered(&ask_id, open).await else {
                return;
            };
            if said["kind"] == "revise" {
                bridge.prompt(&session, said["text"].as_str().unwrap_or_default(), None);
            } else if said["kind"] == "allow" {
                let mode = bridge.state.borrow().working.get(&session).cloned();
                bridge.prompt(&session, "Implement the plan.", mode);
            }
        });
    }

    fn settled(&self, ask_id: &str) {
        let ask = {
            let asks = &mut self.state.borrow_mut().asks;
            let Some(at) = asks.iter().position(|ask| ask.ask_id == ask_id) else {
                return;
            };
            asks.remove(at)
        };
        self.post(event("AskEnd", &ask.at, json!({"ask_id": ask_id})));
    }

    fn asks_beside(self: &Rc<Self>, session: &str, questions: Vec<Value>, turn: &Value) {
        let Some(ask_id) = questions[0]["id"].as_str().map(str::to_owned) else {
            return;
        };
        let at = {
            let mut state = self.state.borrow_mut();
            let Some(at) = state.from(session) else {
                return;
            };
            // The terminal shows none of an agent it started either.
            if at.contains_key("agent_id") || state.beside.iter().any(|one| one.ask_id == ask_id) {
                return;
            }
            state.beside.push(Beside {
                ask_id: ask_id.clone(),
                session: session.into(),
                questions: questions.clone(),
            });
            at
        };
        let shown: Vec<Value> = questions
            .iter()
            .map(|one| {
                let mut question = Map::new();
                put(&mut question, "question", one.get("title").cloned());
                let options = one["options"].as_array().map(|all| {
                    let labelled = |label: &Value| json!({"label": label});
                    all.iter().map(labelled).collect::<Vec<_>>()
                });
                put(&mut question, "options", options.map(Value::from));
                question.into()
            })
            .collect();
        let mut payload = event("Ask", &at, Value::Null);
        put(&mut payload, "turn_id", given(turn).cloned());
        payload.insert("ask_id".into(), ask_id.clone().into());
        payload.insert("standing".into(), true.into());
        payload.insert("tool_name".into(), "request_user_input".into());
        payload.insert("tool_input".into(), json!({"questions": shown}));
        self.post(payload);
        let bridge = self.clone();
        let session = session.to_owned();
        tokio::task::spawn_local(async move {
            let open = |state: &State| state.beside.iter().any(|one| one.ask_id == ask_id);
            let Some(said) = bridge.answered(&ask_id, open).await else {
                return;
            };
            let text = words::reply(&said, &questions);
            let Some(turn) = bridge.state.borrow().turn_id(&session) else {
                return bridge.prompt(&session, &text, None);
            };
            let steer =
                json!({"threadId": session, "expectedTurnId": turn, "input": words_of(&text)});
            // Its turn may end just now.
            if client::call(&bridge.client, "turn/steer", steer)
                .await
                .is_err()
            {
                bridge.prompt(&session, &text, None);
            }
        });
    }

    /// The person answered some of those in the terminal.
    fn said_beside(self: &Rc<Self>, session: &str, item: &Value, turn: &Value) {
        let text = item["content"]
            .as_array()
            .and_then(|parts| parts.iter().find(|part| part["type"] == "text"))
            .and_then(|part| part["text"].as_str())
            .unwrap_or_default();
        let Some(replied) = words::replied(text) else {
            return;
        };
        let answered = |question: &Value| {
            let id = question["id"].as_str();
            replied.iter().any(|one| Some(one.as_str()) == id)
        };
        let mut over = Vec::new();
        self.state.borrow_mut().beside.retain_mut(|one| {
            if one.session != session || !one.questions.iter().any(answered) {
                return true;
            }
            one.questions.retain(|question| !answered(question));
            over.push((one.ask_id.clone(), std::mem::take(&mut one.questions)));
            false
        });
        for (ask_id, left) in over {
            let at = self.state.borrow().from(session).unwrap_or_default();
            let mut payload = event("AskEnd", &at, Value::Null);
            put(&mut payload, "turn_id", given(turn).cloned());
            payload.insert("ask_id".into(), ask_id.into());
            self.post(payload);
            if !left.is_empty() {
                self.asks_beside(session, left, turn);
            }
        }
    }

    // What Cate wants.

    /// What the connected panels say goes into the session just before a
    /// prompt. A prompt goes without it when that does not work.
    pub async fn give_context(&self, session: &str) {
        // Codex asks for a title in a session of its own.
        let ephemeral = |thread: &Map<String, Value>| thread.get("ephemeral").is_some_and(truthy);
        if self
            .state
            .borrow()
            .threads
            .get(session)
            .is_some_and(ephemeral)
        {
            return;
        }
        let Some(text) = self.cate.prompt_context(session).await else {
            return;
        };
        let item = json!({
            "type": "message",
            "role": "developer",
            "content": [{"type": "input_text", "text": text}],
        });
        let params = json!({"threadId": session, "items": [item]});
        let injected = client::call(&self.client, "thread/inject_items", params);
        let _ = timeout(Duration::from_secs(5), injected).await;
    }

    /// As the person's; `mode`: how the session works from here on.
    fn prompt(self: &Rc<Self>, session: &str, text: &str, mode: Option<Value>) {
        let bridge = self.clone();
        let session = session.to_owned();
        let mut params = Map::from_iter([
            ("threadId".to_owned(), json!(session)),
            ("input".to_owned(), words_of(text)),
        ]);
        put(&mut params, "collaborationMode", mode);
        tokio::task::spawn_local(async move {
            bridge.give_context(&session).await;
            let started = client::call(&bridge.client, "turn/start", params.into());
            if started.await.is_ok() {
                bridge.join(&session, false).await;
            }
        });
    }

    /// Does what Cate wants until it wants nothing more.
    pub async fn obey(self: Rc<Self>) {
        // Codex refuses a prompt for a session it has not opened yet.
        self.opened.notified().await;
        if !matches!(self.cate.command(None, true).await, Next::Nothing) {
            return;
        }
        while !self.over.get() {
            let next = match self.cate.command(None, false).await {
                Next::Over => return,
                Next::Nothing => continue,
                Next::Given(next) => next,
            };
            let shown = self.state.borrow().shown.clone();
            let Some(session) = next["sessionId"].as_str().map(str::to_owned).or(shown) else {
                continue;
            };
            if next["kind"] == "prompt" {
                self.prompt(&session, next["text"].as_str().unwrap_or_default(), None);
            }
            let turn = self.state.borrow().turn_id(&session);
            if let (true, Some(turn)) = (next["kind"] == "interrupt", turn) {
                let params = json!({"threadId": session, "turnId": turn});
                client::call_then(&self.client, "turn/interrupt", params, Box::new(|_| {}));
            }
        }
    }

    // The server.

    /// Follows a session, and returns once it does. One without a prompt yet
    /// has nothing to join: it is joined as it goes to work, and brings what
    /// happened until then, also a whole turn. `opens`: its last turn is from
    /// before.
    async fn join(self: &Rc<Self>, session: &str, opens: bool) {
        let mut joined = self.joining(session, opens);
        let _ = joined.wait_for(|done| *done).await;
    }

    fn joining(self: &Rc<Self>, session: &str, opens: bool) -> watch::Receiver<bool> {
        let (done, joined) = {
            let mut state = self.state.borrow_mut();
            if let Some(joined) = state.joined.get(session) {
                return joined.clone();
            }
            let (done, joined) = watch::channel(false);
            state.joined.insert(session.into(), joined.clone());
            (done, joined)
        };
        let bridge = self.clone();
        let session = session.to_owned();
        let params = json!({"threadId": session});
        let then = move |reply: Result<Value, String>| {
            match reply {
                Ok(result) => bridge.resumed(&session, &result["thread"], opens),
                Err(_) => {
                    bridge.state.borrow_mut().joined.remove(&session);
                }
            }
            let _ = done.send(true);
        };
        client::call_then(&self.client, "thread/resume", params, Box::new(then));
        joined
    }

    /// What happened in a session before Cate joined it.
    fn resumed(self: &Rc<Self>, session: &str, thread: &Value, opens: bool) {
        self.state.borrow_mut().learn(thread);
        let Some(turn) = thread["turns"].as_array().and_then(|turns| turns.last()) else {
            return;
        };
        let over = turn["status"] != "inProgress";
        {
            let mut state = self.state.borrow_mut();
            let id = turn["id"].to_string();
            let runs = state.turn_id(session).as_deref() == turn["id"].as_str();
            if over && (opens || (state.turns.contains(&id) && !runs)) {
                state.turns.insert(id);
                return;
            }
        }
        let says = |method: &str, own: Value| {
            let mut params = Map::from_iter([("threadId".to_owned(), json!(session))]);
            params.extend(own.as_object().cloned().unwrap_or_default());
            self.heard(&json!({"method": method, "params": params}));
        };
        says("turn/started", json!({"turn": turn}));
        for value in turn["items"].as_array().into_iter().flatten() {
            let runs = value["status"] == "inProgress";
            if runs || (truthy(&value["status"]) && !opens) {
                self.item(session, value, &turn["id"], false, &Value::Null);
            }
            if !runs && !opens {
                says(
                    "item/completed",
                    json!({"turnId": turn["id"], "item": value}),
                );
            }
        }
        if over {
            says("turn/completed", json!({"turn": turn}));
        }
    }

    fn heard(self: &Rc<Self>, message: &Value) {
        let method = message["method"].as_str().unwrap_or_default();
        let params = &message["params"];
        if let Some(id) = message.get("id")
            && !method.is_empty()
        {
            return self.asked(id, method, params);
        }
        let session = params["threadId"].as_str().unwrap_or_default();
        let turn = &params["turn"];
        let turn_id = &params["turnId"];
        let item = &params["item"];
        let item_id = item["id"].as_str().unwrap_or_default();
        match method {
            "thread/started" => {
                self.state.borrow_mut().learn(&params["thread"]);
                self.show(&params["thread"]);
            }
            "thread/status/changed" => {
                if params["status"]["type"] == "active" {
                    self.joining(session, false);
                } else if params["status"]["type"] == "notLoaded" {
                    self.state.borrow_mut().joined.remove(session);
                }
            }
            "thread/closed" => {
                self.state.borrow_mut().joined.remove(session);
            }
            "turn/started" => {
                self.state.borrow_mut().set_turn_id(session, turn.get("id"));
                self.turn_starts(session, turn);
            }
            "turn/completed" => {
                self.state.borrow_mut().set_turn_id(session, None);
                self.turn_ends(session, turn);
            }
            "item/started" => {
                if item["type"] == "fileChange" {
                    let changes = item["changes"].clone();
                    self.state
                        .borrow_mut()
                        .patches
                        .insert(item_id.into(), changes);
                }
                self.item(session, item, turn_id, false, &params["startedAtMs"]);
            }
            "item/completed" => {
                if item["type"] == "plan" {
                    let plan = item["text"].as_str().unwrap_or_default();
                    let plans = &mut self.state.borrow_mut().plans;
                    plans.insert(session.into(), plan.into());
                }
                let questions = item["questions"].as_array();
                if let (true, Some(questions)) = (item["type"] == "agentMessage", questions)
                    && !questions.is_empty()
                {
                    let named = questions.iter().enumerate().map(|(index, one)| {
                        let mut one = one.clone();
                        let id = json!(["request_user_input_async", item_id, index]);
                        one["id"] = id.to_string().into();
                        one
                    });
                    return self.asks_beside(session, named.collect(), turn_id);
                }
                if item["type"] == "userMessage" {
                    return self.said_beside(session, item, turn_id);
                }
                self.state.borrow_mut().patches.remove(item_id);
                self.item(session, item, turn_id, true, &Value::Null);
            }
            "serverRequest/resolved" => {
                let request = &params["requestId"];
                let request = request
                    .as_str()
                    .map_or_else(|| request.to_string(), str::to_owned);
                self.settled(&format!("{session}:{request}"));
            }
            _ => {}
        }
    }

    /// The server died, and its turns with it.
    pub fn server_died(self: &Rc<Self>) {
        client::close(&self.client);
        let asks: Vec<String> = {
            let state = self.state.borrow();
            state.asks.iter().map(|ask| ask.ask_id.clone()).collect()
        };
        for ask_id in asks {
            self.settled(&ask_id);
        }
        let running = {
            let mut state = self.state.borrow_mut();
            state.joined.clear();
            let shown = state.shown.clone();
            shown.and_then(|session| Some((state.turn_id(&session)?, session)))
        };
        if let Some((turn, session)) = running {
            let failed = json!({
                "id": turn,
                "status": "failed",
                "error": {"message": "Codex stopped unexpectedly."},
            });
            self.turn_ends(&session, &failed);
        }
        for thread in self.state.borrow_mut().threads.values_mut() {
            thread.remove("turnId");
        }
    }

    pub async fn join_shown(self: &Rc<Self>) {
        let shown = self.state.borrow().shown.clone();
        if let Some(session) = shown {
            self.join(&session, true).await;
        }
    }
}
