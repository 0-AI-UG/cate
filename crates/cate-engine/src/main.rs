use clap::{Parser, Subcommand};
#[cfg(unix)]
mod direct_host;
#[cfg(unix)]
mod machine_folders;
#[cfg(unix)]
mod machine_install;
#[cfg(unix)]
mod runtime_log;
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

// CLI diagnostics preserve native path identity. Legacy text fields remain
// strings when representable and are null otherwise, never lossy aliases.
fn native_path(path: &Path) -> serde_json::Value {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        serde_json::json!({"encoding": "unixBytes", "bytes": path.as_os_str().as_bytes()})
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        serde_json::json!({"encoding": "windowsUtf16", "units": path.as_os_str().encode_wide().collect::<Vec<_>>()})
    }
}

#[derive(Parser)]
#[command(name = "cate-engine", version, about = "Cate native workspace engine")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct ServeOptions {
    /// Explicit shell executable; never inferred from the service environment.
    #[arg(long, requires = "shell_home")]
    shell: Option<PathBuf>,
    /// Home used only by children of the configured shell profile.
    #[arg(long, requires = "shell")]
    shell_home: Option<PathBuf>,
    #[arg(long, requires = "shell", allow_hyphen_values = true)]
    shell_arg: Vec<String>,
    #[arg(long, requires = "shell", value_name = "NAME=VALUE")]
    shell_env: Vec<String>,
    #[arg(long, requires = "shell")]
    shell_terminal_type: Option<String>,
    /// Admit bounded login capture before serving; shell requests wait for completion.
    #[arg(long, requires = "shell")]
    login_environment_program: Option<PathBuf>,
    /// JSON catalog binding provider IDs to executables and optional hook bridges.
    #[arg(long)]
    agent_profiles: Option<PathBuf>,
    /// Explicit installed skill catalog directory outside the workspace.
    #[arg(long)]
    bundled_skills: Option<PathBuf>,
    /// Private JSON credential file for one GitHub repository, outside the workspace.
    #[cfg(unix)]
    #[arg(long)]
    github_credential_file: Option<PathBuf>,
    /// Provision macOS LAN discovery with an installed Bonjour helper.
    #[cfg(target_os = "macos")]
    #[arg(long)]
    bonjour_helper: Option<PathBuf>,
    /// Keep saved Browser passwords in the user's default keychain as generic
    /// password items of service `com.cate.app.browser-passwords`. Only the
    /// packaged desktop passes this; without it saved passwords are unavailable.
    #[cfg(target_os = "macos")]
    #[arg(long)]
    browser_passwords_default_keychain: bool,
    #[cfg(unix)]
    #[command(flatten)]
    direct: direct_host::Options,
}
#[cfg(unix)]
impl ServeOptions {
    fn profile(
        self,
    ) -> Result<Option<cate_engine::TerminalShellProfile>, Box<dyn std::error::Error>> {
        let Some(program) = self.shell else {
            return Ok(None);
        };
        let mut environment = std::collections::BTreeMap::new();
        for entry in self.shell_env {
            let Some((key, value)) = entry.split_once('=') else {
                return Err("shell environment requires NAME=VALUE".into());
            };
            if environment
                .insert(key.to_owned(), value.to_owned())
                .is_some()
            {
                return Err("repeated shell environment name".into());
            }
        }
        Ok(Some(cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program,
                args: self.shell_arg,
            }),
            fallbacks: vec![],
            home: self.shell_home.ok_or("explicit shell home required")?,
            terminal_type: self
                .shell_terminal_type
                .unwrap_or_else(|| "xterm-256color".into()),
            environment,
        }))
    }
}

