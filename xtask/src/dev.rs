use crate::{Result, building, cargo, root};
use cate_foundation::{
    FileLockMode, JsonStore, PrivateFileLock, fill_random, local_runtime_command,
    machine_runtime_command,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_protocol::VersionInfo;
use rustix::process::{Pid, Signal, geteuid, kill_process};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    process::{Child, ChildStdin, Command},
    signal::unix::{SignalKind, signal},
    time::timeout,
};

#[cfg(target_os = "macos")]
pub(crate) mod native;
#[cfg(target_os = "macos")]
mod watch;

const MANIFEST_LIMIT: usize = 16 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const STOPPED: &[u8] = b"stopped\n";
/// The run ID of the persistent development profile. Its directory (data
/// root, project, settings and canvas state) survives restarts until
/// `cargo xtask clean --run 00000000` removes it. Fresh runs never use it.
const PROFILE_RUN: &str = "00000000";

#[derive(Serialize, Deserialize)]
struct Ready {
    version: VersionInfo,
    runtime_id: String,
    epoch: String,
    socket: PathBuf,
    local_only: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    format: u32,
    id: String,
    executable: PathBuf,
    paths: RunPaths,
    engine_pid: Option<u32>,
    ready: Option<Ready>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    desktop: Option<Desktop>,
    exit_success: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Desktop {
    pub(crate) executable: PathBuf,
    pid: Option<u32>,
    ready: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunPaths {
    workspace: PathBuf,
    data_root: PathBuf,
}

fn manifest(directory: &Path) -> Result<JsonStore<Run>> {
    Ok(JsonStore::new(
        &directory.join("run.json"),
        MANIFEST_LIMIT,
        |run: &Run| {
            run.format == 1
                && valid_id(&run.id)
                && run.executable.is_absolute()
                && run
                    .desktop
                    .as_ref()
                    .is_none_or(|desktop| desktop.executable.is_absolute())
        },
    )?)
}

pub(super) fn start() -> Result {
    build_and_start(false, false, false, false)
}

/// A native run: `profile` reuses the persistent development profile instead
/// of a fresh disposable run directory.
#[cfg(target_os = "macos")]
pub(super) fn start_native(watch: bool, trust: bool, profile: bool) -> Result {
    build_and_start(true, watch, trust, profile)
}

fn build_and_start(native: bool, _watch: bool, trust: bool, profile: bool) -> Result {
    #[cfg(target_os = "macos")]
    let sources = if _watch {
        Some(watch::Sources::new(&root().canonicalize()?)?)
    } else {
        None
    };
    let mut build = cargo();
    build.arg("build");
    let mut executables = if native {
        build.args(["--features", building::NATIVE_UI]);
        building::binaries(
            build,
            None,
            &["cate-engine", "cate-desktop", "cate-cli"],
            &["cate-engine", "cate-desktop", "cate"],
        )?
    } else {
        building::binaries(
            build,
            None,
            &["cate-engine", "cate-cli"],
            &["cate-engine", "cate"],
        )?
    };
    let engine = executables
        .remove("cate-engine")
        .ok_or("Cargo did not report an engine executable")?;
    let desktop = native
        .then(|| {
            executables
                .remove("cate-desktop")
                .ok_or("Cargo did not report a native desktop executable")
        })
        .transpose()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(supervise(
            engine,
            desktop,
            trust,
            profile,
            #[cfg(target_os = "macos")]
            sources,
        ))
}

async fn supervise(
    engine: PathBuf,
    desktop: Option<PathBuf>,
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] trust: bool,
    profile: bool,
    #[cfg(target_os = "macos")] sources: Option<watch::Sources>,
) -> Result {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let parent = dev_root(true)?;
    let (id, directory) = if profile {
        profile_run(&parent)?
    } else {
        new_run(&parent)?
    };
    let run_lock =
        PrivateFileLock::try_acquire(&directory.join("run.lock"), FileLockMode::Exclusive)?;
    if profile {
        reset_profile_run(&directory)?;
    }
    let project = directory.join("project");
    prepare_private_directory(&project)?;
    let workspace = WorkspacePaths::new(&project, &DataPaths::new(&directory)?)?;
    #[cfg(target_os = "macos")]
    let pdf_stage = desktop
        .as_ref()
        .map(|_| native::pdf_stage())
        .transpose()?
        .flatten();
    #[cfg(target_os = "macos")]
    let browser = match desktop {
        Some(_) => Some(crate::desktop_bundle::browser_host::build_for_development()?),
        None => None,
    };
    #[cfg(target_os = "macos")]
    let mut desktop_hash = desktop
        .as_deref()
        .filter(|_| sources.is_some())
        .map(desktop_hash)
        .transpose()?;
    #[cfg(target_os = "macos")]
    let desktop = desktop
        .map(|path| {
            native::prepare(&directory)?;
            native::stage(&directory, &path, browser.as_ref(), pdf_stage.as_deref())
        })
        .transpose()?;
    #[cfg(not(target_os = "macos"))]
    let desktop = desktop.map(|_| unreachable!("native launcher is macOS-only"));
    let stop_path = directory.join("stop.sock");
    let listener = UnixListener::bind(&stop_path)?;
    fs::set_permissions(&stop_path, fs::Permissions::from_mode(0o600))?;
    let log = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(directory.join("engine.stderr.log"))?;
    let mut command = local_runtime_command(&workspace, &engine, Duration::from_secs(3600))?;
    if desktop.is_some() {
        command.env_clear().current_dir(&directory);
        dev_shell(&directory, &mut command)?;
    }
    #[cfg(target_os = "macos")]
    if let Some(desktop) = &desktop {
        command
            .arg("--bonjour-helper")
            .arg(native::runtime_bonjour(&directory, desktop)?);
    }
    command.stdout(Stdio::piped()).stderr(log);
    // Settings, sharing and usage are this computer's: the app reaches them
    // through the computer's own daemon, beside the project's engine.
    let machine = desktop
        .as_ref()
        .map(|_| -> Result<_> {
            let mut machine = machine_runtime_command(&directory, &engine)?;
            machine.env_clear().current_dir(&directory);
            dev_shell(&directory, &mut machine)?;
            Ok(machine)
        })
        .transpose()?;

    let mut record = Run {
        format: 1,
        id,
        executable: engine,
        paths: RunPaths {
            workspace: workspace.workspace().to_owned(),
            data_root: directory.clone(),
        },
        engine_pid: None,
        ready: None,
        desktop,
        exit_success: None,
    };
    let mut store = manifest(&directory)?;
    store.load_strict()?;
    store.save(&record)?;
    eprintln!("Development run {}", record.id);
    let mut child = match Command::from(command).kill_on_drop(true).spawn() {
        Ok(child) => child,
        Err(error) => {
            record.exit_success = Some(false);
            store.save(&record)?;
            return Err(error.into());
        }
    };
    record.engine_pid = child.id();
    let mut output = child.stdout.take().expect("piped engine readiness");
    // Killed with the supervisor, however the run ends.
    let _machine = machine
        .map(|machine| Command::from(machine).kill_on_drop(true).spawn())
        .transpose()?;
    let mut desktop_child: Option<Child> = None;
    let mut desktop_pipe: Option<ChildStdin> = None;
    let work = async {
        store.save(&record)?;
        record.ready = Some(timeout(START_TIMEOUT, read_ready(&mut output, &workspace)).await??);
        store.save(&record)?;
        #[cfg(target_os = "macos")]
        start_desktop(
            &directory,
            &workspace,
            &mut record,
            &mut store,
            &mut desktop_child,
            &mut desktop_pipe,
            trust,
        )
        .await?;
        publish_ready(&record)?;

        #[cfg(target_os = "macos")]
        if let Some(sources) = sources.as_ref() {
            let alternate = directory.join("desktop-alternate");
            'watching: loop {
                let desktop = desktop_child.as_mut().expect("watched native desktop");
                let built = tokio::select! {
                    status = child.wait() => return Ok(("engine", status?)),
                    status = desktop.wait() => return Ok(("desktop", status?)),
                    built = sources.rebuild() => built,
                };
                let prepared = built.and_then(|path| {
                    let hash = self::desktop_hash(&path)?;
                    if desktop_hash.as_ref() == Some(&hash) {
                        return Ok(None);
                    }
                    let active = record.desktop.as_ref().expect("staged desktop");
                    let stage = if active.executable.starts_with(&alternate) {
                        &directory
                    } else {
                        &alternate
                    };
                    Ok(Some((
                        hash,
                        native::stage(stage, &path, browser.as_ref(), pdf_stage.as_deref())?,
                    )))
                });
                let (hash, replacement) = match prepared {
                    Ok(Some(candidate)) => candidate,
                    Ok(None) => continue,
                    Err(error) => {
                        eprintln!("Development desktop rebuild failed: {error}");
                        continue;
                    }
                };
                let control = desktop_pipe.as_mut().expect("owned desktop stdin");
                let mut waiting = false;
                loop {
                    let acknowledgement = tokio::select! {
                        status = child.wait() => return Ok(("engine", status?)),
                        reply = native::request_restart(desktop, control) => reply,
                    };
                    match acknowledgement {
                        Ok(true) => break,
                        Ok(false) => {
                            if !waiting {
                                eprintln!(
                                    "Development desktop restart is waiting for pending changes or an unsaved draft"
                                );
                                waiting = true;
                            }
                            tokio::select! {
                                status = child.wait() => return Ok(("engine", status?)),
                                status = desktop.wait() => return Ok(("desktop", status?)),
                                () = tokio::time::sleep(Duration::from_secs(2)) => {},
                            }
                        }
                        Err(error) => {
                            eprintln!("Development desktop restart was not confirmed: {error}");
                            continue 'watching;
                        }
                    }
                }
                eprintln!("Restarting the development desktop after flushing client state");
                drop(desktop_pipe.take());
                native::finish(desktop).await?;
                let mut previous = record.desktop.replace(replacement).expect("staged desktop");
                desktop_child = None;
                let restart = start_desktop(
                    &directory,
                    &workspace,
                    &mut record,
                    &mut store,
                    &mut desktop_child,
                    &mut desktop_pipe,
                    trust,
                )
                .await;
                if let Err(error) = restart {
                    drop(desktop_pipe.take());
                    if let Some(failed) = desktop_child.as_mut()
                        && let Err(error) = native::finish(failed).await
                    {
                        eprintln!(
                            "Development desktop candidate stopped after a failed launch: {error}"
                        );
                    }
                    eprintln!(
                        "Development desktop replacement failed to open. Restoring the previous desktop ({error})"
                    );
                    previous.pid = None;
                    previous.ready = false;
                    record.desktop = Some(previous);
                    desktop_child = None;
                    start_desktop(
                        &directory,
                        &workspace,
                        &mut record,
                        &mut store,
                        &mut desktop_child,
                        &mut desktop_pipe,
                        trust,
                    )
                    .await?;
                } else {
                    desktop_hash = Some(hash);
                }
                publish_ready(&record)?;
            }
        }
        if let Some(desktop) = desktop_child.as_mut() {
            tokio::select! {
                status = child.wait() => status.map(|status| ("engine", status)),
                status = desktop.wait() => status.map(|status| ("desktop", status)),
            }
        } else {
            child.wait().await.map(|status| ("engine", status))
        }
        .map_err(Box::<dyn std::error::Error>::from)
    };
    // Only the supervisor can act on the actual unreaped child.
    let (request, observed) = tokio::select! {
        biased;
        result = work => (None, result.and_then(|(name, status)| clean_status(name, status, false))),
        connection = accept_stop(&listener) => match connection {
            Ok(stream) => (Some(stream), Ok(())),
            Err(error) => (None, Err(error.into())),
        },
        _ = interrupt.recv() => (None, Ok(())),
        _ = terminate.recv() => (None, Ok(())),
    };
    drop(desktop_pipe.take());
    let desktop_exit = match desktop_child.as_mut() {
        #[cfg(target_os = "macos")]
        Some(child) => native::finish(child).await,
        _ => Ok(()),
    };
    let engine_exit = finish(&mut child)
        .await
        .and_then(|(status, forced)| clean_status("engine", status, forced));
    let result = observed.and(desktop_exit).and(engine_exit);
    record.exit_success = Some(result.is_ok());
    store.save(&record)?;
    drop(listener);
    fs::remove_file(&stop_path)?;
    drop(run_lock);
    if let Some(mut stream) = request {
        let reply = if result.is_ok() { STOPPED } else { b"failed\n" };
        // A disconnected client does not change the verified run outcome.
        let _ = timeout(Duration::from_secs(1), stream.write_all(reply)).await;
    }
    result
}

