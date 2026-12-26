//! `cate-engine serve` without a folder: the machine's one daemon, and how a
//! client that found none starts it.
use super::{composition::Prepared, runtime_log};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Serve this machine until it stops itself or is told to. Another daemon
/// already doing so is what was asked for.
pub(super) fn serve(
    data_root: &Path,
    detached: bool,
    stays: bool,
    prepared: Prepared,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            use tokio::signal::unix::{SignalKind, signal};
            let mut interrupt = signal(SignalKind::interrupt())?;
            let mut terminate = signal(SignalKind::terminate())?;
            let daemon = match cate_engine::MachineDaemon::bind(data_root) {
                Ok(daemon) => daemon,
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    eprintln!("cate-engine: this machine is already served");
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            // Nothing of the daemon keeps the folder that started it.
            if detached {
                std::env::set_current_dir("/")?;
            }
            let Prepared {
                composition,
                direct,
                bonjour,
            } = prepared;
            let directory = daemon.directory().to_owned();
            let mut daemon = daemon;
            if stays {
                daemon = daemon.with_stay();
            }
            if let Some((helper, required)) = bonjour {
                // A desktop update can move the helper while this starts.
                if required && !helper.is_file() {
                    return Err("the Bonjour helper is missing".into());
                }
                if helper.is_file() {
                    daemon = daemon.with_bonjour_helper(helper);
                }
            }
            if let Some(direct) = &direct {
                daemon = daemon.with_direct(direct.address());
            }
            let status = directory.join("runtime.json");
            let log = Arc::new(std::sync::Mutex::new(None));
            let (ready_status, ready_log) = (status.clone(), log.clone());
            let daemon = daemon.with_ready(move |ready| {
                // Both are advisory: neither failing stops the daemon.
                let published = super::publish_status(
                    &ready_status,
                    &serde_json::json!({
                        "pid": std::process::id(),
                        "version": cate_protocol::VersionInfo::default(),
                        "epoch": &ready.epoch,
                        "endpoints": {"local": ready.socket.to_str()},
                    }),
                );
                if let Err(error) = published {
                    eprintln!("cate-engine: runtime status not published: {error}");
                }
                if detached {
                    let opened = runtime_log::RuntimeLog::open(
                        ready_status.parent().expect("machine directory"),
                        runtime_log::Severity::Info,
                    )
                    .and_then(|mut log| {
                        log.record(
                            runtime_log::Severity::Info,
                            "runtime",
                            &format!("{} ready", ready.epoch.as_str()),
                        )?;
                        Ok(log)
                    });
                    match opened {
                        Ok(opened) => {
                            *ready_log.lock().expect("runtime log") =
                                Some((opened, ready.epoch.clone()));
                        }
                        Err(error) => eprintln!("cate-engine: runtime log unavailable: {error}"),
                    }
                }
                if let Some((host, access)) = direct.as_ref().zip(ready.direct.as_ref()) {
                    host.publish(access)?;
                }
                let mut stdout = io::stdout().lock();
                let mut readiness = serde_json::json!({
                    "version": cate_protocol::VersionInfo::default(),
                    "epoch": &ready.epoch,
                    "socket": ready.socket.to_str(),
                    "local_only": ready.direct.is_none(),
                });
                if let Some(access) = &ready.direct {
                    readiness["direct"] =
                        serde_json::to_value(access.local_addr()).map_err(io::Error::other)?;
                }
                serde_json::to_writer(&mut stdout, &readiness)?;
                writeln!(stdout)?;
                stdout.flush()
            });
            let composition = composition.clone();
            let compose: cate_engine::ComposeWorkspace = Arc::new(move |config| {
                let composition = composition.clone();
                Box::pin(async move {
                    composition
                        .start(config, None)
                        .await
                        .map_err(|error| io::Error::other(error.to_string()))
                })
            });
            let result = daemon
                .serve(compose, async {
                    tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
                })
                .await;
            if let Err(error) = std::fs::remove_file(&status)
                && error.kind() != io::ErrorKind::NotFound
            {
                eprintln!("cate-engine: runtime status not removed: {error}");
            }
            let log = log.lock().expect("runtime log").take();
            if let Some((mut log, epoch)) = log {
                let (severity, outcome) = if result.is_ok() {
                    (runtime_log::Severity::Info, "stopped")
                } else {
                    (runtime_log::Severity::Error, "failed")
                };
                let logged = log.record(
                    severity,
                    "runtime",
                    &format!("{} {outcome}", epoch.as_str()),
                );
                if result.is_ok() {
                    logged?;
                }
            }
            result?;
            Ok(())
        })
}

