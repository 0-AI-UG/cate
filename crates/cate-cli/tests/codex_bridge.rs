//! Cate's launcher and bridge for Codex, against a stand-in Codex and a
//! stand-in for the runtime's endpoint. The stand-in's server is this test: the
//! `codex` script only says where it listens and stays.
#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const SOON: Duration = Duration::from_secs(20);

/// Waits for a state another thread or process brings.
fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + SOON;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < end, "never: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// The opening of an HTTP message, and the body its length names.
fn http(stream: &mut TcpStream) -> io::Result<(String, Vec<u8>)> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let length = header(&head, "content-length").map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body)?;
    Ok((head, body))
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// One text message, from either side of a WebSocket.
fn write_message(stream: &mut TcpStream, message: &Value, masked: bool) -> io::Result<()> {
    let body = message.to_string().into_bytes();
    let bit = if masked { 128 } else { 0 };
    let mut frame = vec![0x81];
    if body.len() < 126 {
        frame.push(bit | body.len() as u8);
    } else {
        frame.push(bit | 126);
        frame.extend(u16::try_from(body.len()).unwrap().to_be_bytes());
    }
    let key = [7, 1, 9, 3];
    if masked {
        frame.extend(key);
        frame.extend(body.iter().enumerate().map(|(at, b)| b ^ key[at & 3]));
    } else {
        frame.extend(body);
    }
    stream.write_all(&frame)
}

fn read_message(stream: &mut TcpStream) -> io::Result<Value> {
    loop {
        let mut head = [0; 2];
        stream.read_exact(&mut head)?;
        let mut size = u64::from(head[1] & 127);
        if size >= 126 {
            let mut long = [0; 8];
            let bytes = if size == 126 { 2 } else { 8 };
            stream.read_exact(&mut long[8 - bytes..])?;
            size = u64::from_be_bytes(long);
        }
        let mut key = [0; 4];
        if head[1] & 128 != 0 {
            stream.read_exact(&mut key)?;
        }
        let mut body = vec![0; size as usize];
        stream.read_exact(&mut body)?;
        for (at, byte) in body.iter_mut().enumerate() {
            *byte ^= key[at & 3];
        }
        if head[0] & 15 == 1 {
            return Ok(serde_json::from_slice(&body)?);
        }
    }
}

/// What the stand-in server knows of its one session.
#[derive(Default)]
struct Codex {
    /// The connections, by a number; the terminal's own is `terminal`.
    clients: HashMap<usize, TcpStream>,
    terminal: usize,
    thread: Value,
    saved: bool,
    turn: Option<String>,
    /// The last turn, once over.
    done: Value,
    /// What the next turn does, which is over before Cate joins.
    quick: Value,
    turns: u32,
    context: Value,
    asked: u32,
    /// Whether anything that came through offered compression.
    compressed: bool,
}

impl Codex {
    fn send(&mut self, client: usize, message: &Value) {
        if let Some(stream) = self.clients.get_mut(&client) {
            let _ = write_message(stream, message, false);
        }
    }

    /// Tells all but the terminal.
    fn tell(&mut self, message: &Value) {
        let terminal = self.terminal;
        for (_, stream) in self.clients.iter_mut().filter(|(id, _)| **id != terminal) {
            let _ = write_message(stream, message, false);
        }
    }

