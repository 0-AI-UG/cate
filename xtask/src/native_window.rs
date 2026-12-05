use crate::{Result, root};
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

mod diagnostics;
mod workspace;

#[derive(Clone, Copy)]
enum BrowserPanelMode {
    Release,
    Development,
    EditorWheelRouting,
    TitleDrag,
    AddressDrag,
    TabClose,
    Concurrent,
}

#[derive(Clone, Copy)]
pub(crate) enum RepositoryMode {
    Review,
    History,
    WorktreeIntegration,
    /// The worktree-integration fixture, driven from the canvas.
    CanvasWorktrees,
}

#[derive(Clone, Copy)]
enum FilesProbe {
    Workspace,
    EditorCloseChoices,
    EditorConflict,
    SearchGroups,
    SavePathDialog,
}

#[derive(Clone, Copy)]
enum WindowMode {
    Probe,
    ProbeInput,
    Desktop,
    DesktopInput,
    DesktopWorkspace,
    DesktopWorkspaceHistory,
    DesktopRuntimeLifecycle,
    DesktopRemotePicker,
    DesktopWarnings,
    DesktopTerminal,
    DesktopTerminalMouse,
    DesktopTerminalLink,
    DesktopTerminalKeyboard,
    DesktopTerminalFit,
    DesktopTerminalContinuation,
    DesktopAgentResume {
        restart: bool,
        pi: bool,
    },
    DesktopRepository(RepositoryMode),
    DesktopFiles(FilesProbe),
    DesktopPdf,
    /// A native file drop onto a Files directory row, or onto the canvas.
    DesktopFileDrop {
        canvas: bool,
    },
    DesktopEditorClients,
    DesktopMarkdownPreview(&'static str),
    DesktopBrowserLibrary,
    DesktopBrowserPanel(BrowserPanelMode),
    DesktopEngineRecovery,
    DesktopPower,
    DesktopSkillSources,
    DesktopReview,
    DesktopRelations,
    DesktopShell,
    /// File > New Window, Help > Show Tutorial and Settings › Sidebar.
    DesktopAppShell,
    DesktopDock,
    /// A runtime at another wire version, then Retry once it is replaced.
    DesktopRuntimeMismatch,
}

pub(crate) fn verify(bundle: &Path, input: bool) -> Result {
    verify_bundle(
        bundle,
        if input {
            WindowMode::ProbeInput
        } else {
            WindowMode::Probe
        },
    )
}

pub(crate) fn verify_desktop(bundle: &Path, input: bool) -> Result {
    verify_bundle(
        bundle,
        if input {
            WindowMode::DesktopInput
        } else {
            WindowMode::Desktop
        },
    )
}

pub(crate) fn verify_workspace(bundle: &Path, terminal: bool) -> Result {
    let mode = if terminal {
        WindowMode::DesktopTerminal
    } else {
        WindowMode::DesktopWorkspace
    };
    verify_bundle(bundle, mode)
}

pub(crate) fn verify_repository(bundle: &Path, mode: RepositoryMode) -> Result {
    verify_bundle(bundle, WindowMode::DesktopRepository(mode))
}

pub(crate) fn verify_workspace_history(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopWorkspaceHistory)
}

pub(crate) fn verify_runtime_lifecycle(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopRuntimeLifecycle)
}

pub(crate) fn verify_remote_picker(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopRemotePicker)
}

pub(crate) fn verify_terminal_mouse(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopTerminalMouse)
}

pub(crate) fn verify_terminal_link(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopTerminalLink)
}

pub(crate) fn verify_terminal_keyboard(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopTerminalKeyboard)
}

pub(crate) fn verify_terminal_fit(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopTerminalFit)
}

pub(crate) fn verify_terminal_continuation(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopTerminalContinuation)
}

pub(crate) fn verify_agent_resume(bundle: &Path, restart: bool) -> Result {
    verify_bundle(
        bundle,
        WindowMode::DesktopAgentResume { restart, pi: false },
    )
}

pub(crate) fn verify_pi_agent_resume(bundle: &Path) -> Result {
    verify_bundle(
        bundle,
        WindowMode::DesktopAgentResume {
            restart: true,
            pi: true,
        },
    )
}

pub(crate) fn verify_files(bundle: &Path, conflicts: bool) -> Result {
    let probe = if conflicts {
        FilesProbe::EditorConflict
    } else if std::env::var("CATE_NATIVE_SAVE_PATH_DIALOG").as_deref() == Ok("1") {
        FilesProbe::SavePathDialog
    } else if std::env::var("CATE_NATIVE_EDITOR_CLOSE_CHOICES").as_deref() == Ok("1") {
        FilesProbe::EditorCloseChoices
    } else {
        FilesProbe::Workspace
    };
    verify_bundle(bundle, WindowMode::DesktopFiles(probe))
}

pub(crate) fn verify_file_search_groups(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopFiles(FilesProbe::SearchGroups))
}

pub(crate) fn verify_file_drop(bundle: &Path, canvas: bool) -> Result {
    verify_bundle(bundle, WindowMode::DesktopFileDrop { canvas })
}

pub(crate) fn verify_pdf(bundle: &Path) -> Result {
    use crate::assets::{PdfAssetBundle, check_pdf_for_host};

    let bundle = bundle.canonicalize()?;
    let resources = bundle.join("Contents/Resources");
    let servo = resources.join("servo");
    let bundle_kind = match fs::symlink_metadata(&servo) {
        Ok(metadata) if metadata.is_dir() => {
            let development = bundle
                .file_name()
                .is_some_and(|name| name == "Cate Dev.app");
            crate::desktop_bundle::servo::installed_pdf_assets(&servo, development)?
        }
        Ok(_) => return Err("expected a real installed Servo stage directory".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => PdfAssetBundle::Stock,
        Err(error) => return Err(error.into()),
    };
    if std::env::var_os("CATE_NATIVE_LARGE_PDF_FIXTURE").is_some()
        && bundle_kind == PdfAssetBundle::Stock
    {
        return Err("the large PDF fixture requires a paired bounded host and asset stage".into());
    }
    check_pdf_for_host(&resources.join("pdf"), bundle_kind)?;
    verify_bundle(&bundle, WindowMode::DesktopPdf)
}

pub(crate) fn verify_editor_clients(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopEditorClients)
}

