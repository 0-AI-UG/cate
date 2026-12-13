use super::{
    Action, INSTALLED, Installation, Phase, Pins, Placement, Result,
    feed::{AppVersions, VerifiedFeed},
};
use crate::{open_archive_directory, paths::DataPaths};
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::timeout,
};

const EXECUTABLE: &str = "Contents/MacOS/cate-desktop";
const READY: &[u8; 15] = b"CATE-APP-READY\n";
const START_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

/// Optional startup paths supplied by the running desktop for both relaunches.
#[derive(Default)]
pub struct DesktopLaunchProfile {
    pub bundled_engine: Option<PathBuf>,
    pub legacy_assets: Option<PathBuf>,
    pub engine_archive_cache: Option<PathBuf>,
    pub ssh: Option<PathBuf>,
    pub ssh_prompt_root: Option<PathBuf>,
    pub ssh_release_catalog: Option<PathBuf>,
}

impl DesktopLaunchProfile {
    fn paths(&self) -> impl Iterator<Item = (&'static str, &Path)> {
        [
            (
                "CATE_DESKTOP_BUNDLED_ENGINE",
                self.bundled_engine.as_deref(),
            ),
            ("CATE_DESKTOP_LEGACY_ASSETS", self.legacy_assets.as_deref()),
            (
                "CATE_DESKTOP_ENGINE_ARCHIVE_CACHE",
                self.engine_archive_cache.as_deref(),
            ),
            ("CATE_DESKTOP_SSH", self.ssh.as_deref()),
            (
                "CATE_DESKTOP_SSH_PROMPT_ROOT",
                self.ssh_prompt_root.as_deref(),
            ),
            (
                "CATE_DESKTOP_SSH_RELEASE_CATALOG",
                self.ssh_release_catalog.as_deref(),
            ),
        ]
        .into_iter()
        .filter_map(|(key, path)| path.map(|path| (key, path)))
    }

    fn validate(&self) -> io::Result<()> {
        if self.legacy_assets.is_some() && self.bundled_engine.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "legacy assets require a bundled engine path",
            ));
        }
        for (key, path) in self.paths() {
            DataPaths::new(path)
                .map_err(|error| io::Error::new(error.kind(), format!("{key}: {error}")))?;
        }
        Ok(())
    }
}

struct DevicePaths<'a> {
    data: &'a Path,
    engines: &'a Path,
    release_key: &'a Path,
    profile: &'a DesktopLaunchProfile,
}

impl DevicePaths<'_> {
    fn validate(&self) -> Result {
        self.profile.validate()?;
        for directory in [self.data, self.engines] {
            open_archive_directory(directory).map_err(|error| error.to_string())?;
            if directory.canonicalize()? != directory {
                return Err("app activation requires canonical device and engine roots".into());
            }
        }
        if self.release_key.canonicalize()? != self.release_key
            || !fs::symlink_metadata(self.release_key)?.is_file()
        {
            return Err("app activation requires a canonical release public key file".into());
        }
        Ok(())
    }

    fn command(&self, installation: &Path) -> Command {
        let mut command = Command::new(installation.join(INSTALLED).join(EXECUTABLE));
        command
            .env_clear()
            .env("CATE_DESKTOP_DATA_ROOT", self.data)
            .env("CATE_DESKTOP_ENGINE_ROOT", self.engines)
            .env("CATE_DESKTOP_RELEASE_KEY", self.release_key)
            .envs(self.profile.paths())
            .current_dir(installation)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }
}

/// Result of a completed activation transaction or its verified recovery.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activation {
    pub phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    startup_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_relaunched: Option<bool>,
}

impl Activation {
    fn completed(phase: Phase) -> Self {
        Self {
            phase,
            startup_error: None,
            previous_relaunched: None,
        }
    }
}

pub async fn activate(
    root: &Path,
    pins: Pins,
    data: &Path,
    engines: &Path,
    release_key: &Path,
) -> Result<Activation> {
    run(
        root,
        pins,
        None,
        DevicePaths {
            data,
            engines,
            release_key,
            profile: &DesktopLaunchProfile::default(),
        },
    )
    .await
}