    fn heard(&mut self, client: usize, message: &Value) {
        let id = message["id"].clone();
        let params = &message["params"];
        let reply = |result: Value| json!({"id": id, "result": result});
        let Some(method) = message["method"].as_str() else {
            let terminal = self.terminal;
            return self.send(
                terminal,
                &json!({"method": "fake/answered", "params": message["result"]}),
            );
        };
        match method {
            "thread/start" => {
                self.terminal = client;
                self.thread = params["fake"].clone();
                self.send(client, &reply(json!({"thread": self.thread})));
                let started =
                    json!({"method": "thread/started", "params": {"thread": self.thread}});
                self.tell(&started);
            }
            "thread/resume" => {
                if params.get("fake").is_some() {
                    self.terminal = client;
                    self.thread = params["fake"].clone();
                    self.saved = true;
                }
                if self.saved {
                    let mut thread = self.thread.clone();
                    let runs = |turn| json!({"id": turn, "status": "inProgress", "items": []});
                    let done = Some(&self.done).filter(|done| !done.is_null());
                    thread["turns"] = done
                        .cloned()
                        .into_iter()
                        .chain(self.turn.as_ref().map(runs))
                        .collect();
                    self.send(client, &reply(json!({"thread": thread})));
                } else {
                    let error = json!({"id": id, "error": {"message": "no rollout found"}});
                    self.send(client, &error);
                }
            }
            "thread/inject_items" => {
                self.context = params["items"][0]["content"][0]["text"].clone();
                self.send(client, &reply(json!({})));
            }
            "turn/start" if client != self.terminal => {
                let take = json!({"method": "fake/take", "params": {
                    "text": params["input"][0]["text"],
                    "collaborationMode": params["collaborationMode"],
                }});
                self.send(self.terminal, &take);
                self.send(client, &reply(json!({})));
            }
            "turn/start" => {
                self.turns += 1;
                let turn = format!("turn{}", self.turns);
                self.turn = Some(turn.clone());
                self.saved = true;
                let context = std::mem::take(&mut self.context);
                self.send(client, &reply(json!({"turn": turn, "context": context})));
                let session = self.thread["id"].clone();
                let quick = std::mem::take(&mut self.quick);
                if !quick.is_null() {
                    self.done = json!({"id": turn, "status": "completed", "items": [quick]});
                    self.turn = None;
                }
                self.tell(&json!({"method": "thread/status/changed",
                    "params": {"threadId": session, "status": {"type": "active"}}}));
                if self.turn.is_none() {
                    return;
                }
                self.tell(
                    &json!({"method": "turn/started", "params": {"threadId": session,
                    "turn": {"id": turn, "status": "inProgress", "items": []}}}),
                );
            }
            "turn/steer" => {
                let steered = json!({"method": "fake/steer", "params": {
                    "text": params["input"][0]["text"], "turn": params["expectedTurnId"]}});
                self.send(self.terminal, &steered);
                self.send(client, &reply(json!({})));
            }
            "turn/interrupt" => {
                self.send(
                    self.terminal,
                    &json!({"method": "fake/stop", "params": params}),
                );
                self.send(client, &reply(json!({})));
            }
            "fake/quick" => self.quick = params.clone(),
            "fake/before" => self.done = params.clone(),
            // The terminal's Codex does something: the others hear of it.
            "fake/tell" => {
                let mut said = json!({"threadId": self.thread["id"], "turnId": self.turn});
                if params["method"] == "serverRequest/resolved" {
                    said["requestId"] = self.asked.into();
                }
                for (key, value) in params["params"].as_object().unwrap() {
                    said[key] = value.clone();
                }
                let mut message = json!({"method": params["method"], "params": said});
                if params["asks"] == true {
                    self.asked += 1;
                    message["id"] = self.asked.into();
                }
                self.tell(&message);
                if params["method"] == "turn/completed" {
                    self.turn = None;
                }
            }
            _ if !id.is_null() => self.send(client, &reply(json!({}))),
            _ => {}
        }
    }

    /// As when its process dies.
    fn die(&mut self) {
        for stream in self.clients.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        self.clients.clear();
        self.turn = None;
        self.asked = 0;
    }
}

fn serve_codex(listener: TcpListener, codex: Arc<Mutex<Codex>>, dir: PathBuf) {
    thread::spawn(move || {
        for (client, stream) in listener.incoming().enumerate() {
            let (mut stream, codex, dir) = (stream.unwrap(), codex.clone(), dir.clone());
            thread::spawn(move || {
                let (head, _) = http(&mut stream)?;
                let token = header(&head, "authorization")
                    .and_then(|value| value.strip_prefix("Bearer "))
                    .unwrap_or_default();
                let digest = cate_foundation::sha256_hex(token.as_bytes());
                assert!(starts(&dir).iter().any(|start| start.contains(&digest)));
                codex.lock().unwrap().compressed |=
                    header(&head, "sec-websocket-extensions").is_some();
                stream.write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                      Connection: Upgrade\r\n\r\n",
                )?;
                codex
                    .lock()
                    .unwrap()
                    .clients
                    .insert(client + 1, stream.try_clone()?);
                loop {
                    let message = read_message(&mut stream)?;
                    codex.lock().unwrap().heard(client + 1, &message);
                }
                #[allow(unreachable_code)]
                io::Result::Ok(())
            });
        }
    });
}

