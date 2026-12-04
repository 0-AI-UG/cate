//! Legacy socket-lock takeover. A previous runtime that still holds its
//! activity lease after the stop deadline, and whose endpoint no longer
//! answers, is stuck in its shutdown: it serves nobody but keeps the
//! workspace. Like legacy, it is killed and the workspace taken over. The
//! released lease, never the PID, proves that the previous owner exited.

use cate_foundation::paths::WorkspacePaths;
use cate_protocol::VersionInfo;
use cate_transport::NegotiatedConnection;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use std::{
    io,
    process::Command,
    thread,
    time::{Duration, Instant},
};

/// Every runtime keeps a five-second stop deadline; allow a little more.
const OWNER_EXIT: Duration = Duration::from_secs(6);
const KILLED_EXIT: Duration = Duration::from_secs(2);
const PROBE: Duration = Duration::from_secs(1);

/// Run `recover` (stale endpoint removal under the registry guard) and, while
/// a live previous runtime holds the lease, wait for it and then kill it.
pub(super) fn recover_from_stuck_owner(
    paths: &WorkspacePaths,
    mut recover: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let held = match recover() {
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => error,
        other => return other,
    };
    let Some(pid) = previous_runtime(paths) else {
        return Err(held);
    };
    if answers(paths) {
        return Err(held);
    }
    let deadline = Instant::now() + OWNER_EXIT;
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
        match recover() {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
            other => return other,
        }
    }
    if answers(paths) || kill_process(pid, Signal::KILL).is_err() {
        return Err(held);
    }
    eprintln!(
        "cate-engine: killed previous runtime {} stuck in its shutdown",
        pid.as_raw_nonzero()
    );
    let deadline = Instant::now() + KILLED_EXIT;
    loop {
        thread::sleep(Duration::from_millis(20));
        match recover() {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse && Instant::now() < deadline => {
            }
            other => return other,
        }
    }
}

/// The live runtime process named by this workspace's runtime.json. A PID
/// reused by another program is left alone.
fn previous_runtime(paths: &WorkspacePaths) -> Option<Pid> {
    let status: serde_json::Value =
        serde_json::from_slice(&std::fs::read(paths.status_file()).ok()?).ok()?;
    let raw = i32::try_from(status.get("pid")?.as_u64()?).ok()?;
    if u32::try_from(raw).ok()? == std::process::id() {
        return None;
    }
    let pid = Pid::from_raw(raw)?;
    test_kill_process(pid).ok()?;
    let command = Command::new("/bin/ps")
        .args(["-p", &raw.to_string(), "-o", "comm="])
        .output()
        .ok()?;
    let command = String::from_utf8_lossy(&command.stdout);
    let name = std::path::Path::new(command.trim()).file_name()?;
    name.to_str()?.starts_with("cate-engine").then_some(pid)
}

/// Whether the endpoint completes a protocol handshake within the probe
/// deadline. A stopped owner's socket accepts into its backlog but never
/// answers.
fn answers(paths: &WorkspacePaths) -> bool {
    let socket = paths.socket();
    thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()?;
                runtime.block_on(async {
                    let deadline = tokio::time::Instant::now() + PROBE;
                    let stream =
                        tokio::time::timeout_at(deadline, cate_transport::connect_local(&socket))
                            .await
                            .ok()?
                            .ok()?;
                    NegotiatedConnection::connect(stream, VersionInfo::default(), deadline)
                        .await
                        .ok()
                        .map(drop)
                })
            })
            .join()
            .ok()
            .flatten()
            .is_some()
    })
}