/// The shell a native development run gives its terminals, as the desktop
/// launcher does for an installed runtime, but with a private empty home
/// inside the run so no account configuration is read or changed. The empty
/// `.zshrc` keeps zsh from opening its new-user setup.
///
/// `CATE_DEV_REAL_HOME=1` gives the terminals this account's home instead, to
/// work in the run with the tools and logins installed there.
fn dev_shell(directory: &Path, command: &mut std::process::Command) -> Result {
    let program = ["/bin/zsh", "/bin/bash", "/bin/sh"]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_file())
        .ok_or("no system shell for the development run")?;
    let real = std::env::var_os("CATE_DEV_REAL_HOME").is_some_and(|value| value == "1");
    let home = if real {
        // The login shell reads these, and agents find their logins by them.
        for name in ["USER", "LOGNAME"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        std::env::home_dir().ok_or("this account has no home directory")?
    } else {
        let home = directory.join("home");
        prepare_private_directory(&home)?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(home.join(".zshrc"))?;
        home
    };
    command
        .arg("--shell")
        .arg(program)
        .arg("--shell-home")
        .arg(&home);
    let dumper = Path::new("/usr/bin/env");
    if dumper.is_file() {
        command.arg("--login-environment-program").arg(dumper);
    }
    Ok(())
}

