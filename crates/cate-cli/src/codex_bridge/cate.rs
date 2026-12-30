//! What the bridge says to Cate and hears from it, over the runtime's loopback
//! endpoint.
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use serde_json::{Map, Value, json};
use std::{io, time::Duration};
use tokio::{net::TcpStream, sync::mpsc, time::timeout};

use super::words::put;

/// What a long-poll for a command came to.
pub enum Next {
    Given(Value),
    /// Nothing for now.
    Nothing,
    /// There will be nothing more.
    Over,
}

#[derive(Clone)]
pub struct Cate {
    authority: String,
    token: String,
    terminal: Option<String>,
    pid: i32,
    posts: mpsc::UnboundedSender<Map<String, Value>>,
}

impl Cate {
    /// Posts go out one after another, from a task of the running local set.
    pub fn new(endpoint: &str, token: String, terminal: Option<String>, pid: i32) -> Self {
        let authority = endpoint.strip_prefix("http://").unwrap_or(endpoint);
        let (posts, waiting) = mpsc::unbounded_channel();
        let cate = Self {
            authority: authority.trim_end_matches('/').into(),
            token,
            terminal,
            pid,
            posts,
        };
        tokio::task::spawn_local(deliver(cate.clone(), waiting));
        cate
    }

    pub fn post(&self, payload: Map<String, Value>) {
        let _ = self.posts.send(payload);
    }

    fn body(&self, fields: Value) -> String {
        let mut body = Map::from_iter([("agentId".to_owned(), json!("codex"))]);
        put(
            &mut body,
            "terminalId",
            self.terminal.clone().map(Value::from),
        );
        if let Value::Object(fields) = fields {
            body.extend(fields);
        }
        Value::Object(body).to_string()
    }

    async fn request(&self, path: &str, body: String) -> io::Result<(u16, Vec<u8>)> {
        let stream = TcpStream::connect(&self.authority).await?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(io::Error::other)?;
        tokio::task::spawn_local(connection);
        let request = hyper::Request::post(path)
            .header("host", &self.authority)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.token))
            .body(body)
            .map_err(io::Error::other)?;
        let response = sender
            .send_request(request)
            .await
            .map_err(io::Error::other)?;
        let status = response.status().as_u16();
        let body = response.into_body().collect().await;
        Ok((status, body.map_err(io::Error::other)?.to_bytes().to_vec()))
    }

    /// The next command, of the ask when one is named.
    pub async fn command(&self, ask_id: Option<&str>, hello: bool) -> Next {
        loop {
            let mut fields = Map::from_iter([("pid".to_owned(), json!(self.pid))]);
            put(&mut fields, "askId", ask_id.map(Value::from));
            put(&mut fields, "hello", hello.then_some(Value::Bool(true)));
            let body = self.body(Value::Object(fields));
            // The runtime answers well before this.
            let answer = timeout(Duration::from_secs(300), self.request("/commands", body)).await;
            match answer {
                Ok(Ok((204, _))) => return Next::Nothing,
                Ok(Ok((200, body))) => {
                    if let Ok(command) = serde_json::from_slice(&body) {
                        return Next::Given(command);
                    }
                }
                Ok(Ok(_)) => return Next::Over,
                Ok(Err(error)) if refused(&error) => return Next::Over,
                _ => {}
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// What the connected panels say before a prompt of the session.
    pub async fn prompt_context(&self, session: &str) -> Option<String> {
        let body = self.body(json!({"sessionId": session}));
        let request = self.request("/prompt-context", body);
        let (status, body) = timeout(Duration::from_secs(5), request).await.ok()?.ok()?;
        let text = String::from_utf8_lossy(&body).into_owned();
        ((200..300).contains(&status) && !text.is_empty()).then_some(text)
    }
}

fn refused(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::ConnectionRefused
}

/// Again when Cate was too busy to answer.
async fn deliver(cate: Cate, mut waiting: mpsc::UnboundedReceiver<Map<String, Value>>) {
    while let Some(payload) = waiting.recv().await {
        let body = cate.body(json!({"pid": cate.pid, "payload": payload}));
        for _ in 0..3 {
            let request = cate.request("/hook", body.clone());
            match timeout(Duration::from_secs(3), request).await {
                Ok(Ok(_)) => break,
                Ok(Err(error)) if refused(&error) => break,
                _ => {}
            }
        }
    }
}
