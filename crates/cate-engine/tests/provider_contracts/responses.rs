use serde_json::{Value, json};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

pub(super) const MODEL: &str = "fixture-model";
const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 128 * 1024;
const DEADLINE: Duration = Duration::from_secs(5);

pub(super) const FIRST_TURN: Turn = Turn {
    prompt: "Reply with the Cate fixture marker.",
    reply: "Cate fixture ready.",
    response_id: "resp_cate_fixture",
    item_id: "msg_cate_fixture",
    previous: None,
};

pub(super) const RESUMED_TURN: Turn = Turn {
    prompt: "Resume the Cate fixture exchange.",
    reply: "Cate fixture resumed.",
    response_id: "resp_cate_fixture_resumed",
    item_id: "msg_cate_fixture_resumed",
    previous: Some(&FIRST_TURN),
};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) const AFTER_INTERRUPT: Turn = Turn {
    prompt: "Complete the queued Codex turn after interruption.",
    reply: "Cate fixture recovered.",
    response_id: "resp_cate_fixture_recovered",
    item_id: "msg_cate_fixture_recovered",
    previous: None,
};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) const PATCH_TURN: Turn = Turn {
    prompt: "Update fixture-edit.txt with apply_patch.",
    reply: "Cate fixture patched.",
    response_id: "resp_cate_fixture_patched",
    item_id: "msg_cate_fixture_patched",
    previous: None,
};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const THREAD_TITLE: Turn = Turn {
    prompt: "",
    reply: r#"{"title":"Cate fixture"}"#,
    response_id: "resp_cate_fixture_title",
    item_id: "msg_cate_fixture_title",
    previous: None,
};

pub(super) struct Turn {
    pub(super) prompt: &'static str,
    pub(super) reply: &'static str,
    response_id: &'static str,
    item_id: &'static str,
    previous: Option<&'static Turn>,
}

impl Turn {
    fn matches_input(&self, input: &Value) -> bool {
        if input == self.prompt {
            return self.previous.is_none();
        }
        let Some(messages) = input.as_array() else {
            return false;
        };
        let mut messages = messages.iter();
        if let Some(previous) = self.previous
            && (!messages
                .any(|message| has_message(message, "user", "input_text", previous.prompt))
                || !messages.any(|message| {
                    has_message(message, "assistant", "output_text", previous.reply)
                }))
        {
            return false;
        }
        messages.any(|message| has_message(message, "user", "input_text", self.prompt))
    }
}

fn has_message(message: &Value, role: &str, kind: &str, text: &str) -> bool {
    message["role"] == role
        && (message["content"] == text
            || message["content"].as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["type"] == kind && part["text"] == text)
            }))
}

/// A controlled streaming endpoint with no account or upstream.
pub(super) struct ResponsesFixture {
    listener: TcpListener,
    address: SocketAddr,
}

impl ResponsesFixture {
    pub(super) async fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        Ok(Self { listener, address })
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.address
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(super) async fn hold_once(&self, turn: &Turn) -> io::Result<TcpStream> {
        self.hold_request(turn).await.map(|(stream, _)| stream)
    }

    /// The next request of the conversation. The interactive client also asks
    /// for a title of its own, which is answered.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    async fn next_request(&self) -> io::Result<(TcpStream, Value)> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            let request = read_request(&mut stream, self.address).await?;
            let format = &request["text"]["format"];
            if format["type"] != "json_schema" || format["schema"]["required"] != json!(["title"]) {
                return Ok((stream, request));
            }
            // One of a client that ended meanwhile has nobody to read it.
            let _ = write_events(&mut stream, &THREAD_TITLE).await;
            let _ = stream.shutdown().await;
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(super) async fn hold_request(&self, turn: &Turn) -> io::Result<(TcpStream, Value)> {
        timeout(DEADLINE, async {
            let (stream, request) = self.next_request().await?;
            if !turn.matches_input(&request["input"]) {
                return Err(invalid_request(&request));
            }
            Ok((stream, request))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "fixture Responses deadline"))?
    }