fn publish_ready(record: &Run) -> Result {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, record)?;
    writeln!(stdout)?;
    stdout.flush()?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn desktop_hash(path: &Path) -> Result<[u8; 32]> {
    let (_, hash) = cate_foundation::sha256_reader(fs::File::open(path)?)?;
    Ok(hash)
}

#[cfg(target_os = "macos")]
async fn start_desktop(
    directory: &Path,
    workspace: &WorkspacePaths,
    record: &mut Run,
    store: &mut JsonStore<Run>,
    child: &mut Option<Child>,
    pipe: &mut Option<ChildStdin>,
    trust: bool,
) -> Result {
    if let Some(desktop) = record.desktop.as_mut() {
        let mut launched = native::launch(directory, workspace, desktop, trust)?;
        // Child::wait closes its own stdin before waiting. Keep the pipe
        // until the supervisor intentionally withdraws the desktop.
        *pipe = launched.stdin.take();
        desktop.pid = launched.id();
        *child = Some(launched);
        store.save(record)?;
        native::ready(child.as_mut().expect("owned native desktop")).await?;
        record.desktop.as_mut().expect("staged desktop").ready = true;
        store.save(record)?;
    }
    Ok(())
}

fn clean_status(name: &str, status: ExitStatus, forced: bool) -> Result {
    if status.success() && !forced {
        Ok(())
    } else {
        Err(format!("development {name} exited with {status}").into())
    }
}

