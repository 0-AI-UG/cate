//! Dev-only isolated fixtures. Does not link engine, browser or desktop implementations.
#[cfg(unix)]
mod git;
#[cfg(unix)]
pub use git::commit_all;
mod process;
pub use process::FixtureProcess;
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

impl Drop for TestRun {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
