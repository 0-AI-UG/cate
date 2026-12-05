//! `cate serve [<path>] [--connect] [--json]` (legacy `cli/serve.ts`): reach
//! the runtime of a workspace on this machine through the `cate-engine`
//! installed beside this `cate`, starting it when nothing answers.
//!
//! Sharing it from here is not available yet: native invitations are issued
//! for a guest's device key by an admitted device session, which this
//! command does not have. After reaching the runtime it says so and fails.
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

/// Legacy EXIT_ENV: the installation or environment is missing.
const EXIT_ENVIRONMENT: u8 = 3;
/// Time for the bridge to start a runtime and negotiate.
const READY: Duration = Duration::from_secs(30);

pub(super) fn command() -> clap::Command {
    use clap::{Arg, ArgAction};
    clap::Command::new("serve")
        .about("Serve a workspace to paired devices and print a pairing code")
        .arg(
            Arg::new("root")
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("The workspace folder (default: the current directory)"),
        )
        .arg(
            Arg::new("connect")
                .long("connect")
                .action(ArgAction::SetTrue)
                .help("Serve through Cate Connect instead of the same network only"),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print the pairing details as one JSON line instead of a QR code"),
        )
}

pub(super) fn run(args: &clap::ArgMatches) -> ExitCode {
    if std::env::var_os("CATE_TOKEN").is_some() || std::env::var_os("CATE_SOCKET").is_some() {
        eprintln!(
            "cate serve cannot share the host from a Cate terminal; share the workspace from the app instead"
        );
        return ExitCode::FAILURE;
    }
    let written = args
        .get_one::<PathBuf>("root")
        .cloned()
        .unwrap_or_else(|| PathBuf::from("."));
    let root = match std::env::current_dir() {
        Ok(cwd) => cwd.join(written),
        Err(error) => {
            eprintln!("cate serve: {error}");
            return ExitCode::FAILURE;
        }
    };
    let engine = match std::env::current_exe() {
        Ok(exe) => exe.with_file_name("cate-engine"),
        Err(error) => {
            eprintln!("cate serve: {error}");
            return ExitCode::from(EXIT_ENVIRONMENT);
        }
    };
    if !engine.is_file() {
        eprintln!(
            "cate serve: the Cate runtime is not installed next to this cate ({} is missing)",
            engine.display()
        );
        return ExitCode::from(EXIT_ENVIRONMENT);
    }
    let data_root = match data_root() {
        Ok(root) => root,
        Err(problem) => {
            eprintln!("cate serve: {problem}");
            return ExitCode::from(EXIT_ENVIRONMENT);
        }
    };
    if let Err(problem) = reach_runtime(&engine, &root, &data_root) {
        eprintln!("cate serve: {problem}");
        return ExitCode::FAILURE;
    }
    eprintln!(
        "cate serve: the runtime for {} is running, but sharing from the command line is not available yet; share the workspace from Cate instead",
        root.display()
    );
    ExitCode::FAILURE
}

/// The device data root the packaged desktop uses, or the injected one.
fn data_root() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("CATE_DESKTOP_DATA_ROOT") {
        let root = PathBuf::from(root);
        return if root.is_absolute() {
            Ok(root)
        } else {
            Err("CATE_DESKTOP_DATA_ROOT must be absolute".into())
        };
    }
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if home.is_absolute() => Ok(home.join(".cate/native")),
        _ => Err("HOME must be an absolute directory".into()),
    }
}

/// Runs `cate-engine bridge` on one end of a socket pair and negotiates
/// over the other: the workspace runtime answers, started if it was not.
fn reach_runtime(engine: &Path, root: &Path, data_root: &Path) -> Result<(), String> {
    use std::os::unix::{fs::DirBuilderExt, net::UnixStream};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data_root)
        .map_err(|error| format!("creating {}: {error}", data_root.display()))?;
    let (ours, theirs) = UnixStream::pair().map_err(|error| error.to_string())?;
    let stdout = theirs.try_clone().map_err(|error| error.to_string())?;
    let mut child = Command::new(engine)
        .arg("bridge")
        .arg(root)
        .arg("--data-root")
        .arg(data_root)
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
        .stdout(Stdio::from(std::os::fd::OwnedFd::from(stdout)))
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("starting {}: {error}", engine.display()))?;
    let negotiated = negotiate(ours);
    let diagnostics = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
        let mut text = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut text);
        }
        text.lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().trim_start_matches("cate-engine: ").to_owned())
    };
    match negotiated {
        Ok(()) => {
            // Closing our end ends the bridge; the runtime keeps running for
            // its idle grace.
            let _ = child.wait();
            Ok(())
        }
        Err(error) => Err(diagnostics(&mut child)
            .unwrap_or_else(|| format!("the runtime bridge ended ({error})"))),
    }
}

fn negotiate(stream: std::os::unix::net::UnixStream) -> std::io::Result<()> {
    stream.set_nonblocking(true)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let stream = tokio::net::UnixStream::from_std(stream)?;
            cate_transport::NegotiatedConnection::connect(
                stream,
                cate_protocol::VersionInfo::default(),
                tokio::time::Instant::now() + READY,
            )
            .await
            .map(drop)
        })
}