pub(crate) fn verify_markdown_preview(bundle: &Path) -> Result {
    for container in ["plain", "list", "quote", "link"] {
        verify_bundle(bundle, WindowMode::DesktopMarkdownPreview(container))?;
    }
    Ok(())
}

pub(crate) fn verify_browser_library(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopBrowserLibrary)
}

pub(crate) fn verify_browser_panel(bundle: &Path) -> Result {
    crate::run(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "-R=anchor apple generic and identifier \"com.cate.app\" and certificate leaf[subject.OU] exists"])
            .arg(bundle),
    )?;
    verify_bundle(
        bundle,
        WindowMode::DesktopBrowserPanel(BrowserPanelMode::Release),
    )
}

pub(crate) fn verify_browser_panel_dev(bundle: &Path) -> Result {
    verify_development_browser_panel(bundle, BrowserPanelMode::Development)
}

pub(crate) fn verify_browser_wheel_routing(bundle: &Path) -> Result {
    verify_development_browser_panel(bundle, BrowserPanelMode::EditorWheelRouting)
}

pub(crate) fn verify_browser_title_drag(bundle: &Path) -> Result {
    verify_development_browser_panel(bundle, BrowserPanelMode::TitleDrag)
}

pub(crate) fn verify_browser_address_drag(bundle: &Path) -> Result {
    verify_development_browser_panel(bundle, BrowserPanelMode::AddressDrag)
}

pub(crate) fn verify_browser_tab_close(bundle: &Path) -> Result {
    verify_development_browser_panel(bundle, BrowserPanelMode::TabClose)
}

pub(crate) fn verify_browser_concurrent(bundle: &Path) -> Result {
    verify_development_browser_panel(bundle, BrowserPanelMode::Concurrent)
}

fn verify_development_browser_panel(bundle: &Path, mode: BrowserPanelMode) -> Result {
    if !fs::symlink_metadata(bundle)?.is_dir() {
        return Err("expected the private run's Cate Dev.app directory".into());
    }
    let bundle = bundle.canonicalize()?;
    let dev = root().canonicalize()?.join("target/dev");
    let run = bundle
        .parent()
        .filter(|run| run.parent() == Some(dev.as_path()))
        .ok_or("the development Browser fixture requires target/dev/<run>/Cate Dev.app")?;
    let id = run
        .file_name()
        .and_then(|id| id.to_str())
        .filter(|id| {
            id.len() == 8
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or("expected an eight-digit hexadecimal development run ID")?;
    if bundle.file_name().and_then(|name| name.to_str()) != Some("Cate Dev.app") {
        return Err("expected the private run's Cate Dev.app directory".into());
    }
    let uid = rustix::process::geteuid().as_raw();
    for directory in [run, bundle.as_path()] {
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o777 != 0o700 {
            return Err("the development run and Cate Dev.app must be owner-private".into());
        }
    }
    let broker = bundle.join("Contents/XPCServices/CateBrowserBroker.xpc");
    let host = bundle.join("Contents/MacOS/cate-browser-host");
    for executable in [
        bundle.join("Contents/MacOS/cate-desktop"),
        broker.join("Contents/MacOS/cate-browser-broker"),
        host.clone(),
    ] {
        let metadata = fs::symlink_metadata(&executable)?;
        if !metadata.is_file()
            || metadata.uid() != uid
            || metadata.mode() & 0o111 == 0
            || executable.canonicalize()? != executable
        {
            return Err(format!("expected an owned executable at {}", executable.display()).into());
        }
    }
    crate::run(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&bundle),
    )?;
    let identifier = format!("dev.cate.development.run-{id}");
    for (signed, expected_id) in [
        (&bundle, Some(identifier.as_str())),
        (&broker, Some("com.cate.app.browser-broker")),
        (&host, None),
    ] {
        let display = Command::new("/usr/bin/codesign")
            .args(["--display", "--verbose=4"])
            .arg(signed)
            .output()?;
        let details = String::from_utf8_lossy(&display.stderr);
        if !display.status.success()
            || !details.lines().any(|line| line == "Signature=adhoc")
            || expected_id.is_some_and(|id| {
                !details
                    .lines()
                    .any(|line| line.strip_prefix("Identifier=") == Some(id))
            })
        {
            return Err(format!(
                "unexpected development code signature on {}",
                signed.display()
            )
            .into());
        }
    }
    let info = bundle.join("Contents/Info.plist");
    for (key, kind, expected) in [
        ("CFBundleIdentifier", "string", identifier.as_str()),
        ("CateAllowAdHocBrowserBroker", "bool", "true"),
    ] {
        let output = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-expect", kind])
            .arg(&info)
            .output()?;
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != expected {
            return Err(format!("invalid development app's {key}").into());
        }
    }
    verify_bundle(&bundle, WindowMode::DesktopBrowserPanel(mode))
}

pub(crate) fn verify_engine_recovery(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopEngineRecovery)
}

pub(crate) fn verify_power(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopPower)
}

pub(crate) fn verify_skill_sources(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopSkillSources)
}

pub(crate) fn verify_warnings(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopWarnings)
}

pub(crate) fn verify_review(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopReview)
}

pub(crate) fn verify_relations(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopRelations)
}

pub(crate) fn verify_dock(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopDock)
}

pub(crate) fn verify_shell(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopShell)
}

pub(crate) fn verify_app_shell(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopAppShell)
}

pub(crate) fn verify_runtime_mismatch(bundle: &Path) -> Result {
    verify_bundle(bundle, WindowMode::DesktopRuntimeMismatch)
}