#[derive(Subcommand)]
enum Command {
    /// Report compiled artifact metadata without paths, storage or connections.
    Version {
        #[arg(long)]
        json: bool,
    },
    /// Inspect and manage access on an explicitly configured Direct host.
    #[cfg(unix)]
    DirectAccess {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
        #[command(subcommand)]
        operation: direct_host::Operation,
    },
    /// Validate explicit paths without starting a runtime or writing state.
    Inspect {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
        #[arg(long, hide = true)]
        workspace_overlap: bool,
        #[arg(long, hide = true, conflicts_with = "workspace_overlap")]
        workspace_stop: bool,
    },
    /// List folders on the machine or explicitly create a folder and its parents.
    MachineFolder {
        #[arg(long, requires = "directory")]
        create: bool,
        directory: Option<PathBuf>,
    },
    /// Write a private backup of the durable document while the workspace is offline.
    #[cfg(unix)]
    BackupDocument {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
        #[arg(long)]
        to: PathBuf,
    },
    /// Restore a missing, quarantined document from a private backup while the workspace is offline.
    #[cfg(unix)]
    RestoreDocument {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
        #[arg(long)]
        from: PathBuf,
    },
    /// Remove abandoned atomic state staging for one offline workspace.
    #[cfg(unix)]
    PruneWorkspaceStaging {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
    },
    /// Remove an empty runtime directory left by an interrupted start.
    #[cfg(unix)]
    PruneEmptyWorkspaceRuntime {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
    },
    /// Serve local documents with the registered stateless panel guards.
    Serve {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
        /// Stop after this many seconds without admitted clients.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=3600))]
        idle_timeout_seconds: Option<u64>,
        #[arg(long, hide = true)]
        new_session: bool,
        #[arg(long, hide = true, requires = "new_session")]
        installed_build_lease: bool,
        /// Start only if this is the epoch deliberately stopped on this machine.
        #[arg(long)]
        resume_stopped: Option<String>,
        #[command(flatten)]
        options: Box<ServeOptions>,
    },
    /// Carry the workspace protocol over stdin/stdout, starting a local runtime if absent.
    Bridge {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
        /// Private installation root containing the selected engine build.
        #[arg(long)]
        install_root: Option<PathBuf>,
        /// Installed build to launch when no workspace runtime answers.
        #[arg(long, requires_all = ["install_root", "release_key"])]
        build: Option<String>,
        /// Pinned release public key, encoded as hexadecimal DER.
        #[arg(long, requires = "build")]
        release_key: Option<String>,
        /// Attach to an existing runtime without launching an engine.
        #[arg(long, conflicts_with = "install_root")]
        existing_only: bool,
        /// Start only if this is the epoch deliberately stopped on this machine.
        #[arg(long, requires = "build", conflicts_with = "existing_only")]
        resume_stopped: Option<String>,
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=3600))]
        idle_timeout_seconds: u64,
    },
    /// Receive a signed engine release over stdin for a later bridge launch.
    InstallEngine {
        root: PathBuf,
        #[arg(long)]
        data_root: PathBuf,
        #[arg(long)]
        install_root: PathBuf,
        #[arg(long)]
        build: String,
        #[arg(long)]
        release_key: String,
    },
    #[command(hide = true)]
    InstallBootstrap {
        #[arg(long)]
        install_root: PathBuf,
        #[arg(long)]
        build: String,
        #[arg(long)]
        release_key: String,
    },
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Args::parse().command {
        #[cfg(unix)]
        Command::DirectAccess {
            root,
            data_root,
            operation,
        } => {
            direct_host::run_control(&root, &data_root, operation)?;
        }
        Command::Version { json } => {
            let version = cate_protocol::VersionInfo::default();
            if json {
                let mut metadata = serde_json::to_value(&version)?;
                metadata["artifact"] = cate_protocol::ENGINE_ARTIFACT.into();
                println!("{}", serde_json::to_string(&metadata)?);
            } else {
                println!(
                    "cate-engine {} ({} compatibility {})",
                    version.product, version.protocol, version.compatibility
                );
            }
        }
        Command::MachineFolder { directory, create } => {
            #[cfg(unix)]
            serde_json::to_writer(
                std::io::stdout().lock(),
                &machine_folders::reply(directory.as_deref(), create),
            )?;
            #[cfg(not(unix))]
            {
                let _ = (directory, create);
                return Err("machine folder commands require a Unix host".into());
            }
        }
        #[cfg(unix)]
        Command::BackupDocument {
            root,
            data_root,
            to,
        } => {
            let config = cate_engine::EngineConfig::new(&root, &data_root)?;
            let backed_up_through = config.backup_document(&to)?;
            println!(
                "{}",
                serde_json::json!({ "backed_up_through": backed_up_through })
            );
        }
        #[cfg(unix)]
        Command::RestoreDocument {
            root,
            data_root,
            from,
        } => {
            let config = cate_engine::EngineConfig::new(&root, &data_root)?;
            let restored_through = config.restore_quarantined_document(&from)?;
            println!(
                "{}",
                serde_json::json!({ "restored_through": restored_through })
            );
        }
        #[cfg(unix)]
        Command::PruneWorkspaceStaging { root, data_root } => {
            let config = cate_engine::EngineConfig::new(&root, &data_root)?;
            let removed =
                cate_foundation::WorkspaceStartupRegistry::prune_inactive_state(&config.runtime)?;
            println!("{}", serde_json::json!({ "removed": removed }));
        }
        #[cfg(unix)]
        Command::PruneEmptyWorkspaceRuntime { root, data_root } => {
            let config = cate_engine::EngineConfig::new(&root, &data_root)?;
            let removed =
                cate_foundation::WorkspaceStartupRegistry::prune_empty_directory(&config.runtime)?;
            println!("{}", serde_json::json!({ "removed": removed }));
        }
        Command::Inspect {
            root,
            data_root,
            workspace_overlap,
            workspace_stop,
        } => {
            if workspace_overlap {
                return report_workspace_overlap(root, data_root);
            }
            if workspace_stop {
                return report_workspace_stop(root, data_root);
            }
            let config = cate_engine::EngineConfig::new(&root, &data_root)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "version": cate_protocol::VersionInfo::default(),
                    "workspace": config.runtime.workspace().to_str(),
                    "data_root": config.data.root.to_str(),
                    "runtime_id": config.runtime.runtime_id(),
                    "runtime_directory": config.runtime.directory().to_str(),
                    "runtime_status_file": config.runtime.status_file().to_str(),
                    "native_paths": {
                        "workspace": native_path(config.runtime.workspace()),
                        "data_root": native_path(&config.data.root),
                        "runtime_directory": native_path(config.runtime.directory()),
                        "runtime_status_file": native_path(&config.runtime.status_file()),
                    },
                    "runtime_started": false,
                }))?
            );
        }
        Command::Serve {
            root,
            data_root,
            idle_timeout_seconds,
            new_session,
            installed_build_lease,
            resume_stopped,
            options,
        } => serve(
            root,
            data_root,
            idle_timeout_seconds,
            new_session,
            installed_build_lease,
            resume_stopped,
            *options,
        )?,
        Command::Bridge {
            root,
            data_root,
            install_root,
            build,
            release_key,
            existing_only,
            resume_stopped,
            idle_timeout_seconds,
        } => bridge(
            root,
            data_root,
            install_root,
            build.zip(release_key),
            existing_only,
            resume_stopped
                .map(cate_model::EpochId::new)
                .transpose()
                .map_err(|_| "invalid stopped epoch")?,
            idle_timeout_seconds,
        )?,
        Command::InstallEngine {
            root,
            data_root,
            install_root,
            build,
            release_key,
        } => install_engine(root, data_root, install_root, build, release_key)?,
        Command::InstallBootstrap {
            install_root,
            build,
            release_key,
        } => {
            #[cfg(unix)]
            machine_install::install_bootstrap(
                &install_root,
                &build,
                &machine_install::release_key(&release_key)?,
            )?;
            #[cfg(not(unix))]
            {
                let _ = (install_root, build, release_key);
                return Err("machine bootstrap installation requires a Unix host".into());
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn report_workspace_overlap(
    root: PathBuf,
    data_root: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    use cate_protocol::machine_folders::{MachineOverlapReply, MachineWorkspaceOverlap};
    let config = cate_engine::EngineConfig::new(&root, &data_root)?;
    let overlap = cate_foundation::inspect_workspace_overlap(&config.runtime)?
        .map(|entry| {
            let requested = entry
                .requested
                .into_os_string()
                .into_string()
                .map_err(|_| "unsupported machine workspace path")?;
            let active = entry
                .active
                .into_os_string()
                .into_string()
                .map_err(|_| "unsupported active machine workspace path")?;
            let overlap = MachineWorkspaceOverlap { requested, active };
            if !overlap.valid_for(&overlap.requested) {
                return Err("invalid machine workspace overlap".into());
            }
            Ok::<_, Box<dyn std::error::Error>>(overlap)
        })
        .transpose()?;
    serde_json::to_writer(std::io::stdout().lock(), &MachineOverlapReply { overlap })?;
    Ok(())
}

#[cfg(not(unix))]
fn report_workspace_overlap(_: PathBuf, _: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    Err("machine workspace overlap inspection requires a Unix host".into())
}

#[cfg(unix)]
fn report_workspace_stop(
    root: PathBuf,
    data_root: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    use cate_protocol::machine_folders::{MachineStopReply, canonical_machine_path};
    let config = cate_engine::EngineConfig::new(&root, &data_root)?;
    let workspace = config
        .runtime
        .workspace()
        .to_str()
        .filter(|path| canonical_machine_path(path))
        .ok_or("unsupported machine workspace path")?;
    let stopped = cate_foundation::read_workspace_stop(&config.runtime)?.map(|record| record.epoch);
    serde_json::to_writer(
        std::io::stdout().lock(),
        &MachineStopReply {
            workspace: workspace.to_owned(),
            stopped,
        },
    )?;
    Ok(())
}

#[cfg(not(unix))]
fn report_workspace_stop(_: PathBuf, _: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    Err("machine workspace stop inspection requires a Unix host".into())
}

/// macOS lets a process open 256 files at first, fewer than the terminals,
/// watchers and connections of a large workspace take.
fn raise_open_files() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    const WANTED: u64 = 4096;
    let limit = getrlimit(Resource::Nofile);
    let wanted = limit.maximum.map_or(WANTED, |most| most.min(WANTED));
    if limit.current.is_some_and(|now| now < wanted) {
        let raised = Rlimit {
            current: Some(wanted),
            ..limit
        };
        if let Err(error) = setrlimit(Resource::Nofile, raised) {
            eprintln!("cate-engine: the open file limit stays low: {error}");
        }
    }
}

#[cfg(unix)]
fn serve(
    root: PathBuf,
    data_root: PathBuf,
    idle_timeout_seconds: Option<u64>,
    new_session: bool,
    installed_build_lease: bool,
    resume_stopped: Option<String>,
    options: ServeOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{Read, Write};
    if installed_build_lease {
        rustix::io::fcntl_setfd(std::io::stdin(), rustix::io::FdFlags::CLOEXEC)?;
    }
    if new_session {
        cate_foundation::begin_detached_session()?;
    }
    let mut config = cate_engine::EngineConfig::new(&root, &data_root)?;
    if let Some(path) = options.github_credential_file.as_ref() {
        config = config.with_github_credential_file(path)?;
    }
    #[cfg(target_os = "macos")]
    if options.browser_passwords_default_keychain {
        config = config.with_browser_passwords(Box::new(
            cate_engine::browser_passwords::KeychainVault::default_keychain(
                cate_engine::browser_passwords::KEYCHAIN_SERVICE.into(),
            )?,
        ))?;
    }
    #[cfg(target_os = "macos")]
    if let Some(helper) = options.bonjour_helper.as_ref() {
        config = config.with_bonjour_helper(helper)?;
    } else if installed_build_lease
        && let Some(helper) = std::env::var_os(cate_foundation::INSTALLED_BONJOUR_HELPER_ENV)
    {
        // A desktop update can move the helper while this engine is starting.
        let _ = config.provision_bonjour_helper(std::path::Path::new(&helper));
    }
    let installed_skills = installed_build_lease
        .then(|| std::env::var_os(cate_foundation::INSTALLED_SKILL_ROOT_ENV))
        .flatten()
        .map(PathBuf::from);
    if let Some(root) = options
        .bundled_skills
        .as_ref()
        .or(installed_skills.as_ref())
    {
        config = config.with_bundled_skill_root(root)?;
    }
    let login_program = options.login_environment_program.clone();
    let agent_profiles = options
        .agent_profiles
        .as_ref()
        .map(|path| {
            const MAX_BYTES: u64 = 512 * 1024;
            if !std::fs::metadata(path)?.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "agent profile catalog must be a regular file",
                ));
            }
            let mut contents = Vec::new();
            std::fs::File::open(path)?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut contents)?;
            if contents.len() as u64 > MAX_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "agent profile catalog exceeds its byte limit",
                ));
            }
            serde_json::from_slice(&contents).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid agent profile catalog",
                )
            })
        })
        .transpose()?;
    let direct = options.direct.prepare()?;
    let profile = options.profile()?;
    raise_open_files();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            use tokio::signal::unix::{SignalKind, signal};
            // Install handlers before any resource startup so signals received
            // during restoration still request an ordered shutdown.
            let mut interrupt = signal(SignalKind::interrupt())?;
            let mut terminate = signal(SignalKind::terminate())?;
            let mut runtime = match (resume_stopped, profile) {
                (Some(approved), profile) => {
                    let epoch = cate_model::EpochId::new(approved).map_err(|_| "invalid stopped epoch")?;
                    config.start_local_terminals_resuming(profile, epoch).await?
                }
                (None, Some(profile)) => config.start_local_terminals_with_shell(profile).await?,
                (None, None) => config.start_local_terminals().await?,
            };
            if let Some(profiles) = agent_profiles {
                runtime.configure_agent_launches(profiles)?;
            } else {
                // The engine archive ships the `cate` hook bridge beside the engine.
                let bridge = std::env::current_exe()
                    .ok()
                    .and_then(|engine| Some(engine.parent()?.join("cate")));
                runtime.enable_agent_discovery(bridge)?;
            }
            runtime.continue_terminals();
            runtime.enable_model_rates();
            if let Some(program)=login_program {
                let sessions=runtime.terminal_sessions().expect("composed terminal owner");
                sessions.configure_startup_login(program.clone(),std::time::Duration::from_secs(8))?;
                let request=cate_engine::LoginCaptureRequest{epoch:runtime.endpoint().epoch().clone(),operation:1,environment_program:program,timeout:std::time::Duration::from_secs(8)};
                sessions.capture_login_environment(request).await?;
            }
            let direct_access = if let Some(host) = &direct {
                match host.configure(&mut runtime).await {
                    Ok(access) => Some(access),
                    Err(error) => {
                        runtime.serve(async {}).await?;
                        return Err(error);
                    }
                }
            } else {
                None
            };
            runtime.complete_explicit_start().await?;
            let supported: Vec<_> = runtime.panel_definitions().expect("composed panel registry").definitions().map(|definition|definition.kind).collect();
            let direct_address = runtime.direct_address();
            let mut readiness = serde_json::json!({
                "version": cate_protocol::VersionInfo::default(),
                "runtime_id": runtime.endpoint().paths().runtime_id(),
                "epoch": runtime.endpoint().epoch(),
                "socket": runtime.endpoint().paths().socket().to_str(),
                "socket_native": native_path(&runtime.endpoint().paths().socket()),
                "document_mutations": {"panel_kinds": supported, "requires_supported_document": true},
                "local_only": direct_address.is_none(),
            });
            if let Some(address) = direct_address {
                readiness["direct"] = serde_json::to_value(address)?;
            }
            let epoch = runtime.endpoint().epoch().clone();
            // runtime.json describes the live runtime to local tools (legacy
            // runtime status). It is advisory: a failed write does not stop
            // the runtime, and an ordered shutdown removes it.
            let status_file = runtime.endpoint().paths().status_file();
            let status = serde_json::json!({
                "runtime_id": runtime.endpoint().paths().runtime_id(),
                "root": runtime.endpoint().paths().workspace().to_str(),
                "pid": std::process::id(),
                "version": cate_protocol::VersionInfo::default(),
                "epoch": &epoch,
                "endpoints": {"local": runtime.endpoint().paths().socket().to_str()},
            });
            if let Err(error) = publish_status(&status_file, &status) {
                eprintln!("cate-engine: runtime status not published: {error}");
            }
            let announce = (|| -> std::io::Result<Option<runtime_log::RuntimeLog>> {
                // Like legacy, the log is advisory: a sink that cannot be
                // opened or written never blocks readiness.
                let log = if new_session {
                    let opened = runtime_log::RuntimeLog::open(
                        runtime.endpoint().paths().directory(),
                        runtime_log::Severity::Info,
                    )
                    .and_then(|mut log| {
                        log.record(
                            runtime_log::Severity::Info,
                            "runtime",
                            &format!("{} ready", epoch.as_str()),
                        )?;
                        Ok(log)
                    });
                    match opened {
                        Ok(log) => Some(log),
                        Err(error) => {
                            eprintln!("cate-engine: runtime log unavailable: {error}");
                            None
                        }
                    }
                } else {
                    None
                };
                if let Some((host, access)) = direct.as_ref().zip(direct_access.as_ref()) {
                    host.publish(access)?;
                }
                let mut stdout = std::io::stdout().lock();
                serde_json::to_writer(&mut stdout, &readiness)?;
                writeln!(stdout)?;
                stdout.flush()?;
                Ok(log)
            })();
            let log = match announce {
                Ok(log) => log,
                Err(error) => {
                    runtime.serve(async {}).await?;
                    return Err(error.into());
                }
            };
            let result = runtime
                .serve_with_idle(
                    async {
                        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
                    },
                    idle_timeout_seconds.map(std::time::Duration::from_secs),
                )
                .await;
            if let Err(error) = std::fs::remove_file(&status_file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("cate-engine: runtime status not removed: {error}");
            }
            if let Some(mut log) = log {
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
/// Write the private runtime status file, replacing one a previous runtime
/// left behind.
#[cfg(unix)]
fn publish_status(path: &std::path::Path, status: &serde_json::Value) -> std::io::Result<()> {
    let mut store = cate_foundation::JsonStore::<serde_json::Value>::new(path, 64 * 1024, |_| true)
        .map_err(std::io::Error::other)?;
    if store.load_strict().is_err() {
        std::fs::remove_file(path)?;
        store.load_strict().map_err(std::io::Error::other)?;
    }
    store.save(status).map_err(std::io::Error::other)
}

#[cfg(not(unix))]
fn serve(
    _: PathBuf,
    _: PathBuf,
    _: Option<u64>,
    _: bool,
    _: bool,
    _: Option<String>,
    _: ServeOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    Err("native local runtime serving is not implemented on this platform".into())
}

#[cfg(unix)]
mod stdio_bridge;
#[cfg(unix)]
fn bridge(
    root: PathBuf,
    data_root: PathBuf,
    install_root: Option<PathBuf>,
    selection: Option<(String, String)>,
    existing_only: bool,
    resume: Option<cate_model::EpochId>,
    idle: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let config = cate_engine::EngineConfig::new(&root, &data_root)?;
    if resume.is_some() && config.runtime.workspace() != root {
        return Err("workspace directory changed since explicit Start".into());
    }
    let executable = std::env::current_exe()?;
    let lease = if let Some(root) = install_root.as_deref().filter(|_| selection.is_none()) {
        config.runtime.external_data_directory(root)?;
        let build = cate_protocol::BuildInfo::default()
            .id
            .ok_or("installed bridge requires an identified engine")?;
        Some(cate_foundation::InstalledEngineUse::for_running_engine(
            root,
            &build,
            &executable,
        )?)
    } else {
        None
    };
    let idle = std::time::Duration::from_secs(idle);
    let mut launched = None;
    let result: Result<(), Box<dyn std::error::Error>> =
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let stream = if existing_only {
                    match cate_transport::connect_local(&config.runtime.socket()).await {
                        Ok(stream) => stream,
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::NotFound
                                    | std::io::ErrorKind::ConnectionRefused
                            ) =>
                        {
                            if let Some(stopped) =
                                cate_foundation::read_workspace_stop(&config.runtime)?
                            {
                                return Err(stopped.into());
                            }
                            return Err(MachineRuntimeMissing.into());
                        }
                        Err(error) => return Err(error.into()),
                    }
                } else if let Some((build, key)) = &selection {
                    connect_selected_bridge(
                        &config,
                        install_root
                            .as_deref()
                            .ok_or("selected bridge requires an installation root")?,
                        build,
                        &machine_install::release_key(key)?,
                        idle,
                        resume.as_ref(),
                        &mut launched,
                    )
                    .await?
                } else if let Some(lease) = &lease {
                    let mut command = lease.detached_runtime_command(&config.runtime, idle)?;
                    cate_transport::connect_or_launch_local(
                        &config.runtime.socket(),
                        &mut command,
                        &mut launched,
                    )
                    .await?
                } else {
                    cate_engine::connect_or_start_local(&config, &executable, &mut launched, idle)
                        .await?
                };
                stdio_bridge::forward(stream).await?;
                Ok(())
            });
    if let Some(mut child) = launched {
        child.try_wait()?;
    }
    result
}
#[cfg(not(unix))]
fn bridge(
    _: PathBuf,
    _: PathBuf,
    _: Option<PathBuf>,
    _: Option<(String, String)>,
    _: bool,
    _: Option<cate_model::EpochId>,
    _: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    Err("native stdio bridging is not implemented on this platform".into())
}

