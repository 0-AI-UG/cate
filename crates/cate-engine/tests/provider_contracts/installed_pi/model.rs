use cate_protocol::agent_rpc::ConversationRole::{self, Assistant, User};
use serde_json::{Value, json};
use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const MODEL: &str = "cate-fixture-model";
const KEY: &str = "cate-loopback-fixture-key";
const PROVIDER: &str = "cate-fixture";
pub(super) const FIRST: Turn = Turn {
    id: "chatcmpl-cate-pi-first",
    prompt: "Reply with the local Pi fixture marker.",
    reply: "Cate Pi fixture ready.",
    previous: &[],
};
pub(super) const RESUMED: Turn = Turn {
    id: "chatcmpl-cate-pi-resumed",
    prompt: "Reply to the resumed Pi fixture conversation.",
    reply: "CATEPIRESUMED",
    previous: &[&FIRST],
};
pub(super) const QUEUED: Turn = Turn {
    id: "chatcmpl-cate-pi-queued",
    prompt: "Reply to the queued Pi fixture prompt.",
    reply: "Cate Pi accepted the queued prompt.",
    previous: &[&FIRST],
};
pub(super) const AFTER_QUEUE: Turn = Turn {
    previous: &[&FIRST, &QUEUED],
    ..RESUMED
};
pub(super) const MANUAL_WHILE_FAILED: Turn = Turn {
    id: "chatcmpl-cate-pi-manual-while-failed",
    prompt: "Reply to a manual Pi prompt while Cate holds the failed queue head.",
    reply: "Cate Pi completed the independent turn.",
    previous: &[&FIRST, &QUEUED, &AFTER_QUEUE],
};
pub(super) const AFTER_WITHDRAWAL: Turn = Turn {
    id: "chatcmpl-cate-pi-after-withdrawal",
    prompt: "Reply after Cate withdraws the failed head prompt.",
    reply: "Cate Pi recovered the prompt queue.",
    previous: &[&FIRST, &QUEUED, &AFTER_QUEUE, &MANUAL_WHILE_FAILED],
};
pub(super) const INTERRUPTED: Turn = Turn {
    id: "chatcmpl-cate-pi-interrupted",
    prompt: "Start the Pi fixture turn that Cate will interrupt.",
    reply: "",
    previous: &[
        &FIRST,
        &QUEUED,
        &AFTER_QUEUE,
        &MANUAL_WHILE_FAILED,
        &AFTER_WITHDRAWAL,
    ],
};
pub(super) const AFTER_RESET: Turn = Turn {
    id: "chatcmpl-cate-pi-after-reset",
    prompt: "Reply in the fresh Pi fixture conversation.",
    reply: "Cate Pi reset its conversation.",
    previous: &[],
};

pub(super) const EDITS: Turn = Turn {
    id: "chatcmpl-cate-pi-edits",
    prompt: "Edit fixture-edit.txt in two places and create fixture-written.txt.",
    reply: "Cate Pi edited the fixture files.",
    previous: &[],
};

pub(super) struct Turn {
    id: &'static str,
    pub(super) prompt: &'static str,
    reply: &'static str,
    previous: &'static [&'static Turn],
}

impl Turn {
    fn input(&self) -> impl Iterator<Item = (ConversationRole, &'static str)> {
        self.previous
            .iter()
            .flat_map(|turn| [(User, turn.prompt), (Assistant, turn.reply)])
            .chain([(User, self.prompt)])
    }

    pub(super) fn transcript(&self) -> impl Iterator<Item = (ConversationRole, &'static str)> {
        self.input().chain([(Assistant, self.reply)])
    }
}