fn verify_bundle(bundle: &Path, mode: WindowMode) -> Result {
    let bundle = bundle.canonicalize()?;
    let executable = bundle.join(match mode {
        WindowMode::Desktop
        | WindowMode::DesktopInput
        | WindowMode::DesktopWorkspace
        | WindowMode::DesktopWorkspaceHistory
        | WindowMode::DesktopRuntimeLifecycle
        | WindowMode::DesktopRemotePicker
        | WindowMode::DesktopWarnings
        | WindowMode::DesktopTerminal
        | WindowMode::DesktopTerminalMouse
        | WindowMode::DesktopTerminalLink
        | WindowMode::DesktopTerminalKeyboard
        | WindowMode::DesktopTerminalFit
        | WindowMode::DesktopTerminalContinuation
        | WindowMode::DesktopAgentResume { .. }
        | WindowMode::DesktopRepository(_)
        | WindowMode::DesktopFiles(_)
        | WindowMode::DesktopPdf
        | WindowMode::DesktopFileDrop { .. }
        | WindowMode::DesktopEditorClients
        | WindowMode::DesktopMarkdownPreview(_)
        | WindowMode::DesktopEngineRecovery
        | WindowMode::DesktopPower
        | WindowMode::DesktopSkillSources
        | WindowMode::DesktopReview
        | WindowMode::DesktopRelations
        | WindowMode::DesktopDock
        | WindowMode::DesktopShell
        | WindowMode::DesktopAppShell
        | WindowMode::DesktopRuntimeMismatch
        | WindowMode::DesktopBrowserLibrary
        | WindowMode::DesktopBrowserPanel(_) => "Contents/MacOS/cate-desktop",
        _ => "Contents/MacOS/gpui_window_probe",
    });
    if !executable.is_file() {
        return Err(
            "expected a signed app bundle containing the selected desktop executable".into(),
        );
    }
    crate::run(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&bundle),
    )?;

    let mut nonce = [0; 8];
    cate_foundation::fill_random(&mut nonce)?;
    let run = format!("run-{:016x}", u64::from_le_bytes(nonce));
    let reports = root().join("reports/native-window");
    fs::create_dir_all(&reports)?;
    let report = reports.join(&run);
    fs::DirBuilder::new().mode(0o700).create(&report)?;
    let scratch = root().join("target").join(format!("native-window-{run}"));
    fs::DirBuilder::new().mode(0o700).create(&scratch)?;
    eprintln!("Native window evidence in {}", report.display());

    let result = (|| {
        let private_name = match mode {
            WindowMode::DesktopEditorClients => Some("Editor Fixture.app"),
            WindowMode::DesktopRelations => Some("Relations Fixture.app"),
            _ => None,
        };
        if let Some(name) = private_name {
            let private_bundle = scratch.join(name);
            crate::run(
                Command::new("/usr/bin/ditto")
                    .arg(&bundle)
                    .arg(&private_bundle),
            )?;
            crate::run(
                Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(&private_bundle),
            )?;
            build_and_run(
                &private_bundle.join("Contents/MacOS/cate-desktop"),
                &scratch,
                &report,
                mode,
            )
        } else {
            build_and_run(&executable, &scratch, &report, mode)
        }
    })();
    let cleanup = fs::remove_dir_all(scratch);
    result?;
    cleanup?;
    Ok(())
}