/// What the stand-in runtime heard, and what it wants.
#[derive(Default)]
struct Cate {
    heard: Vec<Value>,
    commands: VecDeque<Value>,
    /// Answers by the id of what was asked.
    answers: HashMap<String, Value>,
    context: String,
}

type Endpoint = Arc<(Mutex<Cate>, Condvar)>;

fn serve_cate(listener: TcpListener, cate: Endpoint) {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, cate) = (stream.unwrap(), cate.clone());
            thread::spawn(move || {
                let (head, body) = http(&mut stream)?;
                assert_eq!(header(&head, "authorization"), Some("Bearer hook-token"));
                let body: Value = serde_json::from_slice(&body)?;
                assert_eq!(body["agentId"], "codex");
                assert_eq!(body["terminalId"], "t1");
                let (cate, changed) = &*cate;
                let mut cate = cate.lock().unwrap();
                let (status, answer) = match head.split(' ').nth(1).unwrap() {
                    "/hook" => {
                        assert!(body["pid"].as_u64().unwrap() > 1);
                        cate.heard.push(body["payload"].clone());
                        changed.notify_all();
                        (204, String::new())
                    }
                    "/prompt-context" => (200, std::mem::take(&mut cate.context)),
                    "/commands" => {
                        let mut next = None;
                        if body["hello"] != true {
                            next = match body["askId"].as_str() {
                                Some(ask) => cate.answers.remove(ask),
                                None => cate.commands.pop_front(),
                            };
                            if next.is_none() {
                                drop(cate);
                                thread::sleep(Duration::from_millis(20));
                            }
                        }
                        next.map_or((204, String::new()), |next| (200, next.to_string()))
                    }
                    path => panic!("no {path}"),
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{answer}",
                    answer.len()
                )
            });
        }
    });
}