    pub(super) async fn serve_once(&self, turn: &Turn) -> io::Result<bool> {
        timeout(DEADLINE, async {
            let (mut stream, _) = self.listener.accept().await?;
            let request = read_request(&mut stream, self.address).await.and_then(|value| {
                turn.matches_input(&value["input"]).then_some(()).ok_or_else(invalid)
            });
            let served = match request {
                Ok(()) => {
                    write_events(&mut stream, turn).await?;
                    true
                }
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    let body = b"{\"error\":{\"message\":\"Expected an unauthenticated fixture Responses request\",\"type\":\"invalid_request_error\",\"code\":null,\"param\":null}}";
                    let header = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(header.as_bytes()).await?;
                    stream.write_all(body).await?;
                    false
                }
                Err(error) => return Err(error),
            };
            stream.shutdown().await?;
            Ok(served)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "fixture Responses deadline"))?
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
impl ResponsesFixture {
    /// Answer `turn` with one native freeform `apply_patch` call, then answer
    /// the follow-up that carries that call's output with `turn.reply`.
    /// Returns the tool output Codex sent back.
    pub(super) async fn serve_patch(
        &self,
        turn: &Turn,
        call: &str,
        patch: &str,
    ) -> io::Result<String> {
        let (mut stream, request) = timeout(DEADLINE, self.next_request())
            .await
            .map_err(|_| invalid())??;
        let declared = request["tools"].as_array().is_some_and(|tools| {
            tools
                .iter()
                .any(|tool| tool["type"] == "custom" && tool["name"] == "apply_patch")
        });
        if !declared || !turn.matches_input(&request["input"]) {
            return Err(invalid_request(&request));
        }
        let item = json!({
            "type": "custom_tool_call", "id": "ctc_cate_fixture", "call_id": call,
            "name": "apply_patch", "input": patch, "status": "completed",
        });
        write_item(&mut stream, "resp_cate_fixture_patch", item).await?;
        stream.shutdown().await?;

        let (mut stream, request) = timeout(DEADLINE, self.next_request())
            .await
            .map_err(|_| invalid())??;
        let output = request["input"]
            .as_array()
            .and_then(|input| {
                input.iter().find(|item| {
                    item["type"] == "custom_tool_call_output" && item["call_id"] == call
                })
            })
            .and_then(|item| item["output"].as_str().map(str::to_owned))
            .filter(|_| turn.matches_input(&request["input"]))
            .ok_or_else(invalid)?;
        write_events(&mut stream, turn).await?;
        stream.shutdown().await?;
        Ok(output)
    }
}

/// A completed response whose only output is `item`.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn write_item(stream: &mut TcpStream, response_id: &str, item: Value) -> io::Result<()> {
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n").await?;
    let started = json!({
        "id": response_id, "object": "response", "created_at": 1, "model": MODEL,
        "status": "in_progress", "output": [], "usage": null,
    });
    let mut completed = started.clone();
    completed["status"] = json!("completed");
    completed["output"] = json!([item.clone()]);
    completed["usage"] = json!({
        "input_tokens": 7, "input_tokens_details": {"cached_tokens": 0},
        "output_tokens": 4, "output_tokens_details": {"reasoning_tokens": 0},
        "total_tokens": 11,
    });
    let events = [
        ("response.created", json!({"response": started})),
        (
            "response.output_item.added",
            json!({"output_index": 0, "item": item.clone()}),
        ),
        (
            "response.output_item.done",
            json!({"output_index": 0, "item": item}),
        ),
        ("response.completed", json!({"response": completed})),
    ];
    for (sequence, (kind, mut data)) in events.into_iter().enumerate() {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(sequence);
        stream
            .write_all(format!("event: {kind}\ndata: {data}\n\n").as_bytes())
            .await?;
    }
    Ok(())
}

/// [`invalid`], with the request to look at.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn invalid_request(request: &Value) -> io::Error {
    let request = json!({"input": request["input"], "text": request["text"]});
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unexpected request: {request}"),
    )
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unexpected fixture Responses request",
    )
}