/// A fresh device shows the first-run tour over every window; the probes
/// start as a device that has finished it. The app shell probe replays it
/// with Help > Show Tutorial.
fn seed_completed_onboarding(data: &Path) -> Result {
    use std::io::Write as _;
    let device = data.join("device");
    cate_foundation::prepare_private_directory(&device)?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(device.join("ui-state.json"))
    {
        Ok(mut file) => {
            file.write_all(br#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#)?;
            file.sync_all()?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn prepare_capture_helper(scratch: &Path, helper: &Path) -> Result {
    use sha2::{Digest, Sha256};

    let source = root().join("crates/cate-desktop/tests/e2e/native");
    let snapshot = scratch.join("swift");
    fs::create_dir(&snapshot)?;
    let mut compile = Command::new("/usr/bin/xcrun");
    compile
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(scratch.join("modules"));
    let cache = std::env::var_os("CATE_NATIVE_FIXTURE_SWIFT_CACHE");
    let mut digest = Sha256::new();
    if cache.is_some() {
        let toolchain = Command::new("/usr/bin/xcrun")
            .args(["--sdk", "macosx", "swiftc", "--version"])
            .output()?;
        if !toolchain.status.success() {
            return Err("could not identify the native probe Swift compiler".into());
        }
        digest.update(toolchain.stdout);
    }
    // Keep Swift's inputs stable while other lanes edit their probes.
    for name in [
        "macos_window_probe.swift",
        "macos_probe_input.swift",
        "macos_probe_files_pagination.swift",
        "macos_probe_files_selection.swift",
        "macos_probe_pdf.swift",
        "macos_probe_file_drop.swift",
        "macos_probe_canvas_drop.swift",
        "macos_probe_canvas_worktrees.swift",
        "macos_probe_editor_preview.swift",
        "macos_probe_editor_clients.swift",
        "macos_probe_engine_recovery.swift",
        "macos_probe_workspace_power.swift",
        "macos_probe_skill_sources.swift",
        "macos_probe_review.swift",
        "macos_probe_relations.swift",
        "macos_probe_dock.swift",
        "macos_probe_shell.swift",
        "macos_probe_app_shell.swift",
        "macos_probe_onboarding.swift",
        "macos_probe_sidebar_settings.swift",
        "macos_probe_runtime_mismatch.swift",
        "macos_probe_browser_panel.swift",
        "macos_probe_browser_drag.swift",
        "macos_probe_browser_tabs.swift",
    ] {
        let input = snapshot.join(name);
        fs::copy(source.join(name), &input)?;
        if cache.is_some() {
            digest.update(name);
            digest.update(Sha256::digest(fs::read(&input)?));
        }
        compile.arg(input);
    }
    let cached = cache.map(|path| {
        let fingerprint = cate_foundation::sha256_hex_digest(digest.finalize().into());
        Path::new(&path).join(format!("capture-v1-{fingerprint}"))
    });
    if let Some(path) = &cached
        && path.is_file()
    {
        fs::copy(path, helper)?;
        return Ok(());
    }
    crate::run(compile.arg("-o").arg(helper))?;
    if let Some(path) = cached {
        let directory = path.parent().expect("cache file has a parent");
        cate_foundation::prepare_private_directory(directory)?;
        let temporary = directory.join(scratch.file_name().expect("native probe scratch name"));
        fs::copy(helper, &temporary)?;
        fs::rename(temporary, path)?;
    }
    Ok(())
}

fn build_and_run(executable: &Path, scratch: &Path, report: &Path, mode: WindowMode) -> Result {
    let fixture = match mode {
        WindowMode::DesktopBrowserPanel(BrowserPanelMode::EditorWheelRouting) => {
            Some(workspace::FixtureKind::BrowserWheelRouting)
        }
        WindowMode::DesktopBrowserPanel(
            BrowserPanelMode::TitleDrag
            | BrowserPanelMode::AddressDrag
            | BrowserPanelMode::TabClose,
        ) => Some(workspace::FixtureKind::BrowserDrag),
        WindowMode::DesktopBrowserPanel(BrowserPanelMode::Concurrent) => {
            Some(workspace::FixtureKind::BrowserConcurrent)
        }
        WindowMode::DesktopWorkspace
        | WindowMode::DesktopBrowserPanel(_)
        | WindowMode::DesktopWorkspaceHistory
        | WindowMode::DesktopPower
        | WindowMode::DesktopRelations
        | WindowMode::DesktopShell
        | WindowMode::DesktopAppShell
        | WindowMode::DesktopSkillSources => Some(workspace::FixtureKind::Canvas),
        WindowMode::DesktopDock => Some(workspace::FixtureKind::EmptyDock),
        WindowMode::DesktopRuntimeMismatch => Some(workspace::FixtureKind::RuntimeMismatch),
        WindowMode::DesktopBrowserLibrary => Some(workspace::FixtureKind::BrowserLibrary),
        WindowMode::DesktopTerminal => Some(workspace::FixtureKind::Terminal),
        WindowMode::DesktopRuntimeLifecycle => Some(workspace::FixtureKind::RuntimeLifecycle),
        WindowMode::DesktopRemotePicker => Some(workspace::FixtureKind::RemotePicker),
        WindowMode::DesktopTerminalMouse => Some(workspace::FixtureKind::TerminalMouse),
        WindowMode::DesktopTerminalLink => Some(workspace::FixtureKind::TerminalLink),
        WindowMode::DesktopTerminalKeyboard => Some(workspace::FixtureKind::TerminalKeyboard),
        WindowMode::DesktopTerminalFit => Some(workspace::FixtureKind::TerminalFit),
        WindowMode::DesktopTerminalContinuation => {
            Some(workspace::FixtureKind::TerminalContinuation)
        }
        WindowMode::DesktopAgentResume { pi, .. } => Some(if pi {
            workspace::FixtureKind::PiAgentResume
        } else {
            workspace::FixtureKind::AgentResume
        }),
        WindowMode::DesktopRepository(
            RepositoryMode::WorktreeIntegration | RepositoryMode::CanvasWorktrees,
        ) => Some(workspace::FixtureKind::WorktreeIntegration),
        WindowMode::DesktopRepository(_) => Some(workspace::FixtureKind::Repository),
        WindowMode::DesktopFiles(_)
        | WindowMode::DesktopPdf
        | WindowMode::DesktopFileDrop { .. }
        | WindowMode::DesktopEditorClients => Some(workspace::FixtureKind::Files),
        WindowMode::DesktopMarkdownPreview(container) => {
            Some(workspace::FixtureKind::MarkdownPreview(container))
        }
        WindowMode::DesktopWarnings => Some(workspace::FixtureKind::Warnings),
        WindowMode::DesktopReview => Some(workspace::FixtureKind::Review),
        WindowMode::DesktopEngineRecovery => Some(workspace::FixtureKind::EngineRecovery),
        _ => None,
    };
    let workspace = fixture
        .map(|kind| workspace::Fixture::prepare(report, kind))
        .transpose()?;
    let helper = scratch.join("capture-window");
    prepare_capture_helper(scratch, &helper)?;
    let pdf_fixture = if matches!(mode, WindowMode::DesktopPdf) {
        let path = workspace
            .as_ref()
            .ok_or("native PDF verification requires its private workspace fixture")?
            .folder
            .join("native-pdf-preview.pdf");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        if let Some(input) = std::env::var_os("CATE_NATIVE_LARGE_PDF_FIXTURE") {
            let input = std::path::PathBuf::from(input);
            let limit = u64::from(cate_protocol::file_rpc::MAX_FILE_PDF_CAPTURE_BYTES);
            let minimum = u64::from(cate_protocol::file_rpc::MAX_FILE_READ_BYTES);
            if !input.is_absolute() || !input.symlink_metadata()?.is_file() {
                return Err("large PDF fixture must name an absolute regular file".into());
            }
            let copied = io::copy(&mut fs::File::open(input)?.take(limit + 1), &mut file)?;
            if copied <= minimum || copied > limit {
                return Err("large PDF fixture must exceed the ordinary read limit and fit the capture limit".into());
            }
        } else {
            crate::run(Command::new(&helper).arg("seed-desktop-pdf").stdout(file))?;
        }
        let (_, digest) = cate_foundation::sha256_reader(fs::File::open(&path)?)?;
        let digest = cate_foundation::sha256_hex_digest(digest);
        Some((path, digest))
    } else {
        None
    };

    let outcome = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut sampler = tokio::process::Command::new(&helper);
            sampler.arg("check-sampler");
            observe(&mut sampler, report, "sampler", Duration::from_secs(3)).await?;
            let _console = crate::native_console::acquire()?;
            let mut preflight = tokio::process::Command::new(&helper);
            preflight.arg(match mode {
                WindowMode::Probe => "preflight",
                WindowMode::ProbeInput
                | WindowMode::DesktopInput
                | WindowMode::DesktopWorkspaceHistory
                | WindowMode::DesktopRuntimeLifecycle
                | WindowMode::DesktopRemotePicker
                | WindowMode::DesktopTerminal
                | WindowMode::DesktopTerminalMouse
                | WindowMode::DesktopTerminalLink
                | WindowMode::DesktopTerminalKeyboard
                | WindowMode::DesktopTerminalFit
                | WindowMode::DesktopTerminalContinuation
                | WindowMode::DesktopAgentResume { .. }
                | WindowMode::DesktopRepository(_)
                | WindowMode::DesktopFiles(_)
                | WindowMode::DesktopPdf
                | WindowMode::DesktopFileDrop { .. }
                | WindowMode::DesktopEditorClients
                | WindowMode::DesktopMarkdownPreview(_)
                | WindowMode::DesktopWarnings
                | WindowMode::DesktopEngineRecovery
                | WindowMode::DesktopPower
                | WindowMode::DesktopSkillSources
                | WindowMode::DesktopReview
                | WindowMode::DesktopRelations
                | WindowMode::DesktopDock
                | WindowMode::DesktopShell
                | WindowMode::DesktopAppShell
                | WindowMode::DesktopRuntimeMismatch
                | WindowMode::DesktopBrowserLibrary
                | WindowMode::DesktopBrowserPanel(_) => "preflight-input",
                WindowMode::Desktop | WindowMode::DesktopWorkspace => "preflight-desktop",
            });
            observe(&mut preflight, report, "preflight", Duration::from_secs(3)).await?;

            let mut engine = match &workspace {
                Some(fixture) if !matches!(mode, WindowMode::DesktopRemotePicker) => {
                    let mut engine = fixture.start(report).await?;
                    if matches!(mode, WindowMode::DesktopAgentResume { restart: true, .. }) {
                        engine = fixture.restart_agent_resume(engine, report).await?;
                    }
                    Some(engine)
                }
                Some(_) => None,
                None => None,
            };
            let mut download_relay =
                if let (WindowMode::DesktopBrowserLibrary, Some(fixture)) = (mode, &workspace) {
                    Some(fixture.start_download_relay(report).await?)
                } else {
                    None
                };
            let mut launch = tokio::process::Command::new(executable);
            let mut guest = None;
            match mode {
                WindowMode::Probe | WindowMode::ProbeInput => {
                    launch.env("CATE_NATIVE_FRAME_PROBE", "1");
                }
                WindowMode::Desktop
                | WindowMode::DesktopInput
                | WindowMode::DesktopWorkspace
                | WindowMode::DesktopWorkspaceHistory
                | WindowMode::DesktopRuntimeLifecycle
                | WindowMode::DesktopRemotePicker
                | WindowMode::DesktopWarnings
                | WindowMode::DesktopTerminal
                | WindowMode::DesktopTerminalMouse
                | WindowMode::DesktopTerminalLink
                | WindowMode::DesktopTerminalKeyboard
                | WindowMode::DesktopTerminalFit
                | WindowMode::DesktopTerminalContinuation
                | WindowMode::DesktopAgentResume { .. }
                | WindowMode::DesktopRepository(_)
                | WindowMode::DesktopFiles(_)
                | WindowMode::DesktopPdf
                | WindowMode::DesktopFileDrop { .. }
                | WindowMode::DesktopEditorClients
                | WindowMode::DesktopMarkdownPreview(_)
                | WindowMode::DesktopEngineRecovery
                | WindowMode::DesktopPower
                | WindowMode::DesktopSkillSources
                | WindowMode::DesktopReview
                | WindowMode::DesktopRelations
                | WindowMode::DesktopDock
                | WindowMode::DesktopShell
                | WindowMode::DesktopAppShell
                | WindowMode::DesktopRuntimeMismatch
                | WindowMode::DesktopBrowserLibrary
                | WindowMode::DesktopBrowserPanel(_) => {
                    let (signer, secret) = cate_foundation::SigningKey::generate()?;
                    let key = scratch.join("engine-release.spki");
                    let data = workspace.as_ref().map_or_else(
                        || scratch.join("desktop-data"),
                        |fixture| fixture.data.clone(),
                    );
                    let engines = scratch.join("desktop-engines");
                    cate_foundation::prepare_private_directory(&data)?;
                    cate_foundation::prepare_private_directory(&engines)?;
                    seed_completed_onboarding(&data)?;
                    fs::write(&key, signer.public_key())?;
                    if let (WindowMode::DesktopEngineRecovery, Some(fixture)) = (mode, &workspace) {
                        fixture.seed_engine_recovery(report, &engines, &secret)?;
                    }
                    // Opening a file from an external checkout launches that
                    // checkout's runtime from the selected engine installation.
                    if let (
                        WindowMode::DesktopRuntimeLifecycle
                        | WindowMode::DesktopRemotePicker
                        | WindowMode::DesktopRepository(RepositoryMode::Review),
                        Some(fixture),
                    ) = (mode, &workspace)
                    {
                        fixture.seed_runtime_lifecycle(report, &engines, &secret)?;
                    }
                    launch
                        .env("CATE_DESKTOP_DATA_ROOT", data)
                        .env("CATE_DESKTOP_ENGINE_ROOT", engines)
                        .env("CATE_DESKTOP_RELEASE_KEY", &key)
                        .env_remove("CATE_DESKTOP_BUNDLED_ENGINE")
                        .env_remove("CATE_DESKTOP_LEGACY_ASSETS");
                    if let Some(fixture) = &workspace {
                        if matches!(mode, WindowMode::DesktopRemotePicker) {
                            let (launcher, prompt_root) = fixture.remote_picker_launcher()?;
                            launch.env("CATE_DESKTOP_SSH", launcher);
                            launch.env("CATE_DESKTOP_SSH_PROMPT_ROOT", prompt_root);
                        } else {
                            launch.arg("--workspace").arg(&fixture.folder);
                        }
                    }
                    if matches!(mode, WindowMode::DesktopEditorClients) {
                        let data = scratch.join("guest-data");
                        let engines = scratch.join("guest-engines");
                        cate_foundation::prepare_private_directory(&data)?;
                        cate_foundation::prepare_private_directory(&engines)?;
                        seed_completed_onboarding(&data)?;
                        guest = Some(
                            tokio::process::Command::new(executable)
                                .current_dir(scratch)
                                .env("CATE_DESKTOP_DATA_ROOT", data)
                                .env("CATE_DESKTOP_ENGINE_ROOT", engines)
                                .env("CATE_DESKTOP_RELEASE_KEY", key)
                                .env_remove("CATE_DESKTOP_BUNDLED_ENGINE")
                                .env_remove("CATE_DESKTOP_LEGACY_ASSETS")
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(fs::File::create(report.join("guest.log"))?)
                                .kill_on_drop(true)
                                .spawn()?,
                        );
                    }
                }
            }
            launch.env_remove("CATE_DESKTOP_TERMINAL_STARTUP_PROBE");
            if matches!(
                mode,
                WindowMode::DesktopTerminal
                    | WindowMode::DesktopTerminalMouse
                    | WindowMode::DesktopTerminalLink
                    | WindowMode::DesktopTerminalKeyboard
                    | WindowMode::DesktopTerminalFit
            ) {
                launch.env("CATE_DESKTOP_TERMINAL_STARTUP_PROBE", "1");
            }
            let mut child = launch
                .current_dir(scratch)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(fs::File::create(report.join("probe.log"))?)
                .kill_on_drop(true)
                .spawn()?;
            let pid = child.id().expect("spawned probe PID");
            let mut probe = tokio::process::Command::new(&helper);
            let phase = match mode {
                WindowMode::Probe => "capture",
                WindowMode::ProbeInput => "input",
                WindowMode::Desktop => "desktop-capture",
                WindowMode::DesktopInput => "desktop-input",
                WindowMode::DesktopWorkspace => "desktop-workspace",
                WindowMode::DesktopWorkspaceHistory => "desktop-workspace-history",
                WindowMode::DesktopRuntimeLifecycle => "desktop-runtime-lifecycle",
                WindowMode::DesktopRemotePicker => "desktop-remote-picker",
                WindowMode::DesktopWarnings => "desktop-warnings",
                WindowMode::DesktopTerminal => "desktop-terminal",
                WindowMode::DesktopTerminalMouse => "desktop-terminal-mouse",
                WindowMode::DesktopTerminalLink => "desktop-terminal-link",
                WindowMode::DesktopTerminalKeyboard => "desktop-terminal-keyboard",
                WindowMode::DesktopTerminalFit => "desktop-terminal-fit",
                WindowMode::DesktopTerminalContinuation => "desktop-terminal-continue",
                WindowMode::DesktopAgentResume { restart: false, .. } => "desktop-agent-resume",
                WindowMode::DesktopAgentResume {
                    restart: true,
                    pi: false,
                } => "desktop-agent-resume-restart",
                WindowMode::DesktopAgentResume {
                    restart: true,
                    pi: true,
                } => "desktop-pi-resume-restart",
                WindowMode::DesktopRepository(RepositoryMode::Review) => "desktop-repository",
                WindowMode::DesktopRepository(RepositoryMode::History) => {
                    "desktop-repository-history"
                }
                WindowMode::DesktopRepository(RepositoryMode::WorktreeIntegration) => {
                    "desktop-worktree-integration"
                }
                WindowMode::DesktopRepository(RepositoryMode::CanvasWorktrees) => {
                    "desktop-canvas-worktrees"
                }
                WindowMode::DesktopFiles(FilesProbe::Workspace) => "desktop-files",
                WindowMode::DesktopFiles(FilesProbe::EditorCloseChoices) => {
                    "desktop-editor-close-choices"
                }
                WindowMode::DesktopFiles(FilesProbe::EditorConflict) => "desktop-editor-conflict",
                WindowMode::DesktopFiles(FilesProbe::SearchGroups) => "desktop-files-search-groups",
                WindowMode::DesktopFiles(FilesProbe::SavePathDialog) => "desktop-save-path-dialog",
                WindowMode::DesktopPdf => "desktop-pdf",
                WindowMode::DesktopFileDrop { canvas: false } => "desktop-file-drop",
                WindowMode::DesktopFileDrop { canvas: true } => "desktop-canvas-drop",
                WindowMode::DesktopEditorClients => "desktop-editor-clients",
                WindowMode::DesktopMarkdownPreview(_) => "desktop-markdown-preview",
                WindowMode::DesktopBrowserLibrary => "desktop-browser-library",
                WindowMode::DesktopBrowserPanel(BrowserPanelMode::Release) => "desktop-browser-panel",
                WindowMode::DesktopBrowserPanel(BrowserPanelMode::Development) => {
                    "desktop-browser-panel-dev"
                }
                WindowMode::DesktopBrowserPanel(BrowserPanelMode::EditorWheelRouting) => {
                    "desktop-browser-wheel-routing"
                }
                WindowMode::DesktopBrowserPanel(BrowserPanelMode::TitleDrag) => {
                    "desktop-browser-title-drag"
                }
                WindowMode::DesktopBrowserPanel(BrowserPanelMode::AddressDrag) => {
                    "desktop-browser-address-drag"
                }
                WindowMode::DesktopBrowserPanel(BrowserPanelMode::TabClose) => {
                    "desktop-browser-tab-close"
                }
                WindowMode::DesktopBrowserPanel(BrowserPanelMode::Concurrent) => {
                    "desktop-browser-concurrent"
                }
                WindowMode::DesktopEngineRecovery => "desktop-engine-recovery",
                WindowMode::DesktopPower => "desktop-power",
                WindowMode::DesktopSkillSources => "desktop-skill-sources",
                WindowMode::DesktopReview => "desktop-review",
                WindowMode::DesktopRelations => "desktop-relations",
                WindowMode::DesktopDock => "desktop-dock",
                WindowMode::DesktopShell => "desktop-shell",
                WindowMode::DesktopAppShell => "desktop-app-shell",
                WindowMode::DesktopRuntimeMismatch => "desktop-runtime-mismatch",
            };
            probe.arg(phase).arg(pid.to_string());
            if matches!(
                mode,
                WindowMode::ProbeInput
                    | WindowMode::DesktopInput
                    | WindowMode::DesktopWorkspaceHistory
                    | WindowMode::DesktopRuntimeLifecycle
                    | WindowMode::DesktopRemotePicker
                    | WindowMode::DesktopTerminal
                    | WindowMode::DesktopTerminalMouse
                    | WindowMode::DesktopTerminalLink
                    | WindowMode::DesktopTerminalKeyboard
                    | WindowMode::DesktopTerminalFit
                    | WindowMode::DesktopTerminalContinuation
                    | WindowMode::DesktopAgentResume { .. }
                    | WindowMode::DesktopRepository(_)
                    | WindowMode::DesktopFiles(_)
                    | WindowMode::DesktopPdf
                    | WindowMode::DesktopFileDrop { .. }
                    | WindowMode::DesktopEditorClients
                    | WindowMode::DesktopMarkdownPreview(_)
                    | WindowMode::DesktopWarnings
                    | WindowMode::DesktopBrowserLibrary
                    | WindowMode::DesktopBrowserPanel(_)
                    | WindowMode::DesktopEngineRecovery
                    | WindowMode::DesktopPower
                    | WindowMode::DesktopSkillSources
                    | WindowMode::DesktopReview
                    | WindowMode::DesktopRelations
                    | WindowMode::DesktopDock
                    | WindowMode::DesktopShell
                    | WindowMode::DesktopAppShell
                    | WindowMode::DesktopRuntimeMismatch
            ) {
                probe.arg(report);
            } else {
                probe.arg(report.join("window.png"));
            }
            if matches!(
                mode,
                WindowMode::DesktopFiles(_)
                    | WindowMode::DesktopFileDrop { .. }
                    | WindowMode::DesktopEditorClients
                    | WindowMode::DesktopWorkspaceHistory
                    | WindowMode::DesktopBrowserLibrary
                    | WindowMode::DesktopBrowserPanel(_)
                    | WindowMode::DesktopRepository(_)
                    | WindowMode::DesktopRemotePicker
                    | WindowMode::DesktopTerminalFit
                    | WindowMode::DesktopTerminalLink
                    | WindowMode::DesktopShell
                    | WindowMode::DesktopAppShell
            ) {
                probe.arg(
                    &workspace
                        .as_ref()
                        .ok_or("native verification requires its private workspace fixture")?
                        .folder,
                );
            }
            if matches!(mode, WindowMode::DesktopAppShell) {
                probe.arg(
                    &workspace
                        .as_ref()
                        .ok_or("native verification requires its private workspace fixture")?
                        .data,
                );
            }
            if let Some((path, digest)) = &pdf_fixture {
                probe.arg(path).arg(digest);
            }
            if matches!(mode, WindowMode::DesktopRuntimeMismatch) {
                // The runtime's and this app's wire versions, and this app's release.
                probe
                    .arg((cate_protocol::COMPATIBILITY_VERSION + 1).to_string())
                    .arg(cate_protocol::COMPATIBILITY_VERSION.to_string())
                    .arg(env!("CARGO_PKG_VERSION"));
            }
            if let WindowMode::DesktopMarkdownPreview(container) = mode {
                probe.arg(container);
            }
            if matches!(mode, WindowMode::DesktopPower) {
                probe.arg(
                    engine
                        .as_ref()
                        .and_then(tokio::process::Child::id)
                        .ok_or("native power verification requires its workspace engine")?
                        .to_string(),
                );
            }
            if matches!(mode, WindowMode::DesktopReview) {
                let fixture = workspace
                    .as_ref()
                    .ok_or("native Review requires its fixture")?;
                probe.arg(fixture.review_source()?).arg(&fixture.folder);
            }
            if matches!(mode, WindowMode::DesktopFiles(FilesProbe::EditorConflict)) {
                let fixture = workspace
                    .as_ref()
                    .ok_or("native editor conflict requires its fixture")?;
                probe.arg(fixture.editor_peer_harness());
            }
            if let Some(guest) = &guest {
                let bind = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
                probe
                    .arg(
                        guest
                            .id()
                            .ok_or("the signed editor guest did not start")?
                            .to_string(),
                    )
                    .arg(bind.local_addr()?.to_string());
            }
            let deadline = match mode {
                WindowMode::DesktopRepository(RepositoryMode::Review) => Duration::from_secs(105),
                WindowMode::DesktopRepository(RepositoryMode::History) => Duration::from_secs(40),
                WindowMode::DesktopRepository(
                    RepositoryMode::WorktreeIntegration | RepositoryMode::CanvasWorktrees,
                ) => Duration::from_secs(60),
                // Covers Markdown, pagination, editor actions, and the final native drop, including diagnostics.
                WindowMode::DesktopFiles(FilesProbe::Workspace) => Duration::from_secs(210),
                WindowMode::DesktopFiles(FilesProbe::EditorCloseChoices) => Duration::from_secs(45),
                WindowMode::DesktopFiles(FilesProbe::EditorConflict) => Duration::from_secs(78),
                WindowMode::DesktopFiles(FilesProbe::SearchGroups) => Duration::from_secs(35),
                WindowMode::DesktopFiles(FilesProbe::SavePathDialog) => Duration::from_secs(45),
                WindowMode::DesktopPdf => Duration::from_secs(45),
                WindowMode::DesktopFileDrop { canvas: false } => Duration::from_secs(35),
                WindowMode::DesktopFileDrop { canvas: true } => Duration::from_secs(55),
                WindowMode::DesktopEditorClients => Duration::from_secs(105),
                WindowMode::DesktopMarkdownPreview(_) => Duration::from_secs(50),
                WindowMode::DesktopBrowserLibrary => Duration::from_secs(78),
                WindowMode::DesktopBrowserPanel(_) => Duration::from_secs(75),
                WindowMode::DesktopEngineRecovery => Duration::from_secs(44),
                WindowMode::DesktopPower
                    if std::env::var("CATE_NATIVE_CANVAS_KEEP_AWAKE").as_deref() == Ok("1") =>
                {
                    // This probe observes the timer change from 30m to 29m.
                    Duration::from_secs(100)
                }
                WindowMode::DesktopPower => Duration::from_secs(37),
                WindowMode::DesktopSkillSources => Duration::from_secs(35),
                WindowMode::DesktopWarnings => Duration::from_secs(22),
                WindowMode::DesktopReview => Duration::from_secs(62),
                WindowMode::DesktopRelations => Duration::from_secs(75),
                WindowMode::DesktopDock => Duration::from_secs(80),
                WindowMode::DesktopShell => Duration::from_secs(120),
                WindowMode::DesktopAppShell => Duration::from_secs(300),
                WindowMode::DesktopRuntimeMismatch => Duration::from_secs(70),
                WindowMode::DesktopTerminal => Duration::from_secs(56),
                WindowMode::DesktopTerminalLink => Duration::from_secs(45),
                WindowMode::DesktopTerminalFit => Duration::from_secs(41),
                WindowMode::DesktopTerminalContinuation => Duration::from_secs(41),
                WindowMode::DesktopTerminalMouse | WindowMode::DesktopTerminalKeyboard => {
                    Duration::from_secs(20)
                }
                WindowMode::DesktopAgentResume {
                    restart: false,
                    pi: false,
                } => Duration::from_secs(50),
                WindowMode::DesktopAgentResume { .. } => Duration::from_secs(26),
                WindowMode::DesktopWorkspaceHistory => Duration::from_secs(26),
                WindowMode::DesktopRuntimeLifecycle => Duration::from_secs(45),
                WindowMode::DesktopRemotePicker => Duration::from_secs(60),
                WindowMode::DesktopInput | WindowMode::DesktopWorkspace => Duration::from_secs(16),
                _ => Duration::from_secs(10),
            };
            let started = std::time::Instant::now();
            // Take the engine only for the mismatch probe: a taken child that
            // fails the pattern is dropped, and kill_on_drop stops it.
            let observed = if let (WindowMode::DesktopRuntimeMismatch, Some(fixture)) =
                (mode, &workspace)
                && let Some(mismatched) = engine.take()
            {
                let (observed, replaced) = tokio::join!(
                    observe(&mut probe, report, phase, deadline),
                    fixture.replace_mismatched_engine(mismatched, report, deadline),
                );
                match replaced {
                    Ok(compatible) => {
                        engine = Some(compatible);
                        observed
                    }
                    Err(error) => observed.and(Err(error)),
                }
            } else if matches!(mode, WindowMode::DesktopBrowserPanel(_) | WindowMode::DesktopPdf) {
                tokio::select! {
                    status = child.wait() => Err(format!("{phase} fixture app exited after {:?} ({})", started.elapsed(), status?).into()),
                    result = observe(&mut probe, report, phase, deadline) => result,
                }
            } else {
                observe(&mut probe, report, phase, deadline).await
            };
            let mut guest_closed = true;
            if let Some(guest) = &mut guest {
                guest_closed = if observed.is_ok() {
                    tokio::time::timeout(Duration::from_secs(3), guest.wait())
                        .await
                        .ok()
                        .transpose()?
                        .is_some_and(|status| status.success())
                } else {
                    false
                };
                if guest.try_wait()?.is_none() {
                    guest.kill().await?;
                }
            }
            if let (WindowMode::DesktopRemotePicker, Some(fixture)) = (mode, &workspace) {
                fixture.record_remote_prompt_stages(report)?;
            }
            let observed = match (observed, mode, &workspace) {
                (Ok(()), WindowMode::DesktopRuntimeLifecycle, Some(fixture)) => {
                    fixture.verify_runtime_lifecycle(report).await
                }
                (Ok(()), WindowMode::DesktopRemotePicker, Some(fixture)) => {
                    fixture.verify_remote_picker(report)
                }
                (Ok(()), WindowMode::DesktopAgentResume { .. }, Some(fixture)) => {
                    fixture.verify_agent_resume(report).await
                }
                (Ok(()), WindowMode::DesktopTerminalContinuation, Some(fixture)) => {
                    fixture.verify_terminal_continuation(report)
                }
                (Ok(()), WindowMode::DesktopWarnings, Some(fixture)) => {
                    fixture.verify_document_quarantine(report)
                }
                (
                    Ok(()),
                    WindowMode::DesktopRepository(RepositoryMode::Review),
                    Some(fixture),
                ) => fixture.verify_restored_worktree(report),
                (Ok(()), WindowMode::DesktopFiles(FilesProbe::Workspace), Some(fixture)) => {
                    fixture.verify_saved_file(report).await
                }
                (Ok(()), WindowMode::DesktopFiles(_), None) => {
                    Err("native file verification requires its private workspace fixture".into())
                }
                (Ok(()), WindowMode::DesktopBrowserLibrary, Some(fixture)) => {
                    fixture.verify_saved_download(report)
                }
                (Ok(()), WindowMode::DesktopEngineRecovery, Some(fixture)) => {
                    fixture.verify_engine_recovery(report, &scratch.join("desktop-engines"))
                }
                (other, _, _) => other,
            };
            let exited = child.try_wait()?;
            let still_owned = exited.is_none();
            if still_owned {
                child.kill().await?;
            }
            if matches!(mode, WindowMode::DesktopRepository(RepositoryMode::Review)) {
                // The external checkout's runtime was launched from the private
                // engine root and outlives the desktop by design.
                let engines = scratch.join("desktop-engines");
                let _ = tokio::process::Command::new("/usr/bin/pkill")
                    .arg("-f")
                    .arg(format!("{}/", engines.display()))
                    .status()
                    .await;
            }
            let mut engine_matched = true;
            if let Some(engine) = &mut engine {
                let status = if matches!(mode, WindowMode::DesktopRuntimeLifecycle) {
                    tokio::time::timeout(Duration::from_secs(5), engine.wait())
                        .await
                        .ok()
                        .transpose()?
                } else {
                    engine.try_wait()?
                };
                engine_matched = if matches!(
                    mode,
                    WindowMode::DesktopEngineRecovery | WindowMode::DesktopRuntimeLifecycle
                ) {
                    status.is_some_and(|status| status.success())
                } else {
                    status.is_none()
                };
                if status.is_none() {
                    if matches!(mode, WindowMode::DesktopAgentResume { .. }) {
                        workspace::stop_agent_engine(engine).await?;
                    } else {
                        engine.kill().await?;
                    }
                }
            }
            if engine_matched
                && let (WindowMode::DesktopEngineRecovery, Some(fixture)) = (mode, &workspace)
            {
                fixture.wait_for_recovered_engine_idle().await?;
            }
            let mut download_relay_survived = true;
            if let Some(relay) = &mut download_relay {
                download_relay_survived = relay.try_wait()?.is_none();
                if download_relay_survived {
                    relay.kill().await?;
                }
            }
            if let (WindowMode::DesktopRemotePicker, Some(fixture)) = (mode, &workspace) {
                fixture.wait_for_remote_picker_exit().await?;
            }
            observed?;
            if !guest_closed {
                return Err("the signed editor guest did not close cleanly".into());
            }
            // The app shell probe ends with Quit after an earlier Cancel.
            let quits = matches!(mode, WindowMode::DesktopAppShell);
            if quits && still_owned {
                return Err("Cate kept running after the app shell probe chose Quit".into());
            }
            if !quits && !still_owned {
                return Err(format!("the probe exited before {phase} finished").into());
            }
            if quits && !exited.is_some_and(|status| status.success()) {
                return Err(format!("Cate did not quit cleanly ({exited:?})").into());
            }
            if !engine_matched {
                return Err(
                    "the fixture engine had an unexpected process state after verification".into(),
                );
            }
            if !download_relay_survived {
                return Err(
                    "the download fixture relay exited before verification finished".into(),
                );
            }
            Ok(())
        });
    let mut roots = vec![scratch.join("desktop-data"), scratch.join("guest-data")];
    roots.extend(workspace.as_ref().map(|fixture| fixture.data.clone()));
    let retained = diagnostics::retain(report, &report.join("probe.log"), &roots);
    outcome.and(retained)
}

async fn observe(
    command: &mut tokio::process::Command,
    report: &Path,
    phase: &str,
    deadline: Duration,
) -> Result {
    command
        .kill_on_drop(true)
        .stdout(fs::File::create(report.join(format!("{phase}.json")))?)
        .stderr(fs::File::create(report.join(format!("{phase}.err")))?);
    let mut child = command.spawn()?;
    let status = match tokio::time::timeout(deadline, child.wait()).await {
        Ok(result) => result?,
        Err(_) => {
            child.kill().await?;
            return Err(format!("native window probe {phase} exceeded its deadline").into());
        }
    };
    if !status.success() {
        let detail = fs::read_to_string(report.join(format!("{phase}.err")))?;
        return Err(format!(
            "native window probe {phase} failed ({status}): {}",
            detail.trim()
        )
        .into());
    }
    Ok(())
}