fn starts(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("starts"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn script(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Stand {
    directory: cate_test_support::TestRun,
    codex: Arc<Mutex<Codex>>,
    cate: Endpoint,
    endpoint: String,
    /// How many posts were already looked at.
    seen: usize,
}

impl Stand {
    fn new() -> Self {
        let directory = cate_test_support::TestRun::new().unwrap();
        // As a terminal's Codex names its folder.
        let dir = directory.root().canonicalize().unwrap();
        fs::create_dir(dir.join("real")).unwrap();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let codex: Arc<Mutex<Codex>> = Arc::default();
        serve_codex(server, codex.clone(), dir.clone());
        let at = dir.display();
        script(
            &dir.join("real/codex"),
            &format!(
                "#!/bin/sh\necho \"$*\" >>'{at}/starts'\n\
                 if [ \"$1\" = app-server ]; then\n\
                 [ -e '{at}/no-server' ] && exit 1\n\
                 echo $$ >'{at}/server.pid'\n\
                 echo '  listening on: ws://127.0.0.1:{port}' >&2\n\
                 exec sleep 600\nfi\n\
                 for word in \"$@\"; do echo \"word<$word>\"; done\necho END\n"
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let cate = Endpoint::default();
        serve_cate(listener, cate.clone());
        Self {
            directory,
            codex,
            cate,
            endpoint,
            seen: 0,
        }
    }

    fn path(&self) -> &Path {
        self.directory.root()
    }

    fn environment(&self) -> [(&'static str, String); 4] {
        [
            ("CATE_HOOK_ENDPOINT", self.endpoint.clone()),
            ("CATE_HOOK_TOKEN", "hook-token".into()),
            ("CATE_TERMINAL_ID", "t1".into()),
            ("CATE_HOOK_CLI", env!("CARGO_BIN_EXE_cate").into()),
        ]
    }

    /// The next event Cate hears.
    fn hears(&mut self, name: &str) -> Value {
        let (cate, changed) = &*self.cate;
        let cate = cate.lock().unwrap();
        let (cate, late) = changed
            .wait_timeout_while(cate, SOON, |cate| cate.heard.len() <= self.seen)
            .unwrap();
        assert!(!late.timed_out(), "never heard {name}");
        let payload = cate.heard[self.seen].clone();
        self.seen += 1;
        assert_eq!(payload["hook_event_name"], name, "{payload}");
        payload
    }

    fn wants(&self, command: Value) {
        self.cate.0.lock().unwrap().commands.push_back(command);
    }

    fn answers(&self, ask: &str, answer: Value) {
        let command = json!({"kind": "answer", "answer": answer});
        self.cate
            .0
            .lock()
            .unwrap()
            .answers
            .insert(ask.into(), command);
    }

    fn context(&self, text: &str) {
        self.cate.0.lock().unwrap().context = text.into();
    }

    fn server_pid(&self) -> rustix::process::Pid {
        let pid = fs::read_to_string(self.path().join("server.pid")).unwrap();
        rustix::process::Pid::from_raw(pid.trim().parse().unwrap()).unwrap()
    }
}

/// The bridge of a terminal whose Codex is a `sleep` of this test's.
struct Bridge {
    bridge: Child,
    codex: Child,
    address: String,
    token: String,
}

impl Bridge {
    fn start(stand: &Stand) -> Self {
        let dir = stand.path();
        let run = dir.join("run");
        fs::create_dir(&run).unwrap();
        let codex = Command::new("sleep").arg("120").spawn().unwrap();
        let bridge = Command::new(env!("CARGO_BIN_EXE_cate"))
            .arg("codex-bridge")
            .arg(dir.join("real/codex"))
            .arg(&run)
            .arg(codex.id().to_string())
            .args(["-c", "a=1"])
            .envs(stand.environment())
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let ready = until("ready", || fs::read_to_string(run.join("ready")).ok());
        let mode = fs::metadata(run.join("ready"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let mut lines = ready.lines();
        Self {
            bridge,
            codex,
            address: lines.next().unwrap().strip_prefix("ws://").unwrap().into(),
            token: lines.next().unwrap().into(),
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.codex.kill();
        let _ = self.codex.wait();
        // It ends with its Codex; one that does not is killed.
        let end = Instant::now() + Duration::from_secs(5);
        while matches!(self.bridge.try_wait(), Ok(None)) && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.bridge.kill();
        let _ = self.bridge.wait();
    }
}

/// The terminal's Codex, connected through the bridge.
struct Terminal {
    stream: TcpStream,
    got: mpsc::Receiver<Value>,
    last: u64,
}

impl Terminal {
    fn open(bridge: &Bridge, method: &str, cwd: &Path) -> Self {
        Self::connect(bridge).opens(method, cwd)
    }

    fn connect(bridge: &Bridge) -> Self {
        let mut stream = TcpStream::connect(&bridge.address).unwrap();
        write!(
            stream,
            "GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Extensions: permessage-deflate\r\n\
             Authorization: Bearer {}\r\n\r\n",
            bridge.token
        )
        .unwrap();
        assert!(http(&mut stream).unwrap().0.starts_with("HTTP/1.1 101"));
        let mut read = stream.try_clone().unwrap();
        let (give, got) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(message) = read_message(&mut read) {
                if give.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            stream,
            got,
            last: 0,
        }
    }

    fn opens(mut self, method: &str, cwd: &Path) -> Self {
        let thread = json!({"id": "th", "path": "/rollout", "cwd": cwd,
            "ephemeral": false, "parentThreadId": null});
        self.call(method, json!({"fake": thread}));
        self
    }

    fn send(&mut self, message: Value) {
        write_message(&mut self.stream, &message, true).unwrap();
    }

    fn next(&mut self) -> Value {
        self.got.recv_timeout(SOON).expect("a message")
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.last += 1;
        self.send(json!({"id": self.last, "method": method, "params": params}));
        loop {
            let message = self.next();
            if message["id"] == self.last && message.get("method").is_none() {
                return message["result"].clone();
            }
        }
    }

    fn prompt(&mut self, text: &str, mode: Value) -> Value {
        let params = json!({"threadId": "th", "input": [{"type": "text", "text": text}],
            "collaborationMode": mode});
        self.call("turn/start", params)
    }

    fn does(&mut self, method: &str, params: Value) {
        self.send(json!({"method": "fake/tell", "params": {"method": method, "params": params}}));
    }

    fn asks(&mut self, method: &str, params: Value) {
        self.send(json!({"method": "fake/tell",
            "params": {"method": method, "params": params, "asks": true}}));
    }

    fn ends(&mut self, turn: &Value, status: &str) {
        self.does(
            "turn/completed",
            json!({"turn": {"id": turn, "status": status, "items": []}}),
        );
    }

    fn told(&mut self, method: &str) -> Value {
        let message = self.next();
        assert_eq!(message["method"], method, "{message}");
        message["params"].clone()
    }
}

#[test]
fn a_session_is_followed_from_its_start_to_the_end_of_the_terminals_codex() {
    let mut stand = Stand::new();
    let mut bridge = Bridge::start(&stand);
    let cwd = stand.path().to_path_buf();
    let server = starts(&cwd)[0].clone();
    assert!(
        server.starts_with("app-server --listen ws://127.0.0.1:0 --ws-auth capability-token"),
        "{server}"
    );
    assert!(server.ends_with(" -c a=1") && !server.contains(&bridge.token));
    let mut codex = Terminal::open(&bridge, "thread/start", &cwd);
    let about = json!({"session_id": "th", "transcript_path": "/rollout", "cwd": cwd});
    let with = |name: &str, own: Value| {
        let mut payload = about.clone();
        payload["hook_event_name"] = name.into();
        for (key, value) in own.as_object().unwrap() {
            payload[key] = value.clone();
        }
        payload
    };
    assert_eq!(stand.hears("SessionStart"), with("SessionStart", json!({})));

    stand.context("Use the browser.");
    let said = codex.prompt("go", Value::Null);
    assert_eq!(said["context"], "Use the browser.");
    let turn = said["turn"].clone();
    assert_eq!(
        stand.hears("TurnStart"),
        with("TurnStart", json!({"turn_id": turn}))
    );

    let item = json!({"type": "commandExecution", "id": "c1", "status": "inProgress",
        "command": "/bin/zsh -lc 'rm a'", "cwd": cwd, "aggregatedOutput": null});
    codex.does("item/started", json!({"item": item, "startedAtMs": 5}));
    assert_eq!(
        stand.hears("PreToolUse"),
        with(
            "PreToolUse",
            json!({"turn_id": turn, "tool_use_id": "c1", "tool_name": "Bash",
                "tool_input": {"command": "rm a"}, "started_at_ms": 5})
        )
    );
    stand.answers("th:1", json!({"kind": "allow"}));
    codex.asks(
        "item/commandExecution/requestApproval",
        json!({"itemId": "c1", "command": "rm a", "reason": "why"}),
    );
    assert_eq!(
        stand.hears("Ask"),
        with(
            "Ask",
            json!({"turn_id": turn, "ask_id": "th:1", "tool_use_id": "c1", "answerable": true,
                "tool_name": "Bash", "tool_input": {"command": "rm a", "description": "why"},
                "for_session": true})
        )
    );
    assert_eq!(codex.told("fake/answered"), json!({"decision": "accept"}));
    codex.does("serverRequest/resolved", json!({}));
    assert_eq!(
        stand.hears("AskEnd"),
        with("AskEnd", json!({"ask_id": "th:1"}))
    );
    let mut done = item.clone();
    done["status"] = "failed".into();
    codex.does("item/completed", json!({"item": done}));
    assert_eq!(
        stand.hears("PostToolUse")["tool_response"],
        json!({"output": "", "status": "failed"})
    );

    stand.wants(json!({"kind": "interrupt", "sessionId": "th"}));
    assert_eq!(codex.told("fake/stop")["turnId"], turn);
    codex.ends(&turn, "interrupted");
    assert_eq!(stand.hears("TurnEnd")["interrupted"], true);

    stand.context("And the notes.");
    stand.wants(json!({"kind": "prompt", "text": "from Cate"}));
    assert_eq!(codex.told("fake/take")["text"], "from Cate");
    assert_eq!(
        codex.prompt("from Cate", Value::Null)["context"],
        "And the notes."
    );
    stand.hears("TurnStart");

    // A subagent speaks through the session that started it.
    codex.does(
        "thread/started",
        json!({"thread": {"id": "sub", "parentThreadId": "th", "cwd": "/elsewhere"}}),
    );
    codex.does(
        "turn/started",
        json!({"threadId": "sub", "turn": {"id": "s1", "status": "inProgress", "items": []}}),
    );
    assert_eq!(
        stand.hears("SubagentStart"),
        with("SubagentStart", json!({"agent_id": "sub", "turn_id": "s1"}))
    );

    rustix::process::kill_process(stand.server_pid(), rustix::process::Signal::KILL).unwrap();
    stand.codex.lock().unwrap().die();
    assert_eq!(
        stand.hears("TurnEnd")["error"],
        "Codex stopped unexpectedly."
    );
    until("a second server, joined", || {
        let two = starts(&cwd)
            .iter()
            .filter(|start| start.starts_with("app-server"))
            .count()
            == 2;
        (two && !stand.codex.lock().unwrap().clients.is_empty()).then_some(())
    });
    let mut codex = Terminal::open(&bridge, "thread/resume", &cwd);
    codex.prompt("go on", Value::Null);
    stand.hears("TurnStart");

    let server = stand.server_pid();
    bridge.codex.kill().unwrap();
    bridge.codex.wait().unwrap();
    let status = until("the bridge ends", || bridge.bridge.try_wait().unwrap());
    assert!(status.success());
    assert!(rustix::process::test_kill_process(server).is_err());
    assert!(!stand.codex.lock().unwrap().compressed);
}

#[test]
fn a_turn_that_is_over_before_cate_joins_is_told_whole_and_in_its_order() {
    let mut stand = Stand::new();
    let bridge = Bridge::start(&stand);
    let cwd = stand.path().to_path_buf();
    let mut codex = Terminal::open(&bridge, "thread/start", &cwd);
    stand.hears("SessionStart");
    let item = json!({"type": "commandExecution", "id": "c1", "status": "completed",
        "command": "ls", "cwd": cwd, "aggregatedOutput": "a"});
    codex.send(json!({"method": "fake/quick", "params": item}));
    let turn = codex.prompt("go", Value::Null)["turn"].clone();
    for name in ["TurnStart", "PreToolUse", "PostToolUse", "TurnEnd"] {
        assert_eq!(stand.hears(name)["turn_id"], turn, "{name}");
    }
}

#[test]
fn a_prompt_waits_for_the_resumed_session_whose_last_turn_is_old_news() {
    let mut stand = Stand::new();
    stand.wants(json!({"kind": "prompt", "text": "go on", "sessionId": "th"}));
    let bridge = Bridge::start(&stand);
    let cwd = stand.path().to_path_buf();
    let mut first = Terminal::connect(&bridge);
    first.send(json!({"method": "fake/before", "params":
        {"id": "old", "status": "completed", "items": []}}));
    let mut codex = first.opens("thread/resume", &cwd);
    stand.hears("SessionStart");
    assert_eq!(codex.told("fake/take")["text"], "go on");
    let turn = codex.prompt("go", Value::Null)["turn"].clone();
    assert_eq!(stand.hears("TurnStart")["turn_id"], turn);
}

#[test]
fn a_plan_is_offered_and_questions_asked_beside_a_turn_are_answered() {
    let mut stand = Stand::new();
    let bridge = Bridge::start(&stand);
    let mut codex = Terminal::open(&bridge, "thread/start", stand.path());
    stand.hears("SessionStart");
    let mode = |name: &str| json!({"mode": name, "settings": {"model": "m"}});
    let turn = codex.prompt("go", mode("default"))["turn"].clone();
    stand.hears("TurnStart");
    codex.ends(&turn, "completed");
    stand.hears("TurnEnd");

    let turn = codex.prompt("plan", mode("plan"))["turn"].clone();
    stand.hears("TurnStart");
    stand.answers("plan:turn2", json!({"kind": "allow"}));
    codex.does(
        "item/completed",
        json!({"item": {"type": "plan", "id": "p", "text": "# Paint"}}),
    );
    codex.ends(&turn, "completed");
    let ended = stand.hears("TurnEnd");
    assert_eq!(
        (&ended["plan"], &ended["ask_id"]),
        (&json!("# Paint"), &json!("plan:turn2"))
    );
    let take = codex.told("fake/take");
    assert_eq!(take["text"], "Implement the plan.");
    assert_eq!(take["collaborationMode"], mode("default"));

    let turn = codex.prompt("ask", Value::Null)["turn"].clone();
    stand.hears("TurnStart");
    codex.does(
        "item/completed",
        json!({"item": {"type": "agentMessage", "id": "q", "questions": [
            {"title": "Which?", "options": ["Red"]}, {"title": "Name?", "options": null}]}}),
    );
    let asked = stand.hears("Ask");
    assert_eq!(asked["standing"], true);
    assert_eq!(
        asked["tool_input"],
        json!({"questions": [
            {"question": "Which?", "options": [{"label": "Red"}]}, {"question": "Name?"}]})
    );
    let id = |index: u8| format!("[\"request_user_input_async\",\"q\",{index}]");
    assert_eq!(asked["ask_id"], id(0));
    // One answered in the terminal: the other is asked on, and answered here.
    let terminals = format!(
        "<send_user_message_question_reply>\n{}\n</send_user_message_question_reply>",
        json!([{"answer": "Red", "question": "Which?", "questionItemId": id(0)}])
    );
    stand.answers(&id(1), json!({"kind": "answers", "answers": [["Sky"]]}));
    codex.does(
        "item/completed",
        json!({"item": {"type": "userMessage", "id": "u",
            "content": [{"type": "text", "text": terminals}]}}),
    );
    assert_eq!(stand.hears("AskEnd")["ask_id"], id(0));
    assert_eq!(stand.hears("Ask")["ask_id"], id(1));
    let steered = codex.told("fake/steer");
    assert_eq!(steered["turn"], turn);
    assert_eq!(
        steered["text"],
        format!(
            "<send_user_message_question_reply>\n[{{\"answer\":\"Sky\",\"question\":\"Name?\",\
             \"questionItemId\":{}}}]\n</send_user_message_question_reply>",
            Value::from(id(1))
        )
    );
}

/// What the launcher prints in a terminal, up to the stand-in's last word.
fn launched(stand: &Stand, args: &[&str]) -> String {
    use cate_foundation::{NativePty, NativePtySize};
    let launcher = stand.path().join("launcher");
    if !launcher.exists() {
        fs::create_dir(&launcher).unwrap();
        script(
            &launcher.join("codex"),
            include_str!("../../cate-engine/src/services/agent_hooks/codex.sh"),
        );
    }
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        launcher.display(),
        stand.path().join("real").display()
    );
    let environment = stand
        .environment()
        .into_iter()
        .chain([
            ("PATH", path),
            ("TMPDIR", stand.path().display().to_string()),
        ])
        .map(|(name, value)| (name.into(), value.into()))
        .collect();
    let size = NativePtySize {
        rows: 40,
        cols: 200,
        pixel_width: 0,
        pixel_height: 0,
    };
    let args: Vec<_> = args.iter().map(Into::into).collect();
    let (mut terminal, mut child) = NativePty::spawn(
        &launcher.join("codex"),
        &args,
        &environment,
        stand.path(),
        size,
    )
    .unwrap();
    let mut screen = Vec::new();
    let mut chunk = [0; 4096];
    until("the real codex ran", || {
        match terminal.read(&mut chunk) {
            Ok(count) => screen.extend_from_slice(&chunk[..count]),
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock),
        }
        screen.windows(3).any(|end| end == b"END").then_some(())
    });
    child.wait().unwrap();
    String::from_utf8(screen).unwrap().replace('\r', "")
}

fn words(screen: &str) -> Vec<&str> {
    screen
        .lines()
        .filter_map(|line| line.strip_prefix("word<")?.strip_suffix('>'))
        .collect()
}

#[test]
fn the_launcher_connects_codex_to_its_own_server_and_hands_each_its_arguments() {
    let stand = Stand::new();
    let args = [
        "-c",
        "a=\"b c\"",
        "--add-dir",
        "/more",
        "-m",
        "big",
        "--add-dir=/else",
        "fix  it",
        "--",
        "--add-dir",
    ];
    let screen = launched(&stand, &args);
    let words = words(&screen);
    assert_eq!(words[0], "--remote");
    assert!(words[1].starts_with("ws://127.0.0.1:"), "{screen}");
    assert_eq!(
        words[2..],
        [
            "--remote-auth-token-env",
            "CATE_CODEX_REMOTE_TOKEN",
            "-c",
            "a=\"b c\"",
            "-m",
            "big",
            "fix  it",
            "--",
            "--add-dir"
        ]
    );
    assert!(
        starts(stand.path())[0].ends_with(
            "-c a=\"b c\" -c sandbox_workspace_write.writable_roots=[\"/more\",\"/else\"]"
        )
    );
}

#[test]
fn the_launcher_runs_codex_as_without_cate_when_the_server_does_not_come_up() {
    let stand = Stand::new();
    fs::write(stand.path().join("no-server"), "").unwrap();
    let screen = launched(&stand, &["--add-dir", "/more", "a  b"]);
    assert_eq!(words(&screen), ["--add-dir", "/more", "a  b"]);
    // What brings its own way to run asks for no server.
    let screen = launched(&stand, &["--no-daemon"]);
    assert_eq!(words(&screen), ["--no-daemon"]);
    let servers = starts(stand.path())
        .iter()
        .filter(|start| start.starts_with("app-server"))
        .count();
    assert_eq!(servers, 1);
}
