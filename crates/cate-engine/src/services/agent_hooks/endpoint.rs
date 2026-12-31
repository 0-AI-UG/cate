//! Where Cate's code in the CLIs reports: HTTP on a loopback port of the
//! runtime's machine, as that code posts with plain `fetch`. Each terminal has
//! a token of its own, so a process reports for its own terminal alone.

use super::{AgentHooks, links::Next};
use crate::{
    DocumentHandle,
    workspace::{HookSource, TrustHandle},
};
use cate_model::AgentProvider;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{AUTHORIZATION, CONTENT_TYPE},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    io,
    net::Ipv4Addr,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{net::TcpListener, sync::Mutex as Turn, task::JoinSet};

/// A tool result goes along whole, also an image it read.
const MAX_BODY: usize = 64 * 1024 * 1024;
const POST_ID: &str = "x-cate-post";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Post {
    agent_id: AgentProvider,
    terminal_id: String,
    pid: Option<u32>,
    /// When it happened, in milliseconds: the post may come later.
    at: Option<i64>,
    payload: Option<Value>,
    session_id: Option<String>,
    ask_id: Option<String>,
    #[serde(default)]
    hello: Option<bool>,
}

/// How many of the last posts are known again, of all terminals together.
const MAX_TAKEN: usize = 2000;

/// The last posts taken: a CLI repeats one it got no answer to.
#[derive(Default)]
struct Taken(Mutex<VecDeque<(u64, String)>>);

impl Taken {
    /// False when it was taken before.
    fn take(&self, terminal: u64, id: String) -> bool {
        let mut taken = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let post = (terminal, id);
        if taken.contains(&post) {
            return false;
        }
        if taken.len() == MAX_TAKEN {
            taken.pop_front();
        }
        taken.push_back(post);
        true
    }
}

/// Whose post an event is takes a look at processes, and no later one of the
/// same terminal may overtake it.
#[derive(Default)]
struct Turns(Mutex<BTreeMap<u64, Arc<Turn<()>>>>);

impl Turns {
    fn of(&self, terminal: u64) -> Arc<Turn<()>> {
        let mut turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|of, turn| *of == terminal || Arc::strong_count(turn) > 1);
        turns.entry(terminal).or_default().clone()
    }
}

impl AgentHooks {
    /// Writes Cate's code and listens, once. A setup that fails leaves plain
    /// terminals and is tried again with the next one.
    pub(crate) async fn open(self: &Arc<Self>, trust: &TrustHandle, document: &DocumentHandle) {
        if self.url().is_some() {
            return;
        }
        if let Err(error) = self.listen(trust, document).await {
            eprintln!("cate: agents in new terminals are not connected: {error}");
        }
    }

    async fn listen(
        self: &Arc<Self>,
        trust: &TrustHandle,
        document: &DocumentHandle,
    ) -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let files = self.clone();
        tokio::task::spawn_blocking(move || files.write_files())
            .await
            .map_err(io::Error::other)??;
        {
            let mut url = self.url();
            if url.is_some() {
                return Ok(());
            }
            *url = Some(format!("http://{address}"));
        }
        let served = Arc::new(Served {
            hooks: self.clone(),
            trust: trust.clone(),
            document: document.clone(),
            turns: Turns::default(),
            taken: Taken::default(),
        });
        trust.spawn_until_stopped(served.run(listener));
        Ok(())
    }
}

struct Served {
    hooks: Arc<AgentHooks>,
    trust: TrustHandle,
    document: DocumentHandle,
    turns: Turns,
    taken: Taken,
}

fn reply(status: StatusCode, text: String) -> Response<Full<Bytes>> {
    let mut reply = Response::new(Full::new(Bytes::from(text)));
    *reply.status_mut() = status;
    reply
}

impl Served {
    async fn run(self: Arc<Self>, listener: TcpListener) {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let served = self.clone();
                    connections.spawn(async move {
                        let answer = service_fn(move |request| {
                            let served = served.clone();
                            async move { Ok::<_, Infallible>(served.answer(request).await) }
                        });
                        // Whoever hangs up waits for nothing any more.
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), answer)
                            .await;
                    });
                }
                Some(_) = connections.join_next() => {}
            }
        }
    }

    async fn answer(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let nothing = |status| reply(status, String::new());
        if request.method() != Method::POST {
            return nothing(StatusCode::METHOD_NOT_ALLOWED);
        }
        let route = request.uri().path().to_owned();
        let token = request
            .headers()
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
            .map(str::to_owned);
        let id = request.headers().get(POST_ID);
        let id = id.and_then(|value| Some(value.to_str().ok()?.to_owned()));
        let Ok(body) = Limited::new(request.into_body(), MAX_BODY).collect().await else {
            return nothing(StatusCode::BAD_REQUEST);
        };
        let Ok(post) = serde_json::from_slice::<Post>(&body.to_bytes()) else {
            return nothing(StatusCode::BAD_REQUEST);
        };
        let terminal =
            post.terminal_id.parse::<u64>().ok().filter(|terminal| {
                token.is_some_and(|token| self.hooks.accepts(*terminal, &token))
            });
        let Some(terminal) = terminal else {
            return nothing(StatusCode::UNAUTHORIZED);
        };
        let source = HookSource {
            terminal,
            pid: post.pid,
        };
        match route.as_str() {
            "/commands" if post.hello == Some(true) => {
                // An agent inside the terminal's own gets nothing.
                nothing(
                    match self.trust.agent_says_hello(source, post.agent_id).await {
                        true => StatusCode::NO_CONTENT,
                        false => StatusCode::FORBIDDEN,
                    },
                )
            }
            "/commands" => match self
                .hooks
                .links
                .next(terminal, post.ask_id.as_deref(), post.pid)
                .await
            {
                Next::Over => nothing(StatusCode::CONFLICT),
                Next::Nothing => nothing(StatusCode::NO_CONTENT),
                Next::Command(command) => {
                    let command = serde_json::to_string(&command).expect("a command serializes");
                    let mut reply = reply(StatusCode::OK, command);
                    let json = "application/json".parse().expect("a header value");
                    reply.headers_mut().insert(CONTENT_TYPE, json);
                    reply
                }
            },
            "/prompt-context" => {
                let context = self
                    .trust
                    .agent_prompt_context(source, post.agent_id, post.session_id, &self.document)
                    .await;
                let mut reply = reply(StatusCode::OK, context.unwrap_or_default());
                let text = "text/plain; charset=utf-8".parse().expect("a header value");
                reply.headers_mut().insert(CONTENT_TYPE, text);
                reply
            }
            "/hook" => {
                let Some(payload) = post.payload.filter(Value::is_object) else {
                    return nothing(StatusCode::BAD_REQUEST);
                };
                if id.is_some_and(|id| !self.taken.take(terminal, id)) {
                    return nothing(StatusCode::NO_CONTENT);
                }
                let turn = self.turns.of(terminal);
                let _turn = turn.lock().await;
                // One Cate does not take is no fault of the CLI's.
                let _ = self
                    .trust
                    .observe_agent_hook(source, post.agent_id, payload, post.at, &self.document)
                    .await;
                nothing(StatusCode::NO_CONTENT)
            }
            _ => nothing(StatusCode::NOT_FOUND),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Taken;

    #[test]
    fn a_repeated_post_is_taken_once_for_each_terminal() {
        let taken = Taken::default();
        assert!(taken.take(1, "a".into()));
        assert!(!taken.take(1, "a".into()));
        assert!(taken.take(2, "a".into()));
        assert!(taken.take(1, "b".into()));
    }
}
