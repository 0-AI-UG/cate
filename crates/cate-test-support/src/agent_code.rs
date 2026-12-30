//! What a fixture process inside a terminal uses in place of Cate's code in an
//! agent CLI: the same posts over plain HTTP, from the terminal's environment.

use serde_json::{Value, json};
use std::{collections::BTreeMap, net::SocketAddr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

/// For a fixture written as a shell script: `cate_hook <provider>` posts the
/// payload on its input, `cate_commands <provider> <file>` appends every
/// command Cate hands the agent to that file, one a line, until Cate is gone.
pub const HOOK_FUNCTION: &str = r#"cate_hook() {
  { printf '{"agentId":"%s","terminalId":"%s","pid":%s,"payload":' "$1" "$CATE_TERMINAL_ID" "$$"; /bin/cat; printf '}'; } |
    /usr/bin/curl -sS --fail --noproxy '*' -o /dev/null -H "authorization: Bearer $CATE_HOOK_TOKEN" --data-binary @- "$CATE_HOOK_ENDPOINT/hook"
}
cate_commands() {
  while :; do
    cate_command=$(printf '{"agentId":"%s","terminalId":"%s","pid":%s}' "$1" "$CATE_TERMINAL_ID" "$$" |
      /usr/bin/curl -sS --fail --noproxy '*' -H "authorization: Bearer $CATE_HOOK_TOKEN" --data-binary @- "$CATE_HOOK_ENDPOINT/commands") || return 0
    if [ -n "$cate_command" ]; then printf '%s\n' "$cate_command" >> "$2"; fi
  done
}
"#;

/// `script` with [`HOOK_FUNCTION`] below its first line.
pub fn hook_script(script: &str) -> String {
    let (first, rest) = script.split_once('\n').expect("a script with a shebang");
    format!("{first}\n{HOOK_FUNCTION}{rest}")
}

/// The reach of one terminal to Cate.
#[derive(Debug, Clone)]
pub struct AgentCode {
    pub endpoint: String,
    pub token: String,
    pub terminal: String,
    /// The process a post says it comes from.
    pub pid: u32,
}

impl AgentCode {
    /// Of this process, which runs in the terminal.
    pub fn from_env() -> Self {
        Self::from_vars(&std::env::vars().collect())
    }

    /// Of a terminal whose environment was written down.
    pub fn from_vars(vars: &BTreeMap<String, String>) -> Self {
        let get = |name: &str| {
            vars.get(name)
                .unwrap_or_else(|| panic!("the terminal has no {name}"))
                .clone()
        };
        Self {
            endpoint: get("CATE_HOOK_ENDPOINT"),
            token: get("CATE_HOOK_TOKEN"),
            terminal: get("CATE_TERMINAL_ID"),
            pid: std::process::id(),
        }
    }

    /// The status and text of the reply.
    pub async fn post(&self, route: &str, body: &Value) -> (u16, String) {
        let address: SocketAddr = self
            .endpoint
            .strip_prefix("http://")
            .and_then(|address| address.parse().ok())
            .expect("a loopback endpoint");
        let body = serde_json::to_vec(body).expect("JSON serializes");
        let head = format!(
            "POST {route} HTTP/1.1\r\nhost: {address}\r\nauthorization: Bearer {}\r\n\
             content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            self.token,
            body.len()
        );
        let mut stream = TcpStream::connect(address).await.expect("Cate listens");
        stream.write_all(head.as_bytes()).await.expect("post head");
        stream.write_all(&body).await.expect("post body");
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).await.expect("a reply");
        let reply = String::from_utf8(reply).expect("a text reply");
        let (head, text) = reply.split_once("\r\n\r\n").expect("an HTTP reply");
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok());
        (status.expect("a status"), text.to_owned())
    }

    fn body(&self, provider: &str) -> Value {
        json!({"agentId": provider, "terminalId": self.terminal, "pid": self.pid})
    }

    /// Returns once Cate has taken it, or left it.
    pub async fn report(&self, provider: &str, payload: &Value) {
        let mut body = self.body(provider);
        body["payload"] = payload.clone();
        let (status, _) = self.post("/hook", &body).await;
        assert_eq!(status, 204, "report of {payload}");
    }

    /// What goes to the agent with the prompt it takes; empty for none.
    pub async fn prompt_context(&self, provider: &str, session: &str) -> String {
        let mut body = self.body(provider);
        body["sessionId"] = session.into();
        let (status, text) = self.post("/prompt-context", &body).await;
        assert_eq!(status, 200, "prompt context");
        text
    }

    /// Whether Cate takes this process for the terminal's own agent.
    pub async fn say_hello(&self, provider: &str) -> bool {
        let mut body = self.body(provider);
        body["hello"] = true.into();
        match self.post("/commands", &body).await.0 {
            204 => true,
            403 => false,
            status => panic!("hello answered {status}"),
        }
    }

    /// Waits once, as the CLI's code does, for what Cate wants next; of what
    /// `ask` asks when given.
    pub async fn command_once(&self, provider: &str, ask: Option<&str>) -> (u16, Option<Value>) {
        let mut body = self.body(provider);
        if let Some(ask) = ask {
            body["askId"] = ask.into();
        }
        let (status, text) = self.post("/commands", &body).await;
        let command = (status == 200).then(|| serde_json::from_str(&text).expect("a command"));
        (status, command)
    }

    /// The next command, however long it takes.
    pub async fn command(&self, provider: &str, ask: Option<&str>) -> Value {
        loop {
            match self.command_once(provider, ask).await {
                (_, Some(command)) => return command,
                (204, None) => {}
                (status, None) => panic!("waiting for a command answered {status}"),
            }
        }
    }
}

/// [`AgentCode::report`] from inside the terminal.
pub async fn report(provider: &str, payload: &Value) {
    AgentCode::from_env().report(provider, payload).await;
}

/// [`AgentCode::prompt_context`] from inside the terminal.
pub async fn prompt_context(provider: &str, session: &str) -> String {
    AgentCode::from_env()
        .prompt_context(provider, session)
        .await
}

/// [`AgentCode::say_hello`] from inside the terminal.
pub async fn say_hello(provider: &str) -> bool {
    AgentCode::from_env().say_hello(provider).await
}