#[cfg(unix)]
async fn connect_selected_bridge(
    config: &cate_engine::EngineConfig,
    install_root: &Path,
    build: &str,
    key: &[u8; 44],
    idle: std::time::Duration,
    resume: Option<&cate_model::EpochId>,
    launched: &mut Option<std::process::Child>,
) -> Result<cate_transport::LocalClientStream, Box<dyn std::error::Error>> {
    use std::{io::ErrorKind, time::Duration};
    let endpoint = config.runtime.socket();
    config.runtime.external_data_directory(install_root)?;
    cate_foundation::check_local_runtime_configuration(&config.runtime, idle)?;
    match cate_transport::probe_local_runtime(
        &endpoint,
        tokio::time::Instant::now() + Duration::from_secs(5),
    )
    .await
    {
        Ok(()) if resume.is_none() => return Ok(cate_transport::connect_local(&endpoint).await?),
        Ok(()) => {
            return Err("workspace runtime is still available; explicit Start was refused".into());
        }
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) => {}
        Err(error) => return Err(error.into()),
    }
    if let Some(overlap) = active_workspace_overlap(&config.runtime)? {
        return Err(overlap.into());
    }
    match (
        cate_foundation::read_workspace_stop(&config.runtime)?,
        resume,
    ) {
        (Some(stopped), Some(expected)) if &stopped.epoch == expected => {}
        (Some(stopped), None) => return Err(stopped.into()),
        (None, None) => {}
        _ => return Err("workspace stop epoch changed".into()),
    }
    let target = cate_protocol::BuildInfo::default().target;
    let installed = match cate_foundation::InstalledEngine::open(install_root, key, build, &target)
    {
        Ok(installed) => installed,
        Err(cate_foundation::EngineInstallError::Io(error))
            if error.kind() == ErrorKind::NotFound
                && std::fs::symlink_metadata(install_root.join(build))
                    .is_err_and(|error| error.kind() == ErrorKind::NotFound) =>
        {
            return Err(MachineEngineMissing.into());
        }
        Err(error) => return Err(error.into()),
    };
    let (lease, _) = machine_install::verify_installed(&installed)?;
    let mut command = lease.detached_runtime_command(&config.runtime, idle)?;
    if let Some(epoch) = resume {
        command.args(["--resume-stopped", epoch.as_str()]);
    }
    match cate_transport::connect_or_launch_local(&endpoint, &mut command, launched).await {
        Ok(_)
            if resume.is_some()
                && cate_foundation::read_workspace_stop(&config.runtime)?.is_some() =>
        {
            Err("workspace runtime has not cleared the stop record".into())
        }
        Ok(stream) => Ok(stream),
        Err(error) => {
            if error.kind() == ErrorKind::TimedOut
                && let Ok(Some(overlap)) = active_workspace_overlap(&config.runtime)
            {
                return Err(overlap.into());
            }
            Err(error.into())
        }
    }
}