pub(super) fn same_messages<'a>(
    mut actual: impl Iterator<Item = (ConversationRole, &'a str)>,
    mut expected: impl Iterator<Item = (ConversationRole, &'static str)>,
) -> bool {
    expected.all(|(role, text)| {
        actual
            .next()
            .is_some_and(|(seen_role, seen_text)| seen_role == role && seen_text == text)
    }) && actual.next().is_none()
}

pub(super) struct ModelFixture(TcpListener);

impl ModelFixture {
    pub(super) async fn bind() -> Self {
        Self(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap())
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.0.local_addr().unwrap()
    }

    pub(super) async fn expect_no_request(&self) {
        assert!(
            timeout(Duration::from_millis(150), self.0.accept())
                .await
                .is_err(),
            "Pi made an unexpected model request"
        );
    }

    pub(super) fn settings() -> Value {
        json!({
            "defaultProjectTrust": "always", "cacheWarming": "off", "defaultTools": [], "theme": "dark",
            "defaultProvider": PROVIDER, "defaultModel": MODEL, "defaultThinkingLevel": "off"
        })
    }

    pub(super) fn models(&self) -> Value {
        // Configuration follows the pinned Pi v1.6.0 custom endpoint format.
        json!({"providers": {(PROVIDER): {
            "baseUrl": format!("http://{}/v1", self.address()),
            "api": "openai-completions", "apiKey": KEY,
            "models": [{"id": MODEL, "contextWindow": 32768, "maxTokens": 1024}]
        }}})
    }

    /// Wait for Pi's request. The test observes Running before sending the reply.
    pub(super) async fn request(&self, turn: &Turn) -> TcpStream {
        self.request_with_file_context(turn, None, &[]).await
    }

    pub(super) async fn request_with_file_context(
        &self,
        turn: &Turn,
        original: Option<&str>,
        absent: &[&str],
    ) -> TcpStream {
        let (request, mut body) = self.capture_request().await;
        let mut messages = body["messages"].take();
        let wire = (!absent.is_empty() || original.is_some()).then(|| messages.to_string());
        if let Some(wire) = &wire {
            assert!(
                absent.iter().all(|&marker| !wire.contains(marker)),
                "Pi model request included unexpected attachment bytes"
            );
        }
        let messages = messages.as_array_mut().unwrap();
        if let Some(original) = original {
            let user = messages
                .last_mut()
                .expect("Pi's current attached user message");
            assert_eq!(user["role"], "user");
            let [prompt, guidance, file] = user["content"].as_array().unwrap().as_slice() else {
                panic!("expected Pi's prompt, guidance and one raw staged text part");
            };
            assert_eq!(*prompt, json!({"type": "text", "text": turn.prompt}));
            assert_eq!(guidance["type"], "text");
            assert!(
                guidance["text"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty())
            );
            assert_eq!(*file, json!({"type": "text", "text": original}));
            let serialized = serde_json::to_string(original).unwrap();
            assert_eq!(wire.unwrap().matches(serialized.as_str()).count(), 1);
            user["content"] = json!(turn.prompt);
        }
        let observed = messages.iter().filter_map(|message| {
            let role = match message["role"].as_str() {
                Some("user") => User,
                Some("assistant") => Assistant,
                Some("system" | "developer") => return None,
                _ => panic!("unexpected Pi model message role"),
            };
            let content = &message["content"];
            let text = content
                .as_str()
                .or_else(|| {
                    let [part] = content.as_array()?.as_slice() else {
                        return None;
                    };
                    (part["type"] == "text")
                        .then(|| part["text"].as_str())
                        .flatten()
                })
                .expect("expected a single text message from Pi");
            Some((role, text))
        });
        assert!(
            same_messages(observed, turn.input()),
            "Pi model request did not carry the expected context"
        );
        request
    }

    /// Accept Pi's next model request and return its whole JSON body.
    pub(super) async fn capture_request(&self) -> (TcpStream, Value) {
        timeout(Duration::from_secs(10), async {
            let (mut request, peer) = self.0.accept().await.unwrap();
            assert!(peer.ip().is_loopback());
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                assert!(headers.len() < 16 * 1024, "oversized Pi model headers");
                headers.push(request.read_u8().await.unwrap());
            }
            let mut lines = std::str::from_utf8(&headers[..headers.len() - 4])
                .unwrap()
                .split("\r\n");
            assert_eq!(lines.next(), Some("POST /v1/chat/completions HTTP/1.1"));
            let mut host = None;
            let mut length = None;
            let mut auth = None;
            for header in lines {
                let (name, value) = header.split_once(':').unwrap();
                let value = value.trim_ascii();
                match name.to_ascii_lowercase().as_str() {
                    "authorization" => assert!(auth.replace(value).is_none()),
                    "content-length" => {
                        assert!(length.replace(value.parse::<usize>().unwrap()).is_none())
                    }
                    "host" => assert!(host.replace(value).is_none()),
                    "cookie" | "proxy-authorization" | "transfer-encoding" | "content-encoding" => {
                        panic!("unexpected header in Pi model request: {name}")
                    }
                    _ => {}
                }
            }
            assert_eq!(host, Some(self.address().to_string().as_str()));
            assert_eq!(auth, Some(format!("Bearer {KEY}").as_str()));
            let length = length
                .filter(|length| (1..=128 * 1024).contains(length))
                .unwrap();
            let mut body = vec![0; length];
            request.read_exact(&mut body).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["model"], MODEL);
            assert_eq!(body["stream"], true);
            (request, body)
        })
        .await
        .expect("Pi did not make its fixture model request")
    }
}

pub(super) async fn reply(stream: TcpStream, turn: &Turn) {
    let delta = json!({"role": "assistant", "content": turn.reply});
    stream_reply(stream, turn.id, delta, "stop").await;
}

/// Answer with native tool calls, each `(call id, tool name, arguments)`.
pub(super) async fn reply_tool_calls(stream: TcpStream, id: &str, calls: &[(&str, &str, Value)]) {
    let calls: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(index, (call, name, arguments))| {
            json!({
                "index": index, "id": call, "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()}
            })
        })
        .collect();
    let delta = json!({"role": "assistant", "tool_calls": calls});
    stream_reply(stream, id, delta, "tool_calls").await;
}

async fn stream_reply(mut stream: TcpStream, id: &str, delta: Value, finish: &str) {
    let chunk = |delta: Value, finish: Value| {
        json!({
            "id": id, "object": "chat.completion.chunk", "created": 1,
            "model": MODEL, "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
        })
    };
    let text = chunk(delta, Value::Null);
    let stop = chunk(json!({}), json!(finish));
    let usage = json!({
        "id": id, "object": "chat.completion.chunk", "created": 1,
        "model": MODEL, "choices": [],
        "usage": {"prompt_tokens": 11, "completion_tokens": 3, "total_tokens": 14}
    });
    let body = format!("data: {text}\n\ndata: {stop}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
}