async fn accept_stop(listener: &UnixListener) -> io::Result<UnixStream> {
    loop {
        let (stream, _) = listener.accept().await?;
        if stream
            .peer_cred()
            .is_ok_and(|cred| cred.uid() == geteuid().as_raw())
        {
            return Ok(stream);
        }
    }
}

async fn read_ready(
    output: &mut (impl AsyncRead + Unpin),
    workspace: &WorkspacePaths,
) -> Result<Ready> {
    let mut line = Vec::new();
    BufReader::new(output.take((MANIFEST_LIMIT + 1) as u64))
        .read_until(b'\n', &mut line)
        .await?;
    if line.len() > MANIFEST_LIMIT || !line.ends_with(b"\n") {
        return Err("engine did not announce bounded readiness".into());
    }
    let ready: Ready = serde_json::from_slice(&line)?;
    let mut expected = VersionInfo::default();
    if let Some(build) = &mut expected.build {
        build.id = None;
    }
    if !ready.local_only
        || ready.version != expected
        || ready.epoch.is_empty()
        || ready.runtime_id != workspace.runtime_id()
        || ready.socket != workspace.socket()
    {
        return Err("engine readiness does not match this development run".into());
    }
    Ok(ready)
}

async fn finish(child: &mut Child) -> Result<(ExitStatus, bool)> {
    if let Some(status) = child.try_wait()? {
        return Ok((status, false));
    }
    let id = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw)
        .ok_or("missing owned development child")?;
    // An unreaped child retains its PID even if it exits between try_wait and kill.
    if let Err(error) = kill_process(id, Signal::TERM)
        && error != rustix::io::Errno::SRCH
    {
        return Err(error.into());
    }
    match timeout(STOP_TIMEOUT, child.wait()).await {
        Ok(status) => Ok((status?, false)),
        Err(_) => {
            child.kill().await?;
            Ok((child.wait().await?, true))
        }
    }
}