pub async fn activate_feed(
    root: &Path,
    feed: VerifiedFeed,
    data: &Path,
    engines: &Path,
    release_key: &Path,
) -> Result<Activation> {
    activate_feed_with_profile(
        root,
        feed,
        data,
        engines,
        release_key,
        &DesktopLaunchProfile::default(),
    )
    .await
}

/// Install a verified feed's staged app while Cate quits, without starting it.
pub fn install_feed(root: &Path, feed: VerifiedFeed) -> Result<Phase> {
    let installation = Installation::open(root)?;
    verify_transition(&installation, &feed.0.pins, feed.0.versions.as_ref())?;
    installation.install(feed.0.pins)
}

/// Activate a verified feed with the caller's explicit desktop startup paths.
pub async fn activate_feed_with_profile(
    root: &Path,
    feed: VerifiedFeed,
    data: &Path,
    engines: &Path,
    release_key: &Path,
    profile: &DesktopLaunchProfile,
) -> Result<Activation> {
    run(
        root,
        feed.0.pins,
        feed.0.versions.as_ref(),
        DevicePaths {
            data,
            engines,
            release_key,
            profile,
        },
    )
    .await
}

async fn run(
    root: &Path,
    pins: Pins,
    versions: Option<&AppVersions>,
    device: DevicePaths<'_>,
) -> Result<Activation> {
    device.validate()?;
    let installation = Installation::open(root)?;
    verify_transition(&installation, &pins, versions)?;
    activate_transaction(&installation, &pins, &device).await
}

/// Check that the signed versions match the pair an update will exchange.
fn verify_transition(
    installation: &Installation,
    pins: &Pins,
    versions: Option<&AppVersions>,
) -> Result {
    if let Some(versions) = versions {
        let journal = match installation.store()?.load_strict()? {
            Some(journal) if &journal.pins == pins => journal,
            _ => installation.inspect_pending(pins.clone())?,
        };
        // Completed transactions retain their existing idempotent response,
        // including recovery from a damaged candidate.
        if !matches!(journal.phase, Phase::Accepted | Phase::Restored) {
            let placement = installation.placement(&journal)?;
            installation.verify(&journal, placement, true)?;
            versions.verify(&installation.path, placement)?;
            installation.verify(&journal, placement, true)?;
        }
    }
    Ok(())
}

async fn activate_transaction(
    installation: &Installation,
    pins: &Pins,
    device: &DevicePaths<'_>,
) -> Result<Activation> {
    let phase = installation.apply(Action::Replace, pins.clone())?;
    if phase != Phase::Pending {
        return Ok(Activation::completed(phase));
    }
    let mut store = installation.store()?;
    let mut journal = store.load_strict()?.ok_or("missing app update journal")?;
    if journal.phase != Phase::Pending || &journal.pins != pins {
        return Err("app activation requires the exact pending transaction".into());
    }
    installation.verify(&journal, Placement::Candidate, true)?;
    // Record the launch attempt before spawning. An interrupted invocation
    // requires an explicit accept or rollback after the app state is known.
    journal.phase = Phase::Activating;
    store.save(&journal)?;

    let mut command = device.command(&installation.path);
    command
        .env("CATE_DESKTOP_UPDATE_PROBE", "1")
        .stdout(Stdio::piped());
    let startup_error = match command.spawn() {
        Ok(mut child) => {
            let result = match ready(&mut child).await {
                Ok(()) => installation.apply_checked(Action::Accept, pins.clone(), || {
                    if let Some(status) = child.try_wait()? {
                        return Err(format!(
                            "the candidate app exited before acceptance: {status}"
                        )
                        .into());
                    }
                    Ok(())
                }),
                Err(error) => Err(error.into()),
            };
            match result {
                Ok(phase) => return Ok(Activation::completed(phase)),
                Err(error) => {
                    stop(&mut child).await?;
                    // If acceptance may have committed, leave the durable
                    // decision and app placement available for inspection.
                    if !installation.store()?.read_only()?.is_some_and(|saved| {
                        saved.phase == Phase::Activating && &saved.pins == pins
                    }) {
                        return Err(error);
                    }
                    error.to_string()
                }
            }
        }
        Err(error) => error.to_string(),
    };
    let phase = installation.apply(Action::Rollback, pins.clone())?;
    installation.verify(&journal, Placement::Previous, false)?;
    device
        .command(&installation.path)
        .spawn()
        .map_err(|error| {
            format!("the previous app was restored but could not relaunch: {error}")
        })?;
    Ok(Activation {
        phase,
        startup_error: Some(startup_error),
        previous_relaunched: Some(true),
    })
}

