//! Passes the terminal's Codex on to the server, and hears which session it
//! opens: the server tells no other client. A prompt waits for its context,
//! and whatever the terminal sends after it waits behind it.
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, io, rc::Rc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
};

use super::{
    frames::{Frames, Part},
    session::Bridge,
};

/// The requests that open a session and still wait, by their id.
type Opening = RefCell<HashMap<String, String>>;

pub async fn open(listener: TcpListener, bridge: Rc<Bridge>) {
    while let Ok((near, _)) = listener.accept().await {
        tokio::task::spawn_local(pass(near, bridge.clone()));
    }
}

async fn pass(near: TcpStream, bridge: Rc<Bridge>) -> io::Result<()> {
    let far = TcpStream::connect(bridge.server().as_str()).await?;
    near.set_nodelay(true)?;
    far.set_nodelay(true)?;
    let (from_terminal, to_terminal) = near.into_split();
    let (from_server, to_server) = far.into_split();
    let opening = Opening::default();
    // A side that ends has the other told; one that fails takes both along.
    tokio::try_join!(
        to_the_server(from_terminal, to_server, &bridge, &opening),
        to_the_terminal(from_server, to_terminal, &bridge, &opening),
    )?;
    Ok(())
}

async fn to_the_server(
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    bridge: &Rc<Bridge>,
    opening: &Opening,
) -> io::Result<()> {
    let mut frames = Frames::default();
    let mut chunk = [0; 16 * 1024];
    loop {
        let count = from.read(&mut chunk).await?;
        if count == 0 {
            return to.shutdown().await;
        }
        frames.push(&chunk[..count]);
        while let Some(part) = frames.next().map_err(|_| io::ErrorKind::InvalidData)? {
            match part {
                Part::Head(head) => to.write_all(&uncompressed(&head)).await?,
                Part::Message { raw, text } => {
                    if let Some(session) = asked(&text, bridge, opening) {
                        bridge.give_context(&session).await;
                    }
                    to.write_all(&raw).await?;
                }
                Part::Fragment(raw) | Part::Control { raw, .. } => to.write_all(&raw).await?,
            }
        }
    }
}

async fn to_the_terminal(
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    bridge: &Rc<Bridge>,
    opening: &Opening,
) -> io::Result<()> {
    let mut frames = Frames::default();
    let mut chunk = [0; 16 * 1024];
    loop {
        let count = from.read(&mut chunk).await?;
        if count == 0 {
            return to.shutdown().await;
        }
        frames.push(&chunk[..count]);
        while let Some(part) = frames.next().map_err(|_| io::ErrorKind::InvalidData)? {
            if let Part::Message { text, .. } = part {
                answered(&text, bridge, opening);
            }
        }
        to.write_all(&chunk[..count]).await?;
    }
}

/// The opening without its offer to compress, so what follows can be read.
fn uncompressed(head: &[u8]) -> Vec<u8> {
    const OFFER: &[u8] = b"sec-websocket-extensions:";
    let mut kept = Vec::with_capacity(head.len());
    for line in head.split_inclusive(|byte| *byte == b'\n') {
        if !(line.len() >= OFFER.len() && line[..OFFER.len()].eq_ignore_ascii_case(OFFER)) {
            kept.extend_from_slice(line);
        }
    }
    kept
}

/// What the terminal asks; the session when it is a prompt.
fn asked(text: &str, bridge: &Bridge, opening: &Opening) -> Option<String> {
    const HEARD: [&str; 6] = [
        "\"thread/start\"",
        "\"thread/resume\"",
        "\"thread/fork\"",
        "\"thread/compact/start\"",
        "\"turn/start\"",
        "\"turn/steer\"",
    ];
    if !HEARD.iter().any(|method| text.contains(method)) {
        return None;
    }
    let message: Value = serde_json::from_str(text).ok()?;
    let method = message["method"].as_str()?;
    let params = &message["params"];
    let session = params["threadId"].as_str();
    if method == "thread/compact/start" {
        bridge.compacts(session?);
    } else if method.starts_with("thread/") {
        opening
            .borrow_mut()
            .insert(message["id"].to_string(), method.into());
    }
    if params["collaborationMode"]["mode"] == "default" {
        bridge.works(session?, params["collaborationMode"].clone());
    }
    matches!(method, "turn/start" | "turn/steer")
        .then(|| session.map(str::to_owned))
        .flatten()
}

/// What the server answers the terminal.
fn answered(text: &str, bridge: &Rc<Bridge>, opening: &Opening) {
    if opening.borrow().is_empty() {
        return;
    }
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if message.get("method").is_some() {
        return;
    }
    let Some(how) = opening.borrow_mut().remove(&message["id"].to_string()) else {
        return;
    };
    let thread = &message["result"]["thread"];
    if thread.is_object() {
        bridge.terminal_opened(&how, thread);
    }
}
