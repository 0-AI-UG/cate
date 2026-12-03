use crate::{Result, building, cargo, root};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, Command},
    sync::Notify,
    time::timeout,
};

const QUIET: Duration = Duration::from_millis(350);
const MAX_ARTIFACT_BYTES: u64 = 4 * 1024 * 1024;
const DESKTOP_CRATES: &[&str] = &[
    "cate-client",
    "cate-desktop",
    "cate-foundation",
    "cate-model",
    "cate-protocol",
    "cate-transport",
];
const DIRECTORIES: &[&str] = &[".cargo", "assets", "config", "third_party"];
const ROOT_FILES: &[&str] = &["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"];

pub(super) struct Sources {
    changed: Arc<Notify>,
    _watcher: RecommendedWatcher,
}

impl Sources {
    pub(super) fn new(checkout: &Path) -> Result<Self> {
        let changed = Arc::new(Notify::new());
        let wake = Arc::clone(&changed);
        let root = checkout.to_owned();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<Event>| match result {
                Ok(event)
                    if event.need_rescan()
                        || (!event.kind.is_access()
                            && event.paths.iter().any(|path| is_source(&root, path))) =>
                {
                    wake.notify_one();
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!("Development source watch reported an error: {error}");
                    wake.notify_one();
                }
            })?;
        let mut paths = watcher.paths_mut();
        paths.add(checkout, RecursiveMode::NonRecursive)?;
        for directory in DIRECTORIES {
            paths.add(&checkout.join(directory), RecursiveMode::Recursive)?;
        }
        // Watching the parent catches atomic source replacement and directory moves.
        paths.add(&checkout.join("crates"), RecursiveMode::Recursive)?;
        paths.commit()?;
        Ok(Self {
            changed,
            _watcher: watcher,
        })
    }

    async fn changed(&self) {
        self.changed.notified().await;
        while timeout(QUIET, self.changed.notified()).await.is_ok() {}
    }

    pub(super) async fn rebuild(&self) -> Result<PathBuf> {
        self.changed().await;
        desktop_binary().await
    }
}

fn is_source(root: &Path, path: &Path) -> bool {
    let Ok(path) = path.strip_prefix(root) else {
        return false;
    };
    if let Ok(path) = path.strip_prefix("crates") {
        return path.as_os_str().is_empty()
            || DESKTOP_CRATES.iter().any(|name| path.starts_with(name));
    }
    DIRECTORIES.iter().any(|name| path.starts_with(name))
        || ROOT_FILES.iter().any(|name| path == Path::new(name))
}

async fn desktop_binary() -> Result<PathBuf> {
    let mut build = Command::from(cargo());
    build
        .current_dir(root())
        .args([
            "build",
            "--locked",
            "--package",
            "cate-desktop",
            "--bin",
            "cate-desktop",
            "--features",
            building::NATIVE_UI,
            "--message-format=json-render-diagnostics",
        ])
        .env_remove("CATE_BUILD_ID")
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    eprintln!("+ {build:?}");
    let mut build = BuildProcess(build.spawn()?);
    let mut stdout = BufReader::new(build.0.stdout.take().expect("piped Cargo artifacts"));
    let mut artifacts = BTreeMap::new();
    let mut line = Vec::new();
    while (&mut stdout)
        .take(MAX_ARTIFACT_BYTES)
        .read_until(b'\n', &mut line)
        .await?
        > 0
    {
        let record = line
            .strip_suffix(b"\n")
            .ok_or("unbounded Cargo artifact output")?;
        building::observe_cargo_artifact(record, |message| {
            building::record_executable(&message, "bin", &["cate-desktop"], &mut artifacts)
        })?;
        line.clear();
    }
    let status = build.0.wait().await?;
    if !status.success() {
        return Err(format!("desktop build failed ({status})").into());
    }
    artifacts
        .remove("cate-desktop")
        .filter(|path| path.is_absolute() && path.is_file())
        .ok_or_else(|| "Cargo did not report a native desktop executable".into())
}

struct BuildProcess(Child);

impl Drop for BuildProcess {
    fn drop(&mut self) {
        // If cancellation precedes wait, the unreaped Cargo group leader still
        // owns its ID. Stop its compiler children as well as Cargo.
        if let Some(group) = self
            .0
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw)
        {
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn native_watch_coalesces_desktop_changes_and_ignores_run_output() {
        let fixture = cate_test_support::TestRun::new().unwrap();
        let checkout = fixture.root().canonicalize().unwrap();
        for directory in DIRECTORIES.iter().copied().chain([
            "crates/cate-engine",
            "crates/cate-desktop",
            "target/dev",
        ]) {
            fs::create_dir_all(checkout.join(directory)).unwrap();
        }
        let source = checkout.join("crates/cate-desktop/main.rs");
        fs::write(&source, "initial").unwrap();
        let watch = Sources::new(&checkout).unwrap();
        // FSEvents can publish watch-root events while opening the stream.
        let _ = timeout(QUIET * 3, watch.changed()).await;
        fs::write(checkout.join("crates/cate-engine/main.rs"), "engine").unwrap();
        fs::write(checkout.join("target/dev/run.json"), "run").unwrap();
        assert!(timeout(QUIET * 3, watch.changed.notified()).await.is_err());

        let replacement = checkout.join("crates/cate-desktop/main.rs.tmp");
        fs::write(&replacement, "replacement").unwrap();
        fs::rename(replacement, source).unwrap();
        timeout(Duration::from_secs(5), watch.changed())
            .await
            .unwrap();
        assert!(timeout(QUIET * 3, watch.changed.notified()).await.is_err());
    }
}
