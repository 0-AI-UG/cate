//! `cate-connect` serves until SIGTERM or SIGINT. `cate-connect pin` prints the
//! public key clients pin.

use cate_connect::{Service, ServiceConfig, read_pin};
use cate_protocol::rendezvous::format_service_pin;
use std::{env, io, path::PathBuf, process::ExitCode, sync::Arc, time::SystemTime};
use tokio::signal::unix::{SignalKind, signal};

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let result = match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => serve(),
        ["pin"] => pin(),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: cate-connect [pin]",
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

fn pin() -> io::Result<()> {
    let data = variable("CATE_CONNECT_DATA_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("CATE_CONNECT_DATA_DIR is not set"))?;
    println!("{}", text(&read_pin(&data)?));
    Ok(())
}

fn text(pin: &[u8; 44]) -> String {
    format_service_pin(pin.last_chunk().expect("an SPKI ends with its key"))
}

fn serve() -> io::Result<()> {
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
            // One line for scripts: where it listens and what to pin.
            println!(
                "{}",
                serde_json::json!({
                    "rendezvous": service.rendezvous,
                    "relay": service.relay,
                    "http": service.http,
                    "pin": text(&service.pin),
                })
            );
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
            service.shutdown(grace).await;
            Ok(())
        })
}
