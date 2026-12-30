//! Cate's own way into Codex, `cate codex-bridge`. The launcher first on the
//! PATH of Cate's terminals starts it: it runs a Codex server for that
//! terminal alone and is a second client of it, so it hears what the
//! terminal's Codex does and answers what it asks. The terminal's own
//! connection passes through it.
use std::{
    ffi::OsString,
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{ExitCode, Stdio},
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::TcpListener,
    process::{Child, Command},
    signal::unix::{Signal, SignalKind, signal},
    sync::mpsc,
};

mod args;
mod cate;
mod client;
mod door;
mod frames;
mod session;
mod words;

use session::Bridge;

/// Runs `<real codex> <run folder> <pid of the terminal's codex> <args...>`.
pub fn run(arguments: Vec<OsString>) -> ExitCode {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    let local = tokio::task::LocalSet::new();
    match local.block_on(&runtime, bridge(arguments)) {
        Ok(()) => ExitCode::SUCCESS,
        // The launcher then runs Codex without Cate.
        Err(_) => ExitCode::FAILURE,
    }
}

struct Server {
    real: PathBuf,
    own: Vec<String>,
    token: String,
}

impl Server {
    /// Starts it, and waits for where it listens.
    async fn start(&self) -> io::Result<(Child, String)> {
        let mut child = Command::new(&self.real)
            .args(["app-server", "--listen", "ws://127.0.0.1:0"])
            .args(["--ws-auth", "capability-token", "--ws-token-sha256"])
            .arg(cate_foundation::sha256_hex(self.token.as_bytes()))
            .args(&self.own)
            .env_remove("CATE_HOOK_CLI")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let (found, mut said) = mpsc::channel(2);
        if let Some(out) = child.stdout.take() {
            tokio::task::spawn_local(listen(out, found.clone()));
        }
        if let Some(out) = child.stderr.take() {
            tokio::task::spawn_local(listen(out, found));
        }
        let address = tokio::select! {
            biased;
            address = said.recv() => address,
            _ = child.wait() => None,
            () = tokio::time::sleep(Duration::from_secs(15)) => None,
        };
        match address {
            Some(address) => Ok((child, address)),
            None => {
                let _ = child.kill().await;
                Err(io::Error::other("the Codex server did not come up"))
            }
        }
    }
}

/// Reads all the server prints, so it never blocks on it.
async fn listen(mut out: impl AsyncRead + Unpin, found: mpsc::Sender<String>) {
    let mut found = Some(found);
    let mut text = Vec::new();
    let mut chunk = [0; 4096];
    while let Ok(count @ 1..) = out.read(&mut chunk).await {
        if found.is_none() {
            continue;
        }
        text.extend_from_slice(&chunk[..count]);
        if let Some(address) = address(&text) {
            if let Some(found) = found.take() {
                let _ = found.try_send(address);
            }
            text = Vec::new();
        } else {
            text.drain(..text.len().saturating_sub(4096));
        }
    }
}

/// `host:port` of the line that says where the server listens, once whole.
fn address(printed: &[u8]) -> Option<String> {
    let printed = String::from_utf8_lossy(printed);
    let (_, rest) = printed.split_once("listening on: ws://")?;
    let (address, _) = rest.split_once(char::is_whitespace)?;
    Some(address.trim_end_matches('/').into())
}

/// Signal 0 only asks; 0 and 1 are never a terminal's Codex.
fn alive(pid: i32) -> bool {
    rustix::process::Pid::from_raw(pid)
        .filter(|_| pid > 1)
        .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
}

/// What ends the bridge: a signal, or the end of the terminal's Codex.
struct End {
    signals: [Signal; 4],
    terminal: i32,
}

impl End {
    fn new(terminal: i32) -> io::Result<Self> {
        Ok(Self {
            signals: [
                signal(SignalKind::hangup())?,
                signal(SignalKind::terminate())?,
                signal(SignalKind::interrupt())?,
                signal(SignalKind::quit())?,
            ],
            terminal,
        })
    }

    async fn comes(&mut self) {
        let [hangup, terminate, interrupt, quit] = &mut self.signals;
        let gone = async {
            while alive(self.terminal) {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        tokio::select! {
            _ = hangup.recv() => {}
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = quit.recv() => {}
            () = gone => {}
        }
    }
}

async fn end(mut server: Child) {
    let pid = server.id().and_then(|pid| i32::try_from(pid).ok());
    if let Some(pid) = pid.and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let exit = tokio::time::timeout(Duration::from_secs(2), server.wait());
    if exit.await.is_err() {
        let _ = server.kill().await;
    }
}

/// Starts a server for one that died, and follows it as it did the last.
async fn restart(bridge: &Rc<Bridge>, server: &Server) -> io::Result<Child> {
    bridge.server_died();
    let (child, address) = server.start().await?;
    bridge.serves(address);
    if let Err(error) = bridge.connect(&server.token).await {
        end(child).await;
        return Err(error);
    }
    bridge.join_shown().await;
    Ok(child)
}

/// The address and the token, for the launcher to read.
fn ready(run: &Path, port: u16, token: &str) -> io::Result<()> {
    use std::io::Write;
    let part = run.join("ready.part");
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&part)?
        .write_all(format!("ws://127.0.0.1:{port}\n{token}\n").as_bytes())?;
    std::fs::rename(part, run.join("ready"))
}

async fn bridge(arguments: Vec<OsString>) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let [real, run, terminal, args @ ..] = arguments.as_slice() else {
        return Err(invalid());
    };
    let terminal: i32 = terminal
        .to_str()
        .and_then(|pid| pid.parse().ok())
        .ok_or_else(invalid)?;
    let args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let own = args::server_args(&args, &std::env::current_dir()?).ok_or_else(invalid)?;
    let variable = |name: &str| std::env::var(name).ok();
    let endpoint = variable("CATE_HOOK_ENDPOINT").ok_or_else(invalid)?;
    let hook_token = variable("CATE_HOOK_TOKEN").ok_or_else(invalid)?;
    let mut secret = [0; 24];
    cate_foundation::fill_random(&mut secret)?;
    let server = Server {
        real: real.into(),
        own,
        token: secret.iter().map(|byte| format!("{byte:02x}")).collect(),
    };
    let mut end_comes = End::new(terminal)?;
    let (mut child, address) = server.start().await?;
    if !alive(terminal) {
        let _ = child.kill().await;
        return Err(invalid());
    }
    let cate = cate::Cate::new(
        &endpoint,
        hook_token,
        variable("CATE_TERMINAL_ID"),
        terminal,
    );
    let bridge = Bridge::new(cate);
    bridge.serves(address);
    bridge.connect(&server.token).await?;
    let door = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = door.local_addr()?.port();
    tokio::task::spawn_local(door::open(door, bridge.clone()));
    ready(Path::new(run), port, &server.token)?;
    tokio::task::spawn_local(bridge.clone().obey());
    loop {
        tokio::select! {
            () = end_comes.comes() => break,
            _ = child.wait() => {}
        }
        child = tokio::select! {
            // A server that is still starting goes with its handle.
            () = end_comes.comes() => return Ok(()),
            child = restart(&bridge, &server) => match child {
                Ok(child) => child,
                Err(_) => return Ok(()),
            },
        };
    }
    bridge.stop();
    end(child).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_address_is_read_once_its_line_is_whole() {
        let printed = b"codex app-server\n  listening on: ws://127.0.0.1:5";
        assert_eq!(super::address(printed), None);
        let printed = [&printed[..], b"4321\n  readyz\n"].concat();
        assert_eq!(super::address(&printed).unwrap(), "127.0.0.1:54321");
    }
}