/// `serve --detach`: start a detached copy of this command unless a daemon
/// already answers, and return once one does.
pub(super) fn detach(data_root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .args(
            std::env::args_os()
                .skip(1)
                .filter(|argument| argument != "--detach"),
        )
        .arg("--new-session")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let socket = cate_foundation::prepare_machine_socket(data_root)?;
    let mut launched = None;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(cate_transport::connect_or_launch_local(
            &socket,
            &mut command,
            &mut launched,
        ))?;
    Ok(())
}

/// `bridge` without a folder: carry stdin and stdout to the daemon's socket,
/// starting it when nothing answers.
pub(super) fn bridge(
    data_root: &Path,
    install_root: Option<&Path>,
    selection: Option<(String, String)>,
    existing_only: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let data_root = std::path::absolute(data_root)?;
    let executable = std::env::current_exe()?;
    let lease = match install_root.filter(|_| selection.is_none()) {
        Some(root) => {
            let build = cate_protocol::BuildInfo::default()
                .id
                .ok_or("installed bridge requires an identified engine")?;
            Some(cate_foundation::InstalledEngineUse::for_running_engine(
                root,
                &build,
                &executable,
            )?)
        }
        None => None,
    };
    let mut launched = None;
    let result: Result<(), Box<dyn std::error::Error>> =
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let endpoint = socket(&data_root)?;
                let running = cate_transport::probe_local_runtime(
                    &endpoint,
                    tokio::time::Instant::now() + std::time::Duration::from_secs(5),
                )
                .await;
                let stream = match running {
                    Ok(()) => cate_transport::connect_local(&endpoint).await?,
                    Err(error) if !cate_transport::local_runtime_gone(&error) => {
                        return Err(error.into());
                    }
                    Err(_) if existing_only => return Err(super::MachineRuntimeMissing.into()),
                    Err(_) => {
                        let mut command = if let Some((build, key)) = &selection {
                            selected(
                                &data_root,
                                install_root
                                    .ok_or("selected bridge requires an installation root")?,
                                build,
                                &super::machine_install::release_key(key)?,
                            )?
                        } else if let Some(lease) = &lease {
                            lease.detached_machine_command(&data_root)?
                        } else {
                            cate_foundation::machine_runtime_command(&data_root, &executable)?
                        };
                        cate_transport::connect_or_launch_local(
                            &endpoint,
                            &mut command,
                            &mut launched,
                        )
                        .await?
                    }
                };
                super::stdio_bridge::forward(stream).await?;
                Ok(())
            });
    if let Some(mut child) = launched {
        child.try_wait()?;
    }
    result
}

/// The command that starts the installed build a desktop selected.
fn selected(
    data_root: &Path,
    install_root: &Path,
    build: &str,
    key: &[u8; 44],
) -> Result<std::process::Command, Box<dyn std::error::Error>> {
    let target = cate_protocol::BuildInfo::default().target;
    let installed = match cate_foundation::InstalledEngine::open(install_root, key, build, &target)
    {
        Ok(installed) => installed,
        Err(cate_foundation::EngineInstallError::Io(error))
            if error.kind() == io::ErrorKind::NotFound
                && std::fs::symlink_metadata(install_root.join(build))
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound) =>
        {
            return Err(super::MachineEngineMissing.into());
        }
        Err(error) => return Err(error.into()),
    };
    let (lease, _) = super::machine_install::verify_installed(&installed)?;
    Ok(lease.detached_machine_command(data_root)?)
}

/// The daemon's socket below `data_root`, or the one that was asked for.
pub(super) fn socket(data_root: &Path) -> io::Result<PathBuf> {
    cate_foundation::prepare_machine_socket(data_root)
}
