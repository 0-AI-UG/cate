//! `cate-connect` serves until SIGTERM or SIGINT, with `--ready` after one line
//! that says where. `cate-connect address <host>` prints what Cate needs to use
//! this service at that host.
//!
//! The service behind "Anywhere". A workspace registers here where it can be reached, a paired device asks for it, and
//! when no direct way exists the service passes the encrypted bytes between the two. It holds no key to them, and it cannot
//! let anyone into a workspace: the workspace checks every device itself.
//!
//! # Run it on this machine
//!
//! ```text
//! export CATE_CONNECT_DATA_DIR="$PWD/connect-data" CATE_CONNECT_HOST=127.0.0.1
//! cargo run -p cate-connect
//! ```
//!
//! In a second terminal, with the same two variables, print the address Cate needs:
//!
//! ```text
//! cargo run -p cate-connect -- address 127.0.0.1
//! ```
//!
//! It is one line, `cate-connect-v1.<key>@<host>:<rendezvous port>,<relay port>`. The key in it is public. Start Cate and
//! `cate` with `CATE_CONNECT_SERVICE` set to that line. A build can carry it instead: set `CATE_CONNECT_SERVICE` while
//! compiling. The variable at run time wins. Both sides of a connection need the same service.
//!
//! # Run it on a server
//!
//! ```text
//! docker build -f crates/cate-connect/Dockerfile -t cate-connect-rs .
//! docker run -d --name cate-connect-rs -v cate-connect-rs:/data -p 7443:7443 -p 7444:7444 --stop-timeout 30 cate-connect-rs
//! docker exec cate-connect-rs cate-connect address connect.example.com
//! ```
//!
//! - The two ports need plain TCP. The service ends TLS itself, so a proxy that ends TLS in front of it breaks it. A proxy
//!   that hides the sender's address makes all people share the limits of one address.
//! - `/data` holds the service's private key, `identity/service-key.json`, and nothing else. Back it up. Every Cate that
//!   knows the address pins this key: with another key none of them connects. The service does not start when the key was
//!   there once and is gone or damaged.
//! - Everything else is in memory. After a restart workspaces register again within seconds and open relayed connections
//!   are made again.
//! - One instance only: registrations are not shared between instances.
//! - `GET /healthz` on port 8080 answers 200, and 503 while the service stops.
//! - The pairing link is `https://<host>/pair#<code>`. For it to work, an HTTPS proxy for the host forwards `/pair` and
//!   `/.well-known/apple-app-site-association` to port 8080. The code is in the fragment and never reaches the service.
//! - SIGTERM stops it: no new connections, open ones end at their next pause, the rest after the drain time.
//!
//! # Beside the service of the Electron app
//!
//! The Electron app has its own service, also named `cate-connect`, and a TURN server. This one runs beside them and
//! replaces neither.
//!
//! - It has its own container and volume (`cate-connect-rs`), its own host name and its own ports, 7443 and 7444.
//! - It needs neither STUN nor TURN. Its relay is built in.
//! - The two services do not understand each other, and neither do their apps: a device with the Electron app cannot join
//!   through this service, nor the other way round.
//! - Never give it the other service's volume, domain or environment. Both read variables that start with `CATE_CONNECT_`,
//!   with different meanings, and both answer HTTP on port 8080 inside their container, so do not publish that port
//!   directly; only the pairing link's two paths go to it.
//!
//! # Settings
//!
//! | Variable | Default | |
//! | --- | --- | --- |
//! | `CATE_CONNECT_DATA_DIR` | none, `/data` in the image | absolute path, required |
//! | `CATE_CONNECT_HOST` | `0.0.0.0` | address to listen on |
//! | `CATE_CONNECT_RENDEZVOUS_PORT` | 7443 | |
//! | `CATE_CONNECT_RELAY_PORT` | 7444 | |
//! | `CATE_CONNECT_HTTP_PORT` | 8080 | health check and the pairing link |
//! | `CATE_CONNECT_APPLE_TEAM_ID` | none | team that signs the phone app, for the association file |
//! | `CATE_CONNECT_MAX_CONNECTIONS` | 8192 | open rendezvous connections |
//! | `CATE_CONNECT_MAX_REGISTRATIONS` | 8192 | shared workspaces |
//! | `CATE_CONNECT_MAX_SESSIONS` | 512 | relayed connections |
//! | `CATE_CONNECT_KIB_PER_SECOND` | 4096 | relayed bytes per key; an address gets twice that |
//! | `CATE_CONNECT_DRAIN_SECONDS` | 20 | time open connections get when stopping |
//!
//! The log goes to standard error: starts, stops, and counts every five minutes. It names no address, key or content.
//! Delivering notifications to phones is not built; the service answers such requests with "unavailable".

use cate_connect::{Service, ServiceConfig, read_pin};
use cate_protocol::rendezvous::ConnectService;
use std::{env, io, process::ExitCode, sync::Arc, time::SystemTime};
use tokio::signal::unix::{SignalKind, signal};

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let result = match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => serve(false),
        ["--ready"] => serve(true),
        ["address", host] => address(host),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: cate-connect [--ready | address <host>]",
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cate-connect: {error}");
            ExitCode::FAILURE
        }
    }
}

fn variable(name: &str) -> Option<String> {
    env::var(name).ok()
}

fn address(host: &str) -> io::Result<()> {
    let (config, _) = ServiceConfig::from_env(variable)?;
    let ports = [config.rendezvous.port(), config.relay.port()];
    println!("{}", named(&read_pin(&config.data_dir)?, host, ports)?);
    Ok(())
}

fn named(pin: &[u8; 44], host: &str, [rendezvous, relay]: [u16; 2]) -> io::Result<ConnectService> {
    let key = *pin.last_chunk().expect("an SPKI ends with its key");
    ConnectService::new(key, host, rendezvous, relay)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn serve(ready: bool) -> io::Result<()> {
    let (config, grace) = ServiceConfig::from_env(variable)?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut terminate = signal(SignalKind::terminate())?;
            let mut interrupt = signal(SignalKind::interrupt())?;
            let service = Service::start(
                config,
                Arc::new(|line| {
                    let seconds = SystemTime::now()
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .map_or(0, |since| since.as_secs());
                    eprintln!("{seconds} {line}");
                }),
            )
            .await?;
            if ready {
                let ports = [service.rendezvous.port(), service.relay.port()];
                println!(
                    "{}",
                    serde_json::json!({
                        "service": named(&service.pin, "127.0.0.1", ports)?.to_string(),
                        "http": service.http,
                    })
                );
            }
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
            service.shutdown(grace).await;
            Ok(())
        })
}