async fn ready(child: &mut Child) -> io::Result<()> {
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing app readiness pipe"))?;
    let mut record = [0; READY.len()];
    timeout(START_TIMEOUT, stdout.read_exact(&mut record))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "app readiness deadline"))??;
    if record != *READY || child.try_wait()?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "app did not confirm startup readiness",
        ));
    }
    Ok(())
}

async fn stop(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_none()
        && let Err(error) = child.start_kill()
        && child.try_wait()?.is_none()
    {
        return Err(error);
    }
    timeout(STOP_TIMEOUT, child.wait()).await.map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "candidate app did not exit before rollback",
        )
    })??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::os::unix::fs::symlink;

    #[test]
    fn managed_relaunch_environment_contains_only_explicit_paths() {
        const AMBIENT: &str = "CATE_FIXTURE_AMBIENT_LAUNCH_TOKEN";
        if std::env::var_os(AMBIENT).is_none() {
            let (_, module) = module_path!().split_once("::").unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!("{module}::managed_relaunch_environment_contains_only_explicit_paths"),
                ])
                .env_clear()
                .env(AMBIENT, "fixture-only")
                .env("CATE_DESKTOP_DEV_CONTROL", "1")
                .env("CATE_DESKTOP_UPDATE_PROBE", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        }

        let fixture = TestRun::new().unwrap();
        let installation = fixture.root();
        let executable = installation.join(INSTALLED).join(EXECUTABLE);
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        symlink("/usr/bin/env", executable).unwrap();
        let data = installation.join("data");
        let engines = installation.join("engines");
        let release_key = installation.join("release.pub");
        let profile = DesktopLaunchProfile {
            bundled_engine: Some(installation.join("bundled.engine")),
            legacy_assets: Some(installation.join("legacy assets")),
            engine_archive_cache: Some(installation.join("engine archive cache")),
            ssh: Some(installation.join("custom ssh")),
            ssh_prompt_root: Some(installation.join("prompts")),
            ssh_release_catalog: Some(installation.join("ssh releases.json")),
        };
        profile.validate().unwrap();
        let command = DevicePaths {
            data: &data,
            engines: &engines,
            release_key: &release_key,
            profile: &profile,
        }
        .command(installation);
        let output = command.into_std().stdout(Stdio::piped()).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let env = String::from_utf8(output.stdout).unwrap();
        let mut actual: Vec<_> = env.lines().collect();
        actual.sort_unstable();
        let mut expected: Vec<_> = [
            ("CATE_DESKTOP_DATA_ROOT", data.as_path()),
            ("CATE_DESKTOP_ENGINE_ROOT", engines.as_path()),
            ("CATE_DESKTOP_RELEASE_KEY", release_key.as_path()),
            (
                "CATE_DESKTOP_BUNDLED_ENGINE",
                profile.bundled_engine.as_deref().unwrap(),
            ),
            (
                "CATE_DESKTOP_LEGACY_ASSETS",
                profile.legacy_assets.as_deref().unwrap(),
            ),
            (
                "CATE_DESKTOP_ENGINE_ARCHIVE_CACHE",
                profile.engine_archive_cache.as_deref().unwrap(),
            ),
            ("CATE_DESKTOP_SSH", profile.ssh.as_deref().unwrap()),
            (
                "CATE_DESKTOP_SSH_PROMPT_ROOT",
                profile.ssh_prompt_root.as_deref().unwrap(),
            ),
            (
                "CATE_DESKTOP_SSH_RELEASE_CATALOG",
                profile.ssh_release_catalog.as_deref().unwrap(),
            ),
        ]
        .into_iter()
        .map(|(key, path)| format!("{key}={}", path.display()))
        .collect();
        expected.sort_unstable();
        assert!(
            actual == expected,
            "relaunch received unexpected environment"
        );
    }
}