async fn read_request(stream: &mut TcpStream, address: SocketAddr) -> io::Result<Value> {
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        if headers.len() == MAX_HEADERS {
            return Err(invalid());
        }
        headers.push(stream.read_u8().await?);
    }
    let headers = std::str::from_utf8(&headers[..headers.len() - 4]).map_err(|_| invalid())?;
    let mut lines = headers.split("\r\n");
    if lines.next() != Some("POST /v1/responses HTTP/1.1") {
        return Err(invalid());
    }
    let mut host = None;
    let mut content_type = None;
    let mut length = None;
    let mut credential = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        let value = value.trim_ascii();
        match name.to_ascii_lowercase().as_str() {
            "authorization" | "proxy-authorization" | "cookie" => credential = true,
            "transfer-encoding" | "content-encoding" | "expect" => return Err(invalid()),
            "host" if host.is_none() => host = Some(value),
            "content-type" if content_type.is_none() => {
                content_type = value.split(';').next().map(str::trim_ascii);
            }
            "content-length"
                if length.is_none() && value.bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                length = Some(value.parse::<usize>().map_err(|_| invalid())?);
            }
            "host" | "content-type" | "content-length" => return Err(invalid()),
            _ => {}
        }
    }
    let length = length
        .filter(|value| (1..=MAX_BODY).contains(value))
        .ok_or_else(invalid)?;
    if host != Some(address.to_string().as_str())
        || !content_type.is_some_and(|kind| kind.eq_ignore_ascii_case("application/json"))
    {
        return Err(invalid());
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    let body: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    if credential
        || body["model"] != MODEL
        || body["stream"] != true
        || !body["previous_response_id"].is_null()
    {
        return Err(invalid());
    }
    Ok(body)
}

pub(super) async fn write_events(stream: &mut TcpStream, turn: &Turn) -> io::Result<()> {
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n").await?;
    let Turn {
        response_id,
        item_id,
        reply,
        ..
    } = *turn;
    let (first_delta, last_delta) = reply.split_at("Cate fixture ".len());
    let part = |text: &str| {
        json!({
            "type": "output_text", "text": text, "annotations": [], "logprobs": [],
        })
    };
    let item = |status: &str, content: Vec<Value>| {
        json!({
            "id": item_id, "type": "message", "role": "assistant", "status": status, "content": content,
        })
    };
    let finished_item = item("completed", vec![part(reply)]);
    let mut response = json!({
        "id": response_id, "object": "response", "created_at": 1,
        "model": MODEL, "status": "in_progress", "error": null,
        "incomplete_details": null, "instructions": null, "max_output_tokens": null,
        "output": [], "parallel_tool_calls": false, "previous_response_id": null,
        "reasoning": {"effort": null, "summary": null}, "store": false,
        "temperature": 1.0, "text": {"format": {"type": "text"}}, "tool_choice": "none",
        "tools": [], "top_p": 1.0, "truncation": "disabled", "usage": null, "metadata": {},
    });
    let started = response.clone();
    response["status"] = json!("completed");
    response["output"] = json!([finished_item.clone()]);
    response["usage"] = json!({
        "input_tokens": 7, "input_tokens_details": {"cached_tokens": 0},
        "output_tokens": 4, "output_tokens_details": {"reasoning_tokens": 0},
        "total_tokens": 11,
    });
    // Event shapes follow the Responses streaming reference.
    // https://developers.openai.com/api/reference/resources/responses/streaming-events
    let events = [
        ("response.created", json!({"response": started.clone()})),
        ("response.in_progress", json!({"response": started})),
        (
            "response.output_item.added",
            json!({"output_index": 0, "item": item("in_progress", vec![])}),
        ),
        (
            "response.content_part.added",
            json!({"item_id": item_id, "output_index": 0, "content_index": 0, "part": part("")}),
        ),
        (
            "response.output_text.delta",
            json!({"item_id": item_id, "output_index": 0, "content_index": 0, "delta": first_delta, "logprobs": []}),
        ),
        (
            "response.output_text.delta",
            json!({"item_id": item_id, "output_index": 0, "content_index": 0, "delta": last_delta, "logprobs": []}),
        ),
        (
            "response.output_text.done",
            json!({"item_id": item_id, "output_index": 0, "content_index": 0, "text": reply, "logprobs": []}),
        ),
        (
            "response.content_part.done",
            json!({"item_id": item_id, "output_index": 0, "content_index": 0, "part": part(reply)}),
        ),
        (
            "response.output_item.done",
            json!({"output_index": 0, "item": finished_item}),
        ),
        ("response.completed", json!({"response": response})),
    ];
    for (sequence, (kind, mut data)) in events.into_iter().enumerate() {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(sequence);
        stream
            .write_all(format!("event: {kind}\ndata: {data}\n\n").as_bytes())
            .await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "responses/tests.rs"]
mod tests;
