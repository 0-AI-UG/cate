//! Dev-only isolated fixtures. Does not link engine, browser or desktop implementations.
#[cfg(unix)]
mod daemon;
#[cfg(unix)]
pub use daemon::{FixtureDaemon, ListedRuntime, add_to_daemon, daemon_with_folder};
#[cfg(unix)]
mod git;
#[cfg(unix)]
pub use git::commit_all;
mod agent_code;
pub use agent_code::{AgentCode, HOOK_FUNCTION, hook_script, prompt_context, report, say_hello};
mod process;
pub use process::FixtureProcess;
#[cfg(unix)]
mod github;
#[cfg(unix)]
pub use github::GitHubStandIn;
#[cfg(unix)]
mod ssh;
#[cfg(unix)]
pub use ssh::{PrivateSsh, private_ssh};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
static NEXT: AtomicU64 = AtomicU64::new(0);

pub struct TestRun {
    root: PathBuf,
}

impl TestRun {
    pub fn new() -> io::Result<Self> {
        Self::new_in(&std::env::temp_dir())
    }

    /// Caller-selected fixture base, for native endpoints with short path limits.
    pub fn new_in(base: &Path) -> io::Result<Self> {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let root = base.join(format!(
            "cate-{:x}-{time:x}-{:x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&root)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&root)?;
        Ok(Self { root })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// Runtimes a test had started for data in this fixture, or from the engines
/// installed in it. They live on without the test, and nothing owns their
/// process.
#[cfg(unix)]
fn end_started_runtimes(root: &Path) {
    use std::{process::Command, thread::sleep, time::Duration};

    let Some(name) = root.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    // Only a program inside this folder, or one serving data inside it. No
    // other fixture has the name.
    let programs = format!("(^[^ ]*/{name}/engines/| serve .*--data-root [^ ]*/{name}/)");
    let found = |tool: &str, signal: &[&str]| {
        Command::new(tool)
            .args(signal)
            .args(["-f", &programs])
            .output()
            .is_ok_and(|output| output.status.success())
    };
    if !found("/usr/bin/pkill", &["-TERM"]) {
        return;
    }
    for _ in 0..40 {
        sleep(Duration::from_millis(50));
        if !found("/usr/bin/pgrep", &[]) {
            return;
        }
    }
    found("/usr/bin/pkill", &["-KILL"]);
}

impl Drop for TestRun {
    fn drop(&mut self) {
        #[cfg(unix)]
        end_started_runtimes(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink, process::Command};

    #[test]
    fn a_fixture_ends_only_the_runtimes_of_its_own_engines() {
        let start = |run: &TestRun| {
            let engine = run.root().join("engines/fixture/cate-engine");
            fs::create_dir_all(engine.parent().unwrap()).unwrap();
            symlink("/bin/sleep", &engine).unwrap();
            Command::new(engine).arg("60").spawn().unwrap()
        };
        let (ended, other) = (TestRun::new().unwrap(), TestRun::new().unwrap());
        let (mut left, mut kept) = (start(&ended), start(&other));
        drop(ended);
        let gone = left.try_wait().unwrap().is_some();
        let alive = kept.try_wait().unwrap().is_none();
        for child in [&mut left, &mut kept] {
            let _ = child.kill();
            child.wait().unwrap();
        }
        assert!(gone && alive);
    }
}
