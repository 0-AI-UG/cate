//! `cate-connect` serves until SIGTERM or SIGINT, with `--ready` after one line
//! that says where. `cate-connect address <host>` prints what Cate needs to use
//! this service at that host.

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
