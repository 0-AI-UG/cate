use crate::{Result, building, cargo};
use cate_foundation::{
    SecretKeyDer,
    paths::{DataPaths, WorkspacePaths},
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FixtureKind {
    Canvas,
    /// A trusted workspace whose main window is still empty.
    EmptyDock,
    Terminal,
    TerminalMouse,
    TerminalLink,
    TerminalKeyboard,
    TerminalFit,
    TerminalContinuation,
    RuntimeLifecycle,
    RemotePicker,
    AgentResume,
    PiAgentResume,
    Repository,
    WorktreeIntegration,
    Files,
    Warnings,
    BrowserLibrary,
    BrowserWheelRouting,
    BrowserDrag,
    BrowserConcurrent,
    MarkdownPreview(&'static str),
    EngineRecovery,
    Review,
    /// A canvas served first by a runtime speaking the next wire version.
    RuntimeMismatch,
}

const DOWNLOAD_FILENAME: &str = "CATEDOWNLOAD";
const DOWNLOAD_PATTERN: &[u8] = b"Cate download fixture\n\x00\xff\r\n";
const DAMAGED_DOCUMENT: &[u8] = b"{ damaged workspace fixture\n";
const ENGINE_RECOVERY_SEED: &str = "seed_native_desktop_engine_recovery_fixture";
const ENGINE_RECOVERY_VERIFY: &str = "verify_native_desktop_engine_recovery_fixture";
const RUNTIME_LIFECYCLE_BUILD: &str = "cate-test-runtime-lifecycle";
/// Markers the runtime mismatch probe and the fixture exchange in the report.
pub(super) const MISMATCH_SHOWN: &str = "runtime-mismatch-shown";
pub(super) const COMPATIBLE_READY: &str = "runtime-compatible-ready";

fn machine_prompt_only() -> bool {
    std::env::var("CATE_NATIVE_FIXTURE_MACHINE_PROMPT_ONLY").as_deref() == Ok("1")
}

fn download_fixture_bytes() -> Vec<u8> {
    DOWNLOAD_PATTERN.repeat(3 * cate_protocol::BULK_CHUNK_BYTES / DOWNLOAD_PATTERN.len() + 1)
}

fn prepare_engine_recovery() -> Result<(PathBuf, EngineRecoveryFixture)> {
    let workspace = crate::root();
    let target =
        workspace.join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()));
    let older =
        crate::testing::older_fixture_engine(&workspace, &target, false, "update-source", false)?;
    let mut build = cargo();
    build.args([
        "test",
        "--no-run",
        "-p",
        "cate-desktop",
        "--test",
        "local_workspace",
    ]);
    let harness = building::executables(
        build,
        Some("cate-test-fixture"),
        "test",
        &["local_workspace"],
    )?
    .remove("local_workspace")
    .ok_or("Cargo did not report the engine recovery fixture harness")?;
    for case in [ENGINE_RECOVERY_SEED, ENGINE_RECOVERY_VERIFY] {
        let listed = crate::output(std::process::Command::new(&harness).args([
            "--list",
            "--format",
            "terse",
            "--ignored",
            "--exact",
            case,
        ]))?;
        if !listed
            .lines()
            .any(|line| line.strip_suffix(": test") == Some(case))
        {
            return Err(format!("The engine recovery fixture harness lacks {case}").into());
        }
    }
    // Build the engine last and copy it right away (see `Fixture::prepare`):
    // other probes rebuild the shared Cargo artifact without a build ID.
    let current = crate::testing::native_fixtures(&workspace, None, false)?
        .remove("CATE_TEST_ENGINE")
        .ok_or("Cargo did not report the current recovery fixture engine")?;
    Ok((older, EngineRecoveryFixture { harness, current }))
}

pub(super) struct Fixture {
    root: PathBuf,
    pub(super) folder: PathBuf,
    pub(super) data: PathBuf,
    engine: PathBuf,
    /// The current engine that replaces a mismatched runtime.
    compatible_engine: Option<PathBuf>,
    seed: PathBuf,
    engine_recovery: Option<EngineRecoveryFixture>,
    review_harness: Option<PathBuf>,
    resume_harness: Option<PathBuf>,
    pi_resume: Option<std::process::Child>,
    _terminal_link_origin: Option<std::net::TcpListener>,
    kind: FixtureKind,
}

struct EngineRecoveryFixture {
    harness: PathBuf,
    current: PathBuf,
}

/// A queued native probe can reuse the engine and seeder built alongside its
/// signed app. The probe still starts a fresh runtime and isolated workspace.
fn pinned_fixture(kind: FixtureKind) -> Result<Option<(PathBuf, PathBuf)>> {
    let (engine, seed) = match (
        std::env::var_os("CATE_NATIVE_FIXTURE_ENGINE"),
        std::env::var_os("CATE_NATIVE_FIXTURE_SEED"),
    ) {
        (None, None) => return Ok(None),
        (Some(engine), Some(seed)) => (engine, seed),
        _ => {
            return Err(
                "CATE_NATIVE_FIXTURE_ENGINE and CATE_NATIVE_FIXTURE_SEED must be set together"
                    .into(),
            );
        }
    };
    if !matches!(
        kind,
        FixtureKind::Canvas
            | FixtureKind::EmptyDock
            | FixtureKind::Files
            | FixtureKind::Review
            | FixtureKind::BrowserDrag
            | FixtureKind::TerminalLink
    ) {
        return Err("this native fixture requires its own engine build".into());
    }
    let executable = |path| -> Result<PathBuf> {
        let path = PathBuf::from(path).canonicalize()?;
        let metadata = path.metadata()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return Err(format!("native fixture is not executable: {}", path.display()).into());
        }
        Ok(path)
    };
    Ok(Some((executable(engine)?, executable(seed)?)))
}

