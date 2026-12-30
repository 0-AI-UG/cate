//! Cate's own connection to the server: the second client, which calls it and
//! hears what the sessions do.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap, io, rc::Rc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, tcp::OwnedReadHalf},
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::frames::{self, Frames, Part};

/// Run with the reply as it is read, so nothing said after it is heard first.
type Then = Box<dyn FnOnce(Result<Value, String>)>;

#[derive(Default)]
pub struct Client {
    calls: HashMap<u64, Then>,
    last: u64,
    out: Option<mpsc::UnboundedSender<Vec<u8>>>,
    tasks: Vec<JoinHandle<()>>,
}

pub type Shared = Rc<RefCell<Client>>;

fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut key = [0; 4];
    // The mask guards proxies, and there is none on loopback.
    let _ = cate_foundation::fill_random(&mut key);
    frames::client_frame(opcode, payload, key)
}

pub fn send(client: &Shared, message: &Value) {
    if let Some(out) = &client.borrow().out {
        let _ = out.send(frame(frames::TEXT, message.to_string().as_bytes()));
    }
}

pub fn call_then(client: &Shared, method: &str, params: Value, then: Then) {
    let id = {
        let mut client = client.borrow_mut();
        client.last += 1;
        let id = client.last;
        client.calls.insert(id, then);
        id
    };
    send(
        client,
        &json!({"id": id, "method": method, "params": params}),
    );
}

pub async fn call(client: &Shared, method: &str, params: Value) -> Result<Value, String> {
    let (done, result) = oneshot::channel();
    let then = move |reply| {
        let _ = done.send(reply);
    };
    call_then(client, method, params, Box::new(then));
    result.await.unwrap_or_else(|_| Err("closed".into()))
}

/// Ends the connection; every call that waits for its reply fails.
pub fn close(client: &Shared) {
    let calls = {
        let mut client = client.borrow_mut();
        client.out = None;
        client.tasks.drain(..).for_each(|task| task.abort());
        std::mem::take(&mut client.calls)
    };
    for then in calls.into_values() {
        then(Err("closed".into()));
    }
}

/// Opens the connection; `heard` gets all that is not the reply of a call.
pub async fn connect(
    client: &Shared,
    address: &str,
    token: &str,
    heard: impl Fn(Value) + 'static,
) -> io::Result<()> {
    let mut stream = TcpStream::connect(address).await?;
    let mut key = [0; 16];
    cate_foundation::fill_random(&mut key)?;
    let request = format!(
        "GET / HTTP/1.1\r\nHost: {address}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {token}\r\n\r\n",
        STANDARD.encode(key)
    );
    stream.write_all(request.as_bytes()).await?;
    let (mut read, mut write) = stream.into_split();
    let mut frames = Frames::default();
    let head = next(&mut read, &mut frames).await?;
    if !matches!(&head, Part::Head(head) if head.starts_with(b"HTTP/1.1 101")) {
        return Err(io::Error::other("the server refused the connection"));
    }
    let (out, mut waiting) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer = tokio::task::spawn_local(async move {
        while let Some(bytes) = waiting.recv().await {
            if write.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    let shared = client.clone();
    let pongs = out.clone();
    let reader = tokio::task::spawn_local(async move {
        while let Ok(part) = next(&mut read, &mut frames).await {
            match part {
                Part::Message { text, .. } => {
                    let Ok(message) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    let waiting = match message.get("method") {
                        None => message["id"]
                            .as_u64()
                            .and_then(|id| shared.borrow_mut().calls.remove(&id)),
                        Some(_) => None,
                    };
                    match waiting {
                        None => heard(message),
                        Some(then) => then(match message.get("error") {
                            Some(error) => Err(error["message"].to_string()),
                            None => Ok(message["result"].clone()),
                        }),
                    }
                }
                Part::Control {
                    opcode, payload, ..
                } if opcode == frames::PING => {
                    let _ = pongs.send(frame(frames::PONG, &payload));
                }
                Part::Control { opcode, .. } if opcode == frames::CLOSE => return,
                _ => {}
            }
        }
    });
    let mut client = client.borrow_mut();
    client.out = Some(out);
    client.tasks = vec![writer, reader];
    Ok(())
}

async fn next(read: &mut OwnedReadHalf, frames: &mut Frames) -> io::Result<Part> {
    let mut chunk = [0; 16 * 1024];
    loop {
        match frames.next() {
            Ok(Some(part)) => return Ok(part),
            Ok(None) => {}
            Err(_) => return Err(io::ErrorKind::InvalidData.into()),
        }
        let count = read.read(&mut chunk).await?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        frames.push(&chunk[..count]);
    }
}