#[cfg(unix)]
fn active_workspace_overlap(
    paths: &cate_foundation::paths::WorkspacePaths,
) -> std::io::Result<Option<cate_foundation::WorkspaceOverlap>> {
    match cate_foundation::inspect_workspace_overlap(paths) {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        result => result,
    }
}

#[cfg(unix)]
fn install_engine(
    root: PathBuf,
    data_root: PathBuf,
    install_root: PathBuf,
    build: String,
    release_key: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let config = cate_engine::EngineConfig::new(&root, &data_root)?;
    machine_install::install(
        &config,
        &install_root,
        &build,
        &machine_install::release_key(&release_key)?,
    )
}

#[cfg(not(unix))]
fn install_engine(
    _: PathBuf,
    _: PathBuf,
    _: PathBuf,
    _: String,
    _: String,
) -> Result<(), Box<dyn std::error::Error>> {
    Err("native machine engine installation is not implemented on this platform".into())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            #[cfg(unix)]
            if error.is::<MachineEngineMissing>() {
                return ExitCode::from(cate_protocol::MACHINE_ENGINE_MISSING_EXIT);
            }
            #[cfg(unix)]
            if error.is::<MachineRuntimeMissing>() {
                return ExitCode::from(cate_protocol::MACHINE_RUNTIME_MISSING_EXIT);
            }
            #[cfg(unix)]
            if error.is::<cate_foundation::WorkspaceStopped>() {
                eprintln!("cate-engine: {error}");
                return ExitCode::from(
                    cate_protocol::machine_folders::MACHINE_WORKSPACE_STOPPED_EXIT,
                );
            }
            #[cfg(unix)]
            if error.is::<cate_foundation::WorkspaceOverlap>() {
                eprintln!("cate-engine: {error}");
                return ExitCode::from(
                    cate_protocol::machine_folders::MACHINE_WORKSPACE_OVERLAP_EXIT,
                );
            }
            eprintln!("cate-engine: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct MachineEngineMissing;

#[cfg(unix)]
impl std::fmt::Display for MachineEngineMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("selected machine engine is absent")
    }
}

#[cfg(unix)]
impl std::error::Error for MachineEngineMissing {}

#[cfg(unix)]
#[derive(Debug)]
struct MachineRuntimeMissing;

#[cfg(unix)]
impl std::fmt::Display for MachineRuntimeMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("machine workspace runtime is absent")
    }
}

#[cfg(unix)]
impl std::error::Error for MachineRuntimeMissing {}