fn new_run(parent: &Path) -> Result<(String, PathBuf)> {
    loop {
        let mut bytes = [0; 4];
        fill_random(&mut bytes)?;
        let id = format!("{:08x}", u32::from_be_bytes(bytes));
        if id == PROFILE_RUN {
            continue;
        }
        let directory = parent.join(&id);
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => return Ok((id, directory)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

/// The persistent profile's directory, created on first use.
fn profile_run(parent: &Path) -> Result<(String, PathBuf)> {
    let directory = parent.join(PROFILE_RUN);
    match DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(&directory)?;
            if !metadata.is_dir()
                || metadata.uid() != geteuid().as_raw()
                || metadata.mode() & 0o777 != 0o700
            {
                return Err("the development profile must be an owner-private directory".into());
            }
        }
        Err(error) => return Err(error.into()),
    }
    Ok((PROFILE_RUN.to_owned(), directory))
}

/// Removes what only one run of the profile owns: its stop socket, engine
/// log and run record. The data root, project and logs of the desktop stay.
fn reset_profile_run(directory: &Path) -> Result {
    for transient in ["stop.sock", "engine.stderr.log", "run.json"] {
        match fs::remove_file(directory.join(transient)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    id.len() == 8
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn dev_root(create: bool) -> Result<PathBuf> {
    let target = root().canonicalize()?.join("target");
    let dev = target.join("dev");
    for path in [&target, &dev] {
        if create {
            match DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir()
            || metadata.uid() != geteuid().as_raw()
            || metadata.mode() & 0o022 != 0
        {
            return Err("development root must be an owner-controlled directory".into());
        }
    }
    Ok(dev)
}

fn existing_run(args: &[String]) -> Result<(&str, PathBuf)> {
    let [flag, id] = args else {
        return Err("expected --run <id>".into());
    };
    if flag != "--run" || !valid_id(id) {
        return Err("expected an eight-digit hexadecimal run ID".into());
    }
    let directory = dev_root(false)?.join(id);
    let metadata = fs::symlink_metadata(&directory)?;
    if !metadata.is_dir()
        || metadata.uid() != geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o700
    {
        return Err("development run directory must be owner-private".into());
    }
    Ok((id, directory))
}

pub(super) fn stop(args: &[String]) -> Result {
    let (_, directory) = existing_run(args)?;
    let path = directory.join("stop.sock");
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.file_type().is_socket()
        || metadata.uid() != geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o600
    {
        return Err("development control socket must be owner-private".into());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let stream = UnixStream::connect(path).await?;
            if stream.peer_cred()?.uid() != geteuid().as_raw() {
                return Err("development control peer has a different owner".into());
            }
            let mut reply = Vec::new();
            timeout(
                STOP_TIMEOUT + Duration::from_secs(10),
                stream
                    .take((STOPPED.len() + 1) as u64)
                    .read_to_end(&mut reply),
            )
            .await??;
            if reply != STOPPED {
                return Err("development processes did not stop cleanly".into());
            }
            Ok(())
        })
}

pub(super) fn clean(args: &[String]) -> Result {
    let (id, directory) = existing_run(args)?;
    let _lock =
        PrivateFileLock::try_existing(&directory.join("run.lock"), FileLockMode::Exclusive)?;
    let record = manifest(&directory)?
        .load_strict()?
        .ok_or("development run manifest missing")?;
    if record.id != id || record.exit_success != Some(true) {
        return Err("clean development process exit has not been verified".into());
    }
    fs::remove_dir_all(directory)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_profile_run_keeps_its_data_and_drops_only_one_run_state() {
        let fixture = cate_test_support::TestRun::new().unwrap();
        let parent = fixture.root();
        let (id, directory) = profile_run(parent).unwrap();
        assert_eq!(id, PROFILE_RUN);
        assert!(valid_id(&id));
        let state = directory.join("workspaces/ui-state.json");
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(&state, "{}").unwrap();
        for transient in ["stop.sock", "engine.stderr.log", "run.json"] {
            fs::write(directory.join(transient), "previous run").unwrap();
        }
        reset_profile_run(&directory).unwrap();
        let (_, again) = profile_run(parent).unwrap();
        assert_eq!(again, directory);
        assert!(state.is_file());
        for transient in ["stop.sock", "engine.stderr.log", "run.json"] {
            assert!(!directory.join(transient).exists(), "{transient}");
        }
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(profile_run(parent).is_err());
    }
}