impl Fixture {
    pub(super) fn prepare(report: &Path, kind: FixtureKind) -> Result<Self> {
        let pinned = pinned_fixture(kind)?;
        let seed = if let Some((_, seed)) = &pinned {
            seed.clone()
        } else {
            let mut build = cargo();
            build.args([
                "test",
                "--no-run",
                "-p",
                "cate-engine",
                "--test",
                "document_owner",
            ]);
            building::executables(build, None, "test", &["document_owner"])?
                .remove("document_owner")
                .ok_or("Cargo did not report the desktop workspace fixture producer")?
        };
        let (engine, engine_recovery) = if let Some((engine, _)) = pinned {
            (engine, None)
        } else if kind == FixtureKind::EngineRecovery {
            let (engine, recovery) = prepare_engine_recovery()?;
            (engine, Some(recovery))
        } else {
            let mut build = cargo();
            build.arg("build");
            let build_id = matches!(
                kind,
                FixtureKind::RuntimeLifecycle | FixtureKind::RemotePicker | FixtureKind::Repository
            )
            .then_some(RUNTIME_LIFECYCLE_BUILD);
            let engine = building::binaries(build, build_id, &["cate-engine"], &["cate-engine"])?
                .remove("cate-engine")
                .ok_or("Cargo did not report the desktop fixture engine")?;
            (engine, None)
        };
        // The socket includes the full runtime ID. Keep fixture data under a
        // short private root regardless of the checkout path.
        let mut nonce = [0; 8];
        cate_foundation::fill_random(&mut nonce)?;
        let root = Path::new("/tmp")
            .canonicalize()?
            .join(format!("cate-w-{:016x}", u64::from_le_bytes(nonce)));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        // Run a private copy: another build on a shared target directory may
        // replace the Cargo artifact (and its build ID) during the probe.
        // Engine recovery copies its current engine and harness instead: both
        // carry the fixture build ID that the seeder and verifier compare.
        let engine_recovery = match engine_recovery {
            Some(EngineRecoveryFixture { harness, current }) => {
                let engine = root.join("cate-engine-current");
                fs::copy(&current, &engine)?;
                let copy = root.join("local-workspace-harness");
                fs::copy(&harness, &copy)?;
                Some(EngineRecoveryFixture {
                    harness: copy,
                    current: engine,
                })
            }
            None => None,
        };
        let engine = if engine_recovery.is_none() {
            let copy = root.join("cate-engine");
            fs::copy(&engine, &copy)?;
            copy
        } else {
            engine
        };
        let (engine, compatible_engine) = if kind == FixtureKind::RuntimeMismatch {
            let workspace = crate::root();
            let target = workspace
                .join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()));
            let mismatched =
                crate::testing::newer_wire_fixture_engine(&workspace, &target, "runtime-mismatch")?;
            let copy = root.join("cate-engine-mismatched");
            fs::copy(&mismatched, &copy)?;
            (copy, Some(engine))
        } else {
            (engine, None)
        };
        let terminal = (kind == FixtureKind::Canvas
            && std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE").is_some())
            || matches!(
                kind,
                FixtureKind::Terminal
                    | FixtureKind::TerminalMouse
                    | FixtureKind::TerminalLink
                    | FixtureKind::TerminalKeyboard
                    | FixtureKind::TerminalFit
                    | FixtureKind::TerminalContinuation
                    | FixtureKind::AgentResume
                    | FixtureKind::PiAgentResume
                    | FixtureKind::RuntimeLifecycle
            );
        let folder = if kind == FixtureKind::BrowserLibrary {
            // Keep the save destination unique, using letters that Vision
            // can distinguish without guessing between zero and O.
            const LETTERS: &[u8; 16] = b"ACDEHJKMNPRSTUVW";
            let mut name = String::from("Cate-");
            for &byte in &nonce[..4] {
                name.push(char::from(LETTERS[usize::from(byte >> 4)]));
                name.push(char::from(LETTERS[usize::from(byte & 0x0f)]));
            }
            root.join(name)
        } else {
            root.join("Canvas Fixture")
        };
        let mut fixture = Self {
            folder,
            data: root.join("d"),
            root,
            engine,
            compatible_engine,
            seed,
            engine_recovery,
            review_harness: None,
            resume_harness: None,
            pi_resume: None,
            _terminal_link_origin: None,
            kind,
        };
        let mut seed = std::process::Command::new(&fixture.seed);
        seed.args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
            .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &fixture.root)
            .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &fixture.folder)
            .env(
                "CATE_TEST_DESKTOP_TERMINAL_FIXTURE",
                if terminal { "1" } else { "0" },
            )
            .env_remove("CATE_TEST_DESKTOP_DOWNLOAD_FIXTURE")
            .env_remove("CATE_TEST_DESKTOP_FILES_FIXTURE")
            .env_remove("CATE_TEST_DESKTOP_EDITOR_FIXTURE")
            .env_remove("CATE_TEST_DESKTOP_BROWSER_DRAG_FIXTURE")
            .env_remove("CATE_TEST_DESKTOP_BROWSER_CONCURRENT_FIXTURE")
            .env_remove("CATE_TEST_DESKTOP_MARKDOWN_FIXTURE")
            .env_remove("CATE_TEST_DESKTOP_EMPTY_FIXTURE")
            .stdout(fs::File::create(report.join("fixture.log"))?);
        if kind == FixtureKind::Files {
            seed.env("CATE_TEST_DESKTOP_FILES_FIXTURE", "1");
        }
        if kind == FixtureKind::EmptyDock
            || (kind == FixtureKind::Canvas
                && std::env::var("CATE_NATIVE_FIXTURE_AGENT_LAUNCHER").as_deref()
                    == Ok("setup-navigation"))
        {
            seed.env("CATE_TEST_DESKTOP_EMPTY_FIXTURE", "1");
        }
        if kind == FixtureKind::BrowserLibrary {
            let original = fixture.root.join(DOWNLOAD_FILENAME);
            fs::write(&original, download_fixture_bytes())?;
            seed.env("CATE_TEST_DESKTOP_DOWNLOAD_FIXTURE", original);
        }
        if kind == FixtureKind::BrowserWheelRouting {
            seed.env("CATE_TEST_DESKTOP_EDITOR_FIXTURE", "1");
        }
        if kind == FixtureKind::BrowserDrag {
            seed.env("CATE_TEST_DESKTOP_BROWSER_DRAG_FIXTURE", "1");
        }
        if kind == FixtureKind::BrowserConcurrent {
            seed.env("CATE_TEST_DESKTOP_BROWSER_CONCURRENT_FIXTURE", "1");
        }
        if let FixtureKind::MarkdownPreview(container) = kind {
            seed.env("CATE_TEST_DESKTOP_MARKDOWN_FIXTURE", container);
        }
        crate::run(&mut seed)?;
        match kind {
            FixtureKind::Review => fixture.seed_review(report)?,
            FixtureKind::AgentResume | FixtureKind::PiAgentResume => {
                fixture.seed_agent_resume(report)?
            }
            FixtureKind::Repository => fixture.seed_repository()?,
            FixtureKind::WorktreeIntegration => fixture.seed_worktree_integration()?,
            FixtureKind::TerminalLink => {
                let origin = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
                fs::write(
                    fixture.root.join("terminal-link-origin"),
                    format!("http://{}", origin.local_addr()?),
                )?;
                // Hold the port privately throughout the test. This fixture
                // checks URL dispatch and does not need an HTTP response.
                fixture._terminal_link_origin = Some(origin);
            }
            FixtureKind::Files => {
                fs::create_dir(fixture.folder.join("fixture-folder"))?;
                fs::write(fixture.fixture_file(), "CATEFILEFIXTURE\n")?;
                fs::write(
                    fixture.folder.join("fixture-folder/fixture-preview.md"),
                    "# CATEPREVIEWTITLE\n\n- CATEPREVIEWITEM\n",
                )?;
            }
            FixtureKind::Warnings => {
                let endpoint =
                    WorkspacePaths::new(&fixture.folder, &DataPaths::new(&fixture.data)?)?;
                fs::write(endpoint.directory().join("document.json"), DAMAGED_DOCUMENT)?;
            }
            FixtureKind::Canvas
            | FixtureKind::EmptyDock
            | FixtureKind::Terminal
            | FixtureKind::TerminalMouse
            | FixtureKind::TerminalKeyboard
            | FixtureKind::TerminalFit
            | FixtureKind::TerminalContinuation
            | FixtureKind::RuntimeLifecycle
            | FixtureKind::RemotePicker
            | FixtureKind::BrowserLibrary
            | FixtureKind::BrowserWheelRouting
            | FixtureKind::BrowserDrag
            | FixtureKind::BrowserConcurrent
            | FixtureKind::MarkdownPreview(_)
            | FixtureKind::EngineRecovery
            | FixtureKind::RuntimeMismatch => {}
        }
        Ok(fixture)
    }

    pub(super) fn verify_document_quarantine(&self, report: &Path) -> Result {
        let endpoint = WorkspacePaths::new(&self.folder, &DataPaths::new(&self.data)?)?;
        if endpoint.directory().join("document.json").try_exists()? {
            return Err("the quarantined document was replaced unexpectedly".into());
        }
        for item in fs::read_dir(endpoint.directory())? {
            let item = item?;
            if item
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("document.json.corrupt-"))
            {
                let bytes = fs::read(item.path())?;
                if bytes != DAMAGED_DOCUMENT {
                    return Err("the quarantined document bytes changed".into());
                }
                fs::write(report.join("quarantined-document.txt"), bytes)?;
                return Ok(());
            }
        }
        Err("the damaged document was not retained".into())
    }

    fn seed_review(&mut self, report: &Path) -> Result {
        let mut build = cargo();
        build.args([
            "test",
            "--no-run",
            "-p",
            "cate-engine",
            "--test",
            "trusted_processes",
        ]);
        let harness = building::executables(build, None, "test", &["trusted_processes"])?
            .remove("trusted_processes")
            .ok_or("Cargo did not report the Review fixture producer")?;
        crate::run(
            std::process::Command::new(&harness)
                .args([
                    "--ignored",
                    "--exact",
                    "agent_edit_history::seed_native_desktop_review_history",
                ])
                .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                .stdout(fs::File::create(report.join("review-fixture.log"))?),
        )?;
        self.review_harness = Some(harness);
        Ok(())
    }

    fn seed_agent_resume(&mut self, report: &Path) -> Result {
        let mut build = cargo();
        build.args([
            "test",
            "--no-run",
            "-p",
            "cate-engine",
            "--test",
            "provider_contracts",
        ]);
        let harness = building::executables(build, None, "test", &["provider_contracts"])?
            .remove("provider_contracts")
            .ok_or("Cargo did not report the agent resume fixture producer")?;
        let mut build = cargo();
        build.arg("build");
        let cli = building::binaries(build, None, &["cate-cli"], &["cate"])?
            .remove("cate")
            .ok_or("Cargo did not report the agent resume hook bridge")?;
        if self.kind == FixtureKind::PiAgentResume {
            let child = std::process::Command::new(&harness)
                .args([
                    "--ignored",
                    "--exact",
                    "--nocapture",
                    "installed_pi::signed::drive_signed_pi_resume",
                ])
                .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                .env("CATE_TEST_DESKTOP_FIXTURE_REPORT", report)
                .env("CATE_TEST_CLI", &cli)
                .stdin(Stdio::null())
                .stdout(fs::File::create(report.join("pi-resume-driver.log"))?)
                .stderr(fs::File::create(report.join("pi-resume-driver.err"))?)
                .spawn()?;
            self.pi_resume = Some(child);
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            let driver = self.pi_resume.as_mut().expect("started Pi fixture driver");
            while !self.root.join("resume-agent-profiles.json").is_file() {
                if let Some(status) = driver.try_wait()? {
                    return Err(format!(
                        "pinned Pi resume fixture exited before readiness ({status})"
                    )
                    .into());
                }
                if std::time::Instant::now() >= deadline {
                    return Err(
                        "pinned Pi resume fixture did not publish the isolated profile".into(),
                    );
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            return Ok(());
        }
        crate::run(
            std::process::Command::new(&harness)
                .args([
                    "--ignored",
                    "--exact",
                    "native_resume::prepare_native_desktop_resume_fixture",
                ])
                .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                .env("CATE_TEST_DESKTOP_FIXTURE_REPORT", report)
                .env("CATE_TEST_CLI", cli)
                .stdout(fs::File::create(report.join("resume-fixture.log"))?),
        )?;
        self.resume_harness = Some(harness);
        Ok(())
    }

    pub(super) async fn verify_agent_resume(&self, report: &Path) -> Result {
        if self.pi_resume.is_some() {
            self.wait_pi_marker("pi-resume-proof.json").await?;
            fs::copy(
                self.root.join("pi-resume-proof.json"),
                report.join("pi-resume-proof.json"),
            )?;
            return Ok(());
        }
        let args = fs::read(self.root.join("native-codex/resume-argv"))?;
        if args != b"resume\0fixture-session\0" {
            return Err(
                "the Codex fixture did not resume the original session exactly once".into(),
            );
        }
        fs::write(report.join("resume-argv.txt"), "resume\nfixture-session\n")?;
        // The probe placed a new Codex from the canvas: it started once, in
        // the workspace the original agent ran in.
        if report.join("agent-placed.png").try_exists()? {
            let started = fs::read(self.root.join("native-codex/start-cwd"))?;
            if fs::read(self.root.join("native-codex/placed-cwd")).ok() != Some(started) {
                return Err("the placed Codex did not start in the fixture workspace".into());
            }
        }
        fs::write(self.root.join("native-codex/resume-exit"), [])?;
        Ok(())
    }

    async fn wait_pi_marker(&self, name: &str) -> Result {
        tokio::time::timeout(Duration::from_secs(12), async {
            while !self.root.join(name).try_exists()? {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await
        .map_err(|_| format!("pinned Pi resume fixture did not publish {name}"))??;
        Ok(())
    }

    pub(super) fn review_source(&self) -> Result<String> {
        let source = fs::read_to_string(self.root.join("review-source.txt"))?;
        if source.is_empty() {
            return Err("the fixture did not report its recorded Review source".into());
        }
        Ok(source)
    }

    pub(super) fn editor_peer_harness(&self) -> &Path {
        &self.seed
    }

    fn fixture_file(&self) -> PathBuf {
        self.folder.join("fixture-folder/fixture-note.txt")
    }

    fn engine_recovery_harness(&self, engines: &Path, case: &str) -> Result<std::process::Command> {
        let recovery = self
            .engine_recovery
            .as_ref()
            .ok_or("missing engine recovery fixture")?;
        let mut command = std::process::Command::new(&recovery.harness);
        command
            .args(["--ignored", "--exact", case])
            .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
            .env("CATE_TEST_DESKTOP_ENGINE_ROOT", engines)
            .env("CATE_TEST_ENGINE", &recovery.current)
            .env("CATE_TEST_UPDATE_SOURCE_ENGINE", &self.engine)
            .env(
                "CATE_TEST_UPDATE_SOURCE_VERSION",
                crate::testing::UPDATE_SOURCE_VERSION,
            );
        Ok(command)
    }

    pub(super) fn seed_engine_recovery(
        &self,
        report: &Path,
        engines: &Path,
        secret: &SecretKeyDer,
    ) -> Result {
        let mut child = self
            .engine_recovery_harness(engines, ENGINE_RECOVERY_SEED)?
            .stdin(Stdio::piped())
            .stdout(fs::File::create(report.join("engine-recovery-seed.log"))?)
            .spawn()?;
        let wrote = child
            .stdin
            .take()
            .expect("piped fixture stdin")
            .write_all(secret.as_bytes());
        let status = child.wait()?;
        wrote?;
        if !status.success() {
            return Err(format!("desktop engine recovery seeder exited ({status})").into());
        }
        Ok(())
    }

    pub(super) fn seed_runtime_lifecycle(
        &self,
        report: &Path,
        engines: &Path,
        secret: &SecretKeyDer,
    ) -> Result {
        let mut build = cargo();
        build.args([
            "test",
            "--no-run",
            "-p",
            "cate-desktop",
            "--test",
            "local_workspace",
        ]);
        let harness = building::executables(
            build,
            Some(RUNTIME_LIFECYCLE_BUILD),
            "test",
            &["local_workspace"],
        )?
        .remove("local_workspace")
        .ok_or("Cargo did not report the runtime lifecycle fixture producer")?;
        let mut child = std::process::Command::new(harness)
            .args([
                "--ignored",
                "--exact",
                "seed_native_desktop_runtime_lifecycle_fixture",
            ])
            .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
            .env("CATE_TEST_DESKTOP_ENGINE_ROOT", engines)
            .env("CATE_TEST_ENGINE", &self.engine)
            .stdin(Stdio::piped())
            .stdout(fs::File::create(report.join("runtime-lifecycle-seed.log"))?)
            .spawn()?;
        let wrote = child
            .stdin
            .take()
            .expect("piped fixture stdin")
            .write_all(secret.as_bytes());
        let status = child.wait()?;
        wrote?;
        if !status.success() {
            return Err(format!("runtime lifecycle seeder exited ({status})").into());
        }
        Ok(())
    }

    pub(super) async fn verify_runtime_lifecycle(&self, report: &Path) -> Result {
        let paths = WorkspacePaths::new(&self.folder, &DataPaths::new(&self.data)?)?;
        let ready: serde_json::Value =
            serde_json::from_slice(&fs::read(report.join("engine-ready.json"))?)?;
        let stopped = cate_foundation::read_workspace_stop(&paths)?
            .ok_or("the restarted runtime did not record its deliberate stop")?;
        let initial = ready["epoch"]
            .as_str()
            .ok_or("the fixture engine did not report an epoch")?;
        if initial == stopped.epoch.as_str() {
            return Err("the restarted runtime did not establish a fresh epoch".into());
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while paths.socket().try_exists()? {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok::<_, std::io::Error>(())
        })
        .await??;
        fs::write(
            report.join("stopped-replacement-epoch.txt"),
            stopped.epoch.as_str(),
        )?;
        Ok(())
    }

    pub(super) fn remote_picker_launcher(&self) -> Result<(PathBuf, PathBuf)> {
        let launcher = self.root.join("ssh");
        let prompt_root = self.root.join("q");
        fs::DirBuilder::new().mode(0o700).create(&prompt_root)?;
        let script = if machine_prompt_only() {
            r#"#!/bin/sh
[ "$1" = -o ] && [ "$2" = ControlMaster=auto ] && [ "$3" = -o ] && [ "$4" = ControlPersist=60 ] && [ "$5" = -S ] || exit 2
shift 6
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
home=${0%/*}
wait_for_signal() {
    attempts=0
    until [ -f "$home/$1" ]; do
        [ "$attempts" -lt 500 ] || exit 3
        attempts=$((attempts + 1))
        /bin/sleep 0.02
    done
}
"$SSH_ASKPASS" 'Fixture alpha response' > "$home/remote-alpha-response" &
alpha=$!
wait_for_signal start-beta
"$SSH_ASKPASS" 'Fixture beta response' > "$home/remote-beta-response" &
beta=$!
printf 'beta waiting\n' > "$home/remote-prompt-stages"
wait_for_signal withdraw-alpha
kill "$alpha" || exit 4
if wait "$alpha" || [ -s "$home/remote-alpha-response" ]; then
    printf 'alpha unexpectedly answered\n' >> "$home/remote-prompt-stages"
    exit 4
fi
printf 'alpha withdrawn\n' >> "$home/remote-prompt-stages"
wait "$beta" || exit 5
printf '\n' | /usr/bin/cmp -s - "$home/remote-beta-response" ||
    { printf 'beta nonempty\n' >> "$home/remote-prompt-stages"; exit 5; }
printf 'beta empty\n' >> "$home/remote-prompt-stages"
control=$("$SSH_ASKPASS" 'Fixture beta control') || exit 6
[ "$control" = r ] || { printf 'control mismatch\n' >> "$home/remote-prompt-stages"; exit 6; }
printf 'control matched\n' >> "$home/remote-prompt-stages"
# The focused probe ends at the askpass exchange before remote setup.
exit 7
"#
        } else {
            concat!(
                "#!/bin/sh\n",
                "[ \"$1\" = -o ] && [ \"$2\" = ControlMaster=auto ] && [ \"$3\" = -o ] && [ \"$4\" = ControlPersist=60 ] && [ \"$5\" = -S ] || exit 2\n",
                "control=$6\n",
                "shift 6\n",
                "[ \"$#\" -eq 4 ] && [ \"$1\" = -T ] && [ \"$2\" = -- ] && [ \"$3\" = fixture ] || exit 2\n",
                "home=${0%/*}\n",
                "if [ ! -f \"$control.fixture-authenticated\" ]; then\n",
                "  printf '%s\\n' \"${CATE_SSH_ASKPASS_SOCKET%/*}\" >> \"$home/remote-prompt-scopes\"\n",
                "  confirm=$(SSH_ASKPASS_PROMPT=confirm \"$SSH_ASKPASS\" 'Verify the fixture SSH host key') || exit 3\n",
                "  [ \"$confirm\" = yes ] || exit 4\n",
                "  printf 'confirmed\\n' >> \"$home/remote-prompt-stages\"\n",
                "  answer=$(\"$SSH_ASKPASS\" 'Enter the synthetic fixture response') || { printf 'response interrupted\\n' >> \"$home/remote-prompt-stages\"; exit 5; }\n",
                "  [ \"$answer\" = r ] || { printf 'response mismatch\\n' >> \"$home/remote-prompt-stages\"; exit 6; }\n",
                "  printf 'authenticated\\n' >> \"$home/remote-prompt-stages\"\n",
                "  : > \"$control.fixture-authenticated\"\n",
                "  printf '%s\\n' \"${CATE_SSH_ASKPASS_SOCKET%/*}\" >> \"$home/remote-authenticated-scopes\"\n",
                "fi\n",
                "case \"$4\" in\n",
                "  *GNU_LIBC_VERSION*) printf 'probe launched\\n' >> \"$home/remote-prompt-stages\" ;;\n",
                "  *cate-bootstrap*) printf 'install launched\\n' >> \"$home/remote-prompt-stages\" ;;\n",
                "  *machine-folder*) printf 'folder launched\\n' >> \"$home/remote-prompt-stages\" ;;\n",
                "esac\n",
                "case \"$4\" in *\" 'bridge'\"*) : > \"$home/remote-bridge-started\" ;; esac\n",
                "exec /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=\"$home\" /bin/sh -c \"$4\"\n",
            )
        };
        fs::write(&launcher, script)?;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
        Ok((launcher, prompt_root))
    }

    fn remote_picker_paths(&self) -> Result<WorkspacePaths> {
        Ok(WorkspacePaths::new(
            &self.folder,
            &DataPaths::new(&self.root.join(".cate"))?,
        )?)
    }

    pub(super) fn record_remote_prompt_stages(&self, report: &Path) -> Result {
        let stages = self.root.join("remote-prompt-stages");
        if stages.try_exists()? {
            fs::copy(stages, report.join("remote-ssh-prompt-stages.txt"))?;
        }
        Ok(())
    }

    pub(super) fn verify_remote_picker(&self, report: &Path) -> Result {
        if machine_prompt_only() {
            if self.root.join("remote-alpha-response").metadata()?.len() != 0
                || fs::read_to_string(self.root.join("remote-prompt-stages"))?
                    != "beta waiting\nalpha withdrawn\nbeta empty\ncontrol matched\n"
            {
                return Err(
                    "only the untouched beta prompt should receive an empty response".into(),
                );
            }
            return Ok(());
        }
        let stopped = cate_foundation::read_workspace_stop(&self.remote_picker_paths()?)?
            .ok_or("the remote picker workspace did not record its shutdown")?;
        if !self.root.join("remote-bridge-started").is_file() {
            return Err("the native workspace did not start through the fixture SSH bridge".into());
        }
        let authenticated = fs::read_to_string(self.root.join("remote-authenticated-scopes"))?;
        let prompted = fs::read_to_string(self.root.join("remote-prompt-scopes"))?;
        let scopes = authenticated.lines().collect::<Vec<_>>();
        let prompted = prompted.lines().collect::<Vec<_>>();
        if prompted.len() != 3
            || prompted[1..] != scopes
            || prompted.iter().any(|path| Path::new(path).exists())
            || prompted[0] == prompted[1]
            || prompted[1] == prompted[2]
        {
            return Err(
                "the SSH picker did not authenticate two separate scopes and close them".into(),
            );
        }
        fs::write(
            report.join("remote-ssh-prompt-proof.txt"),
            "one canceled and two authenticated SSH scopes closed\n",
        )?;
        fs::write(
            report.join("remote-stopped-epoch.txt"),
            stopped.epoch.as_str(),
        )?;
        Ok(())
    }

    pub(super) async fn wait_for_remote_picker_exit(&self) -> Result {
        let socket = self.remote_picker_paths()?.socket();
        tokio::time::timeout(Duration::from_secs(35), async {
            while socket.try_exists()? {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok::<_, std::io::Error>(())
        })
        .await??;
        Ok(())
    }

    pub(super) fn verify_engine_recovery(&self, report: &Path, engines: &Path) -> Result {
        crate::run(
            self.engine_recovery_harness(engines, ENGINE_RECOVERY_VERIFY)?
                .stdin(Stdio::null())
                .stdout(fs::File::create(
                    report.join("engine-recovery-verified.log"),
                )?),
        )?;
        fs::copy(
            self.root.join("candidate-serve-attempts"),
            report.join("candidate-serve-attempts.txt"),
        )?;
        Ok(())
    }

    pub(super) async fn wait_for_recovered_engine_idle(&self) -> Result {
        let endpoint = WorkspacePaths::new(&self.folder, &DataPaths::new(&self.data)?)?.socket();
        tokio::time::timeout(Duration::from_secs(38), async {
            loop {
                match fs::symlink_metadata(&endpoint) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error),
                    Ok(_) => tokio::time::sleep(Duration::from_millis(250)).await,
                }
            }
        })
        .await??;
        Ok(())
    }

    pub(super) fn verify_saved_download(&self, report: &Path) -> Result {
        for (marker, expected) in [
            ("download-relay-held", b"first frame forwarded\n".as_slice()),
            ("download-relay-retired", b"client closed\n".as_slice()),
        ] {
            if fs::read(self.root.join(marker))? != expected {
                return Err(format!("Unexpected download relay evidence in {marker}").into());
            }
            fs::write(report.join(marker), expected)?;
        }
        for entry in fs::read_dir(&self.folder)? {
            if entry?
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".cate-download-")
            {
                return Err("The native download left a private staging directory".into());
            }
        }
        let bytes = fs::read(self.folder.join(DOWNLOAD_FILENAME))?;
        if bytes != download_fixture_bytes() {
            return Err("The native save did not preserve the exact browser download bytes".into());
        }
        let endpoint = WorkspacePaths::new(&self.folder, &DataPaths::new(&self.data)?)?;
        let downloads = endpoint.directory().join("browser/downloads");
        if fs::read_dir(downloads)?.next().transpose()?.is_some() {
            return Err("The native removal left a browser download package".into());
        }
        fs::write(report.join("saved-download.bin"), bytes)?;
        Ok(())
    }

    pub(super) async fn start_download_relay(
        &self,
        report: &Path,
    ) -> Result<tokio::process::Child> {
        let ready = self.root.join("download-relay-ready");
        let mut relay = tokio::process::Command::new(&self.seed)
            .args([
                "--ignored",
                "--exact",
                "--nocapture",
                "download_relay::relay_native_browser_download_fixture",
            ])
            .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
            .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &self.folder)
            .env(
                "CATE_TEST_DESKTOP_DOWNLOAD_FIXTURE",
                self.root.join(DOWNLOAD_FILENAME),
            )
            .stdin(Stdio::null())
            .stdout(fs::File::create(report.join("download-relay.log"))?)
            .stderr(fs::File::create(report.join("download-relay.err"))?)
            .kill_on_drop(true)
            .spawn()?;
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if let Some(status) = relay.try_wait()? {
                    return Err(format!("download relay exited before readiness ({status})").into());
                }
                if fs::read(&ready).is_ok_and(|marker| marker == b"ready\n") {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await??;
        Ok(relay)
    }

    pub(super) fn verify_restored_worktree(&self, report: &Path) -> Result {
        let checkout = self.folder.join(".cate/worktrees/fixture-managed");
        let admin = self.folder.join(".git/worktrees/fixture-managed");
        if !fs::symlink_metadata(&checkout)?.is_dir() || !fs::symlink_metadata(&admin)?.is_dir() {
            return Err("The fixture did not restore both live worktree paths".into());
        }
        let archive = fs::read_to_string(report.join("archived-worktree.txt"))?;
        let archive = archive.strip_suffix('\n').unwrap_or(&archive);
        let Some(token) = archive.strip_prefix("removed-") else {
            return Err("Unexpected worktree archive evidence name".into());
        };
        if token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Unexpected worktree archive evidence token".into());
        }
        for path in [
            self.folder.join(".cate/worktree-staging").join(archive),
            self.folder
                .join(".git/.cate-worktree-staging")
                .join(archive),
        ] {
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
                Ok(_) => {
                    return Err(format!(
                        "The restored worktree still has an archive at {}",
                        path.display()
                    )
                    .into());
                }
            }
        }
        for (restored, evidence) in [
            (
                checkout.join("branch-notes.txt"),
                "managed-worktree-file.txt",
            ),
            (checkout.join(".git"), "managed-worktree-gitfile.txt"),
            (admin.join("HEAD"), "managed-worktree-head.txt"),
            (admin.join("gitdir"), "managed-worktree-gitdir.txt"),
            (admin.join("index"), "managed-worktree-index.bin"),
        ] {
            if !fs::symlink_metadata(&restored)?.is_file()
                || fs::read(&restored)? != fs::read(report.join(evidence))?
            {
                return Err(format!("The restored checkout did not preserve {evidence}").into());
            }
        }
        if !self.root.join("fixture-adoptable/.git").is_file()
            || !self
                .folder
                .join(".git/worktrees/fixture-adoptable")
                .is_dir()
        {
            return Err(
                "The managed worktree round trip affected the independent adopted checkout".into(),
            );
        }
        fs::write(report.join("restored-worktree.txt"), b"fixture-managed\n")?;
        Ok(())
    }

    pub(super) async fn verify_saved_file(&self, report: &Path) -> Result {
        let file = self.fixture_file();
        let copy = file.with_file_name("fixture-copy.txt");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let bytes = fs::read(&file)?;
                let copy_bytes = fs::read(&copy)?;
                if bytes == "CATEFILESAVED\nGrüße 🐈\n".as_bytes()
                    && copy_bytes == "CATECOPYEDITED\nGrüße 🐈\n".as_bytes()
                {
                    fs::write(report.join("saved-file.txt"), bytes)?;
                    fs::write(report.join("saved-copy.txt"), copy_bytes)?;
                    return Ok::<_, std::io::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(
            |_| "Save and Save As did not preserve the distinct UTF-8 source and copy bytes",
        )??;
        if fs::read(self.folder.join("fixture-folder/fixture-preview.md"))?
            != b"# CATEPREVIEWTITLE\n\n- CATEPREVIEWITEM\n"
        {
            return Err("Markdown preview published the unsaved source draft".into());
        }
        Ok(())
    }

    fn seed_repository(&self) -> Result {
        let git = |args: &[&str]| fixture_git(&self.folder, args);
        git(&["init", "--quiet", "--template=", "-b", "fixture-main"])?;
        let staged = self.folder.join("staged-notes.txt");
        let working = self.folder.join("working-notes.txt");
        let whitespace = self.folder.join("whitespace-only.txt");
        let history = self.folder.join("history-notes.txt");
        let branch = self.folder.join("branch-notes.txt");
        fs::write(&staged, "STAGEDBASE\n")?;
        fs::write(&working, "CONTEXTMARKER\nWORKTREEBASE\n")?;
        fs::write(&whitespace, "WHITESPACEMARKER\n")?;
        fs::write(&history, "HISTORYBASE\n")?;
        fs::write(&branch, "BRANCHBASE\n")?;
        let commit = |root: &Path, title: &str| {
            fixture_git(
                root,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "--no-gpg-sign",
                    "-m",
                    title,
                ],
            )
        };
        git(&[
            "add",
            "--",
            "staged-notes.txt",
            "working-notes.txt",
            "whitespace-only.txt",
            "history-notes.txt",
            "branch-notes.txt",
        ])?;
        commit(&self.folder, "Fixture baseline")?;
        git(&["branch", "fixture-branch"])?;
        fs::write(&history, "HISTORYCOMMIT\n")?;
        git(&["add", "--", "history-notes.txt"])?;
        commit(&self.folder, "Fixture history")?;
        git(&["switch", "--quiet", "fixture-branch"])?;
        fs::write(&branch, "BRANCHCHECK\n")?;
        git(&["add", "--", "branch-notes.txt"])?;
        commit(&self.folder, "Fixture branch")?;
        git(&["switch", "--quiet", "fixture-main"])?;
        let external = self.root.join("fixture-adoptable");
        git(&[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            external.to_str().ok_or("non-UTF-8 fixture path")?,
            "HEAD",
        ])?;
        fs::write(external.join("linked-history.txt"), "LINKEDHISTORYMARKER\n")?;
        fixture_git(&external, &["add", "--", "linked-history.txt"])?;
        commit(&external, "Fixture linked history")?;
        fs::write(
            external.join("working-notes.txt"),
            "CONTEXTMARKER\nLINKEDCHECK\n",
        )?;
        fs::write(&staged, "STAGEDCHECK\n")?;
        git(&["add", "--", "staged-notes.txt"])?;
        fs::write(&working, "CONTEXTMARKER\nWORKINGCHECK\n")?;
        fs::write(&whitespace, "  WHITESPACEMARKER\t\n")?;
        Ok(())
    }

    fn seed_worktree_integration(&self) -> Result {
        let git = |args: &[&str]| fixture_git(&self.folder, args);
        git(&["init", "--quiet", "--template=", "-b", "fixture-main"])?;
        git(&["config", "user.name", "Cate Fixture"])?;
        git(&["config", "user.email", "fixture@example.invalid"])?;
        fs::write(self.folder.join("shared.txt"), "BASE\n")?;
        git(&["add", "--", "shared.txt"])?;
        git(&[
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "-m",
            "Fixture baseline",
        ])?;

        for (name, branch, file, contents) in [
            ("fixture-integrate", "fixture-topic", "topic.txt", "TOPIC\n"),
            (
                "fixture-conflict",
                "fixture-conflicting",
                "shared.txt",
                "CONFLICT\n",
            ),
        ] {
            let checkout = self.root.join(name);
            git(&[
                "worktree",
                "add",
                "--quiet",
                "-b",
                branch,
                checkout.to_str().ok_or("non-UTF-8 fixture path")?,
                "HEAD",
            ])?;
            fs::write(checkout.join(file), contents)?;
            fixture_git(&checkout, &["add", "--", file])?;
            fixture_git(
                &checkout,
                &["commit", "--quiet", "--no-gpg-sign", "-m", branch],
            )?;
        }

        fs::write(self.folder.join("shared.txt"), "PRIMARY\n")?;
        fs::write(self.folder.join("primary.txt"), "PRIMARY ONLY\n")?;
        git(&["add", "--", "shared.txt", "primary.txt"])?;
        git(&[
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "-m",
            "Fixture primary change",
        ])
    }

    pub(super) async fn start(&self, report: &Path) -> Result<tokio::process::Child> {
        self.start_engine(report, true).await
    }

    pub(super) fn verify_terminal_continuation(&self, report: &Path) -> Result {
        for (name, expected) in [
            ("terminal-command-runs", b"x".as_slice()),
            ("terminal-shell-runs", b"x".as_slice()),
            ("terminal-shell-input", b"c\r".as_slice()),
        ] {
            let actual = fs::read(self.root.join(name))?;
            fs::write(report.join(name), &actual)?;
            if actual != expected {
                return Err(
                    format!("unexpected native terminal witness {name}: {actual:?}").into(),
                );
            }
        }
        Ok(())
    }

    pub(super) async fn restart_agent_resume(
        &self,
        mut initial: tokio::process::Child,
        report: &Path,
    ) -> Result<tokio::process::Child> {
        let ready = report.join("engine-ready.json");
        let before: serde_json::Value = serde_json::from_slice(&fs::read(&ready)?)?;
        stop_agent_engine(&mut initial).await?;
        fs::rename(ready, report.join("engine-before-restart.json"))?;
        fs::rename(
            report.join("engine.err"),
            report.join("engine-before-restart.err"),
        )?;
        let replacement = self.start_engine(report, false).await?;
        let after: serde_json::Value =
            serde_json::from_slice(&fs::read(report.join("engine-ready.json"))?)?;
        if before["runtime_id"].as_str().is_none()
            || before["runtime_id"] != after["runtime_id"]
            || before["epoch"].as_str().is_none()
            || after["epoch"].as_str().is_none()
            || before["epoch"] == after["epoch"]
            || self.root.join("native-codex/resume-argv").try_exists()?
        {
            return Err("agent resume requires a fresh epoch and an explicit resume action".into());
        }
        if self.pi_resume.is_some() {
            fs::write(self.root.join("pi-restart-request"), [])?;
            self.wait_pi_marker("pi-awaiting-action").await?;
        }
        Ok(replacement)
    }

    /// Once the probe has shown the mismatch, stop the mismatched runtime and
    /// serve the same workspace from the current engine for Retry to reach.
    pub(super) async fn replace_mismatched_engine(
        &self,
        mut mismatched: tokio::process::Child,
        report: &Path,
        deadline: Duration,
    ) -> Result<tokio::process::Child> {
        let compatible = self
            .compatible_engine
            .as_deref()
            .ok_or("the runtime mismatch fixture has no compatible engine")?;
        let shown = report.join(MISMATCH_SHOWN);
        tokio::time::timeout(deadline, async {
            while !shown.try_exists()? {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok::<_, std::io::Error>(())
        })
        .await
        .map_err(|_| "the probe never reported the runtime mismatch")??;
        stop_agent_engine(&mut mismatched).await?;
        fs::rename(
            report.join("engine-ready.json"),
            report.join("engine-mismatched-ready.json"),
        )?;
        fs::rename(
            report.join("engine.err"),
            report.join("engine-mismatched.err"),
        )?;
        let replacement = self.start_engine_from(compatible, report, false).await?;
        fs::write(report.join(COMPATIBLE_READY), [])?;
        Ok(replacement)
    }

    async fn start_engine(&self, report: &Path, seed_agent: bool) -> Result<tokio::process::Child> {
        self.start_engine_from(&self.engine, report, seed_agent)
            .await
    }

    async fn start_engine_from(
        &self,
        engine: &Path,
        report: &Path,
        seed_agent: bool,
    ) -> Result<tokio::process::Child> {
        let endpoint = WorkspacePaths::new(&self.folder, &DataPaths::new(&self.data)?)?;
        let ready = report.join("engine-ready.json");
        let mut command = tokio::process::Command::new(engine);
        command
            .arg("serve")
            .arg(&self.folder)
            .arg("--data-root")
            .arg(&self.data);
        let launcher = std::env::var("CATE_NATIVE_FIXTURE_AGENT_LAUNCHER").ok();
        if self.kind == FixtureKind::Canvas && launcher.as_deref() == Some("setup-navigation") {
            let agent = self.root.join("claude");
            let source = self.root.join("setup-navigation.c");
            fs::write(
                &source,
                br#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--version") == 0) {
        puts("2.1.311 (Claude Code)");
        return 0;
    }
    if (argc == 4 && strcmp(argv[1], "auth") == 0 &&
        strcmp(argv[2], "status") == 0 && strcmp(argv[3], "--json") == 0) {
        puts("{\"loggedIn\":false}");
        return 0;
    }
    if (argc != 3 || strcmp(argv[1], "auth") != 0 || strcmp(argv[2], "login") != 0)
        return 21;
    const char *workspace = getenv("CATE_FIXTURE_WORKSPACE");
    if (workspace == NULL || chdir(workspace) != 0)
        return 22;
    FILE *ready = fopen("setup-navigation-ready", "w");
    if (ready == NULL || fclose(ready) != 0)
        return 23;
    alarm(45);
    char input[12];
    do {
        if (fgets(input, sizeof(input), stdin) == NULL) return 24;
    } while (strcmp(input, "z\n") != 0);
    FILE *accepted = fopen("setup-navigation-input", "w");
    return accepted == NULL || fclose(accepted) != 0 ? 25 : 0;
}
"#,
            )?;
            crate::run(
                std::process::Command::new("/usr/bin/cc")
                    .arg(source)
                    .arg("-o")
                    .arg(&agent),
            )?;
            let profiles = self.root.join("setup-navigation-agent-profiles.json");
            fs::write(
                &profiles,
                serde_json::to_vec(&serde_json::json!({
                    "claude-code": {
                        "executable": agent,
                        "environment": { "CATE_FIXTURE_WORKSPACE": self.folder },
                        "hook_bridge": null
                    }
                }))?,
            )?;
            command.arg("--agent-profiles").arg(profiles);
        }
        if self.kind == FixtureKind::Canvas && launcher.as_deref() == Some("hooks-off") {
            let agent = self.root.join("claude");
            let source = self.root.join("hooks-off-agent.c");
            fs::write(
                &source,
                br#"#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int main(void) {
    const char *workspace = getenv("CATE_FIXTURE_WORKSPACE");
    if (workspace == NULL || chdir(workspace) != 0) return 29;
    FILE *ready = fopen("hooks-off-agent-ready", "w");
    if (ready == NULL) return 30;
    fprintf(ready, "%d", getpid());
    if (fclose(ready) != 0) return 30;
    for (int attempt = 0; attempt < 800; ++attempt) {
        if (access("hooks-off-agent-release", F_OK) == 0) return 0;
        usleep(50000);
    }
    return 31;
}
"#,
            )?;
            crate::run(
                std::process::Command::new("/usr/bin/cc")
                    .arg(&source)
                    .arg("-o")
                    .arg(&agent),
            )?;
            let profiles = self.root.join("hooks-off-agent-profiles.json");
            fs::write(
                &profiles,
                serde_json::to_vec(&serde_json::json!({
                    "claude-code": {
                        "executable": agent,
                        "environment": { "CATE_FIXTURE_WORKSPACE": self.folder },
                        "hook_bridge": null
                    }
                }))?,
            )?;
            command.arg("--agent-profiles").arg(profiles);
        }
        if self.review_harness.is_some() {
            command
                .arg("--agent-profiles")
                .arg(self.root.join("review-agent-profiles.json"));
        }
        if self.resume_harness.is_some() || self.pi_resume.is_some() {
            command
                .arg("--agent-profiles")
                .arg(self.root.join("resume-agent-profiles.json"));
        }
        let script = match self.kind {
            FixtureKind::Terminal | FixtureKind::RuntimeLifecycle => Some(concat!(
                "--shell-arg=initial=$(/bin/stty size); printf 'CATEPTYREADY\\n'; IFS= read -r line; ",
                "if [ \"$line\" = a ] && [ \"$initial\" = '24 80' ] && ",
                "[ \"$(/bin/stty size)\" = \"$initial\" ]; then printf 'CATEPTYTYPED\\n'; ",
                "for attempt in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do ",
                "current=$(/bin/stty size); if [ -n \"$current\" ] && [ \"$current\" != \"$initial\" ]; then ",
                "printf 'Terminal resized\\n%s\\n' \"$current\"; break; fi; /bin/sleep 0.25; done; fi; ",
                "IFS= read -r keep; if [ \"$keep\" = s ]; then ",
                "printf 'CATEEARLY ZEBRA\\n'; line=0; ",
                "while [ \"$line\" -lt 48 ]; do printf 'fixture history %s\\n' \"$line\"; line=$((line + 1)); done; ",
                "printf 'CATELIVE ZEBRA\\n'; set -- $(/bin/stty size); line=0; ",
                "while [ \"$line\" -lt \"$(($1 - 3))\" ]; do printf '\\n'; line=$((line + 1)); done; fi; ",
                "IFS= read -r keep; if [ \"$keep\" = f ]; then printf 'CATEPTYRESTORED\\n'; fi; ",
                "IFS= read -r keep",
            )),
            FixtureKind::TerminalMouse => Some(concat!(
                "--shell-arg=/bin/stty -icanon -echo min 0 time 250 || exit; ",
                "printf '\\033[?1000h\\033[?1006hCATEPTYREADY\\n'; ",
                "received=$(/bin/dd bs=1 count=18 2>/dev/null); ",
                "expected=$(printf '\\033[<0;1;1M\\033[<0;1;1m'); ",
                // Mouse reporting off, caret at the fourth cell of row 1.
                "if [ \"$received\" = \"$expected\" ]; then ",
                "printf '\\033[?1006l\\033[?1000lCATEPTYMOUSE\\n\\033[1;4H'; ",
                "elif [ -z \"$received\" ]; then printf 'CATEPTYNONE\\n'; ",
                "elif [ \"${#received}\" -lt 18 ]; then printf 'CATEPTYPARTIAL\\n'; ",
                "else printf 'CATEPTYWRONG\\n'; fi; ",
                // Option-click on the first cell walks the caret three cells left.
                "received=$(/bin/dd bs=1 count=9 2>/dev/null); ",
                "if [ \"$received\" = \"$(printf '\\033[D\\033[D\\033[D')\" ]; then ",
                "printf '\\033[4;1HCATEPTYALTCLICK\\n'; ",
                "else printf '\\033[4;1HCATEPTYALTMISMATCH\\n'; fi; ",
                "/bin/stty sane; IFS= read -r keep",
            )),
            FixtureKind::TerminalLink => Some(concat!(
                "--shell-arg=/bin/stty -icanon -echo min 1 time 0 || exit 1; ",
                "origin=$(/bin/cat \"$HOME/terminal-link-origin\") || exit 1; ",
                "link() { printf '\\033[1;1H\\033[2K\\033]8;id=%s;%s/%s\\033\\\\%s\\033]8;;\\033\\\\' ",
                "\"$1\" \"$origin\" \"$1\" \"$2\"; }; ",
                "printf '\\033[?25l\\033[?1004h'; link original 'Link ready'; ",
                "focus=$(/bin/dd bs=1 count=3 2>/dev/null); ",
                "[ \"$focus\" = \"$(printf '\\033[I')\" ] || exit 1; ",
                "link replaced 'Link replaced'; ",
                "key=$(/bin/dd bs=1 count=1 2>/dev/null); [ \"$key\" = a ] || exit 1; ",
                "link accepted 'Link accepted'; ",
                // A link off this machine (RFC 6666 discard-only address)
                // asks where to open; the probe never picks the system browser.
                // Focus reports from the Browser opening are skipped.
                "while key=$(/bin/dd bs=1 count=1 2>/dev/null); [ -n \"$key\" ] || exit 1; ",
                "[ \"$key\" != b ]; do :; done; ",
                "printf '\\033[1;1H\\033[2K\\033]8;id=external;http://[100::1]/external\\033\\\\",
                "Link external\\033]8;;\\033\\\\'; IFS= read -r keep",
            )),
            FixtureKind::TerminalKeyboard => Some(concat!(
                // The probe's first key may come long after READY: wait for
                // its first byte, then give the other 17 bytes of the pair
                // 5 s (reading one more would always wait out the timeout).
                "--shell-arg=/bin/stty -isig -icanon -echo min 1 time 0 || exit; ",
                "printf '\\033[>31uCATEPTYREADY\\n'; ",
                "first=$(/bin/dd bs=1 count=1 2>/dev/null); ",
                "/bin/stty min 0 time 50 || exit; ",
                "received=$first$(/bin/dd bs=1 count=17 2>/dev/null); ",
                "expected=$(printf '\\033[99;5:1u\\033[99;5:3u'); ",
                "printf '\\033[<u'; ",
                "if [ \"$received\" = \"$expected\" ]; then printf 'CATEPTYKEYPAIR\\n'; ",
                "else printf 'CATEPTYKEYMISMATCH\\n'; fi; ",
                // Without Kitty modes Shift-Return is legacy CSI u.
                "/bin/stty -icanon -echo min 1 time 0 || exit; ",
                "received=$(/bin/dd bs=1 count=7 2>/dev/null); ",
                "if [ \"$received\" = \"$(printf '\\033[13;2u')\" ]; then printf 'CATEPTYSHIFTENTER\\n'; ",
                "else printf 'CATEPTYSHIFTMISMATCH\\n'; fi; ",
                "/bin/stty sane; IFS= read -r keep",
            )),
            FixtureKind::TerminalFit => Some(concat!(
                "--shell-arg=initial=$(/bin/stty size) || exit; ",
                "[ \"$initial\" = '24 80' ] || exit 1; printf 'CATEPTYREADY\\n'; ",
                "while [ ! -f \"$HOME/terminal-fit-request\" ]; do ",
                "current=$(/bin/stty size) || exit; ",
                "if [ \"$current\" != \"$initial\" ]; then ",
                "printf '%s\\n' \"$current\" > \"$HOME/terminal-fit-unexpected\"; exit 1; fi; ",
                "if [ -f \"$HOME/terminal-fit-window\" ] && [ ! -f \"$HOME/terminal-fit-unchanged\" ]; then ",
                "printf '%s\\n' \"$current\" > \"$HOME/terminal-fit-unchanged\" || exit; fi; ",
                "/bin/sleep 0.10; done; ",
                "while :; do current=$(/bin/stty size) || exit; ",
                "if [ \"$current\" != \"$initial\" ]; then ",
                "printf '%s\\n' \"$current\" > \"$HOME/terminal-fit-applied\" || exit; ",
                "printf 'CATEPTYFITTED\\n'; break; fi; /bin/sleep 0.10; done; IFS= read -r keep",
            )),
            FixtureKind::TerminalContinuation => Some(concat!(
                "--shell-arg=/bin/stty -icanon -echo -icrnl -inlcr -igncr min 1 time 0 || exit 1; ",
                "printf x >> \"$HOME/terminal-shell-runs\" || exit 1; ",
                "printf 'CATESHELLREADY\\n'; ",
                "/bin/dd bs=1 count=2 > \"$HOME/terminal-shell-input\" 2>/dev/null || exit 1; ",
                "/bin/stty min 0 time 5 || exit 1; ",
                "/bin/dd bs=1 count=32 >> \"$HOME/terminal-shell-input\" 2>/dev/null || exit 1; ",
                "printf 'CATESHELLRECEIVED\\n'",
            )),
            // Files' "Open in Integrated Terminal" shell records the first
            // input it receives: a Files row dropped on it pastes its path.
            FixtureKind::Files => Some(concat!(
                "--shell-arg=/bin/stty -icanon -echo min 0 time 20 || exit 1; ",
                ": > \"$HOME/files-terminal-ready\" || exit 1; printf 'CATEFILESTERMINAL\\n'; ",
                "while [ ! -s \"$HOME/files-terminal-drop.part\" ]; do ",
                "/bin/dd bs=1 count=4096 of=\"$HOME/files-terminal-drop.part\" 2>/dev/null || exit 1; done; ",
                "/bin/mv \"$HOME/files-terminal-drop.part\" \"$HOME/files-terminal-drop\" || exit 1; ",
                "IFS= read -r keep",
            )),
            _ => None,
        };
        if self.kind == FixtureKind::Canvas
            && let Ok(mode) = std::env::var("CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE")
        {
            let cli = std::env::var("CATE_NATIVE_FIXTURE_BROWSER_CLI")
                .map_err(|_| "the Browser PTY fixture requires an explicit cate executable")?;
            if !Path::new(&cli).is_absolute() || !matches!(mode.as_str(), "actions" | "snapshot") {
                return Err("invalid Browser PTY fixture arguments".into());
            }
            command
                .args(["--shell", "/bin/sh", "--shell-home"])
                .arg(&self.root)
                .args([
                    "--shell-arg=-c",
                    concat!(
                        "--shell-arg=",
                        include_str!(
                            "../../../fixtures/browser-surface/launch/phase2_cate_cli_actions_fixture.sh"
                        )
                    ),
                    "--shell-arg=browser-cli-fixture",
                ])
                .arg(format!("--shell-arg={cli}"))
                .arg(format!("--shell-arg={mode}"));
        } else if let Some(script) = script {
            command
                .args(["--shell", "/bin/sh", "--shell-home"])
                .arg(&self.root)
                .args(["--shell-arg=-c", script]);
        } else if self.kind == FixtureKind::Canvas {
            // A runtime without a shell profile refuses every terminal launch
            // (ShellUnavailable), so a new terminal never goes live.
            command
                .args(["--shell", "/bin/sh", "--shell-home"])
                .arg(&self.root)
                .arg("--shell-env=PATH=/usr/bin:/bin");
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(fs::File::create(&ready)?)
            .stderr(fs::File::create(report.join("engine.err"))?)
            .kill_on_drop(true)
            .spawn()?;
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                if let Some(status) = child.try_wait()? {
                    return Err(format!(
                        "desktop fixture engine exited before readiness ({status})"
                    )
                    .into());
                }
                let bytes = fs::read(&ready)?;
                if bytes.last() == Some(&b'\n')
                    && serde_json::from_slice::<serde_json::Value>(&bytes)?
                        .get("runtime_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(endpoint.runtime_id())
                {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await??;
        let catalog_gate = match (self.kind, launcher.as_deref()) {
            (FixtureKind::Canvas, Some("1")) => Some("verify_native_empty_agent_catalog"),
            (FixtureKind::Canvas, Some("hooks-off")) => Some("prepare_native_agent_hooks_off"),
            _ => None,
        };
        if let Some(gate) = catalog_gate {
            crate::run(
                std::process::Command::new(&self.seed)
                    .args(["--ignored", "--exact", "--nocapture", gate])
                    .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                    .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &self.folder)
                    .stdout(fs::File::create(report.join("agent-catalog.log"))?),
            )?;
        }
        if self.kind == FixtureKind::TerminalContinuation {
            let mut source = tokio::process::Command::new(&self.seed)
                .args([
                    "--ignored",
                    "--exact",
                    "terminal_continuation::launch_native_desktop_command_fixture",
                ])
                .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &self.folder)
                .stdin(Stdio::null())
                .stdout(fs::File::create(report.join("terminal-command.log"))?)
                .stderr(fs::File::create(report.join("terminal-command.err"))?)
                .kill_on_drop(true)
                .spawn()?;
            let status = tokio::time::timeout(Duration::from_secs(6), source.wait()).await??;
            if !status.success() {
                return Err(
                    format!("native terminal source command fixture exited ({status})").into(),
                );
            }
        }
        if let Some(harness) = &self.review_harness {
            let mut source = tokio::process::Command::new(harness)
                .args([
                    "--ignored",
                    "--exact",
                    "agent_edit_history::start_native_desktop_review_source",
                ])
                .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                .stdin(Stdio::null())
                .stdout(fs::File::create(report.join("review-agent.log"))?)
                .stderr(fs::File::create(report.join("review-agent.err"))?)
                .kill_on_drop(true)
                .spawn()?;
            let status = tokio::time::timeout(Duration::from_secs(6), source.wait()).await??;
            if !status.success() {
                return Err(format!("native live Review fixture source exited ({status})").into());
            }
        }
        if seed_agent && self.pi_resume.is_some() {
            fs::write(self.root.join("pi-source-request"), [])?;
            self.wait_pi_marker("pi-source-exited").await?;
        }
        if seed_agent && let Some(harness) = &self.resume_harness {
            let mut source = tokio::process::Command::new(harness)
                .args([
                    "--ignored",
                    "--exact",
                    "native_resume::start_native_desktop_resume_source",
                ])
                .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                .stdin(Stdio::null())
                .stdout(fs::File::create(report.join("resume-agent.log"))?)
                .stderr(fs::File::create(report.join("resume-agent.err"))?)
                .kill_on_drop(true)
                .spawn()?;
            let status = tokio::time::timeout(Duration::from_secs(12), source.wait()).await??;
            if !status.success() {
                return Err(format!("native resume fixture source exited ({status})").into());
            }
        }
        Ok(child)
    }
}

fn fixture_git(root: &Path, args: &[&str]) -> Result {
    crate::run(
        std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .arg("-C")
            .arg(root)
            .args(args),
    )
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(child) = &mut self.pi_resume {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        if let Err(error) = fs::remove_dir_all(&self.root) {
            eprintln!("Removing private desktop workspace fixture: {error}");
        }
    }
}

pub(super) async fn stop_agent_engine(engine: &mut tokio::process::Child) -> Result {
    use rustix::process::{Pid, Signal, kill_process};

    let pid = engine
        .id()
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(Pid::from_raw)
        .ok_or("the agent fixture engine is no longer owned")?;
    kill_process(pid, Signal::TERM)?;
    if !tokio::time::timeout(Duration::from_secs(5), engine.wait())
        .await??
        .success()
    {
        return Err("the agent fixture engine did not shut down cleanly".into());
    }
    Ok(())
}
