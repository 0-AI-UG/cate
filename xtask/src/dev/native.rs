use super::{Desktop, START_TIMEOUT, WorkspacePaths, clean_status};
use crate::{
    Result,
    assets::copy_pdf,
    desktop_bundle::{bonjour, browser_broker, browser_host},
    run,
};
use cate_foundation::{SigningKey, prepare_private_directory};
use std::os::unix::ffi::OsStringExt as _;
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, ChildStdin},
    time::timeout,
};

const READY: &[u8; 15] = b"CATE-DEV-READY\n";
const RESTART_NOTICE_AFTER: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Every development app has this one identifier. macOS remembers each
/// identifier it ever saw for its network permissions, and slows down with them.
pub(crate) const TEST_IDENTIFIER: &str = "dev.cate.development.run-test";

pub(crate) fn pdf_stage() -> Result<Option<PathBuf>> {
    let override_path = std::env::var_os("CATE_DEV_PDF_STAGE").map(PathBuf::from);
    let path = match &override_path {
        Some(path) => path.clone(),
        None => crate::root().canonicalize()?.join("target/pdf-dev-stage"),
    };
    if !path.is_absolute() {
        return Err("CATE_DEV_PDF_STAGE must name an absolute PDF asset stage".into());
    }
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_dir() => Ok(Some(path)),
        Ok(_) => Err("the PDF asset stage must be a real directory".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && override_path.is_none() => {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn stage(
    directory: &Path,
    binary: &Path,
    browser: Option<&browser_host::Built>,
    pdf_stage: Option<&Path>,
) -> Result<Desktop> {
    let bundle = directory.join("Cate Dev.app");
    match fs::remove_dir_all(&bundle) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    fs::create_dir_all(directory)?;
    prepare_private_directory(&bundle)?;
    let contents = bundle.join("Contents");
    let macos = contents.join("MacOS");
    fs::create_dir_all(&macos)?;
    let executable = macos.join("cate-desktop");
    fs::copy(binary, &executable)?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    let helper = bonjour::stage_helper(&contents, directory, &executable)?;
    let mut browser_marker = "";
    if let Some(browser) = browser {
        let resources = contents.join("Resources");
        fs::create_dir(&resources)?;
        if let Some(pdf_stage) = pdf_stage {
            copy_pdf(pdf_stage, &resources.join("pdf"))?;
        }
        stage_browser(&contents, &crate::host()?, browser)?;
        browser_marker = "    <key>CateAllowAdHocBrowserBroker</key><true/>";
    }
    let bonjour = bonjour::PLIST_KEYS;
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>cate-desktop</string>
    <key>CFBundleIdentifier</key><string>{TEST_IDENTIFIER}</string>
    <key>CFBundleName</key><string>Cate Dev</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>NSHighResolutionCapable</key><true/>
{bonjour}
{browser_marker}
</dict>
</plist>
"#
        ),
    )?;
    sign(&helper)?;
    sign(&bundle)?;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(&bundle))?;
    Ok(Desktop {
        executable,
        pid: None,
        ready: false,
    })
}

/// The bundle staged in `directory` with another build of the desktop in it.
/// Its other programs stay the files they are, so macOS checks only this one.
pub(crate) fn with_program(directory: &Path, binary: &Path) -> Result<Option<PathBuf>> {
    let bundle = directory.join("Cate Dev.app");
    let executable = bundle.join("Contents/MacOS/cate-desktop");
    let source = directory.join("program");
    let built = fs::read(binary)?;
    if !executable.is_file() {
        return Ok(None);
    }
    if fs::read(&source).is_ok_and(|staged| staged == built) {
        return Ok(Some(executable));
    }
    let _ = fs::remove_file(&source);
    fs::remove_file(&executable)?;
    fs::write(&executable, &built)?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    sign(&bundle)?;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&bundle))?;
    // Signing changes the program, so what it was made from is kept beside it.
    fs::copy(binary, source)?;
    Ok(Some(executable))
}

fn stage_browser(contents: &Path, target: &str, browser: &browser_host::Built) -> Result {
    browser_broker::stage(contents, target)?;
    browser_host::stage(contents, browser)?;
    for part in browser_host::signed_parts(contents) {
        sign(&part)?;
    }
    sign(&contents.join("XPCServices/CateBrowserBroker.xpc"))
}

/// Turns an assembled release app into one with the Browser that opens from
/// the Finder on this Mac. Without a signing team the broker trusts only a
/// private `Cate Dev.app`, and it leaves links to the installed Cate.
pub(crate) fn for_this_mac(app: &Path, target: &str) -> Result<PathBuf> {
    let contents = app.join("Contents");
    let browser = browser_host::build(true)?;
    stage_browser(&contents, target, &browser)?;
    let plist = contents.join("Info.plist");
    for edit in [
        &[
            "-replace",
            "CFBundleIdentifier",
            "-string",
            "dev.cate.development.run-local",
        ][..],
        &["-replace", "CFBundleName", "-string", "Cate Dev"],
        &["-insert", "CateAllowAdHocBrowserBroker", "-bool", "true"],
        &["-remove", "CFBundleURLTypes"],
    ] {
        run(Command::new("/usr/bin/plutil").args(edit).arg(&plist))?;
    }
    sign(&contents.join(bonjour::HELPER_RELATIVE_PATH))?;
    let bundle = app.with_file_name("Cate Dev.app");
    fs::rename(app, &bundle)?;
    fs::set_permissions(&bundle, fs::Permissions::from_mode(0o700))?;
    sign(&bundle)?;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(&bundle))?;
    Ok(bundle)
}

fn sign(path: &Path) -> Result {
    run(Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(path))
}

pub(super) fn runtime_bonjour(directory: &Path, desktop: &Desktop) -> Result<PathBuf> {
    let contents = desktop
        .executable
        .ancestors()
        .nth(2)
        .ok_or("development desktop bundle lacks a Contents directory")?;
    let helper = directory.join("cate-bonjour");
    // The engine outlives the app slot selected by native watch.
    fs::copy(contents.join(bonjour::HELPER_RELATIVE_PATH), &helper)?;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&helper))?;
    Ok(helper)
}

pub(crate) fn prepare(directory: &Path) -> Result {
    let (signer, _) = SigningKey::generate()?;
    fs::write(directory.join("engine-release.spki"), signer.public_key())?;
    prepare_private_directory(&directory.join("engines"))?;
    Ok(())
}

/// The project a persistent profile had open last, to open it again; `None`
/// for a fresh run, or when that folder is gone.
fn last_project(directory: &Path) -> Option<PathBuf> {
    if directory.file_name()? != super::PROFILE_RUN {
        return None;
    }
    let history = fs::read(directory.join("device/local-workspace-history.json")).ok()?;
    let history: serde_json::Value = serde_json::from_slice(&history).ok()?;
    // A path is kept as its bytes.
    let path = history["history"]["recent"][0]
        .as_array()?
        .iter()
        .map(|byte| byte.as_u64().and_then(|byte| u8::try_from(byte).ok()))
        .collect::<Option<Vec<u8>>>()?;
    let path = PathBuf::from(std::ffi::OsString::from_vec(path));
    path.is_dir().then_some(path)
}

pub(crate) fn launch(
    directory: &Path,
    workspace: &WorkspacePaths,
    desktop: &Desktop,
    trust: bool,
) -> Result<Child> {
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(directory.join("desktop.stderr.log"))?;
    let mut command = tokio::process::Command::new(&desktop.executable);
    command.env_clear();
    let reopened = last_project(directory);
    let project = reopened.as_deref().unwrap_or(workspace.workspace());
    // The desktop honours this only for a workspace inside its data root:
    // this run's disposable project.
    // Another project keeps the trust the person gave it in the app.
    if trust && project == workspace.workspace() {
        command.env("CATE_DESKTOP_DEV_TRUST", "1");
    }
    // The cleared environment would drop the view a screenshot run asked for.
    if let Some(view) = std::env::var_os("CATE_DESKTOP_DEV_SHOW") {
        command.env("CATE_DESKTOP_DEV_SHOW", view);
    }
    Ok(command
        .env("CATE_DESKTOP_DATA_ROOT", workspace.data_root())
        .env("CATE_DESKTOP_ENGINE_ROOT", directory.join("engines"))
        .env(
            "CATE_DESKTOP_RELEASE_KEY",
            directory.join("engine-release.spki"),
        )
        .env("CATE_DESKTOP_DEV_CONTROL", "1")
        .arg("--workspace")
        .arg(project)
        .current_dir(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log)
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?)
}

pub(crate) async fn ready(child: &mut Child) -> Result {
    let stdout = child
        .stdout
        .as_mut()
        .ok_or("missing development desktop readiness pipe")?;
    let mut record = [0; READY.len()];
    timeout(START_TIMEOUT, stdout.read_exact(&mut record)).await??;
    if record != *READY || child.try_wait()?.is_some() {
        return Err("development desktop did not confirm workspace readiness".into());
    }
    Ok(())
}

pub(super) async fn request_restart(child: &mut Child, control: &mut ChildStdin) -> Result<bool> {
    let stdout = child.stdout.as_mut().ok_or("missing desktop status pipe")?;
    restart_exchange(stdout, control, RESTART_NOTICE_AFTER).await
}

async fn restart_exchange(
    status: &mut (impl AsyncRead + Unpin),
    control: &mut (impl AsyncWrite + Unpin),
    notice_after: Duration,
) -> Result<bool> {
    control.write_u8(b'R').await?;
    let reply = status.read_u8();
    tokio::pin!(reply);
    let reply = match timeout(notice_after, &mut reply).await {
        Ok(reply) => reply?,
        Err(_) => {
            // The desktop may still acknowledge this exact request and quit.
            eprintln!("Development desktop restart is waiting for acknowledgement");
            reply.await?
        }
    };
    match reply {
        b'R' => Ok(true),
        b'B' => Ok(false),
        _ => Err("unrecognized development desktop restart status".into()),
    }
}

pub(super) async fn finish(child: &mut Child) -> Result {
    // The supervisor closed the control pipe. Let the desktop flush and quit.
    match timeout(STOP_TIMEOUT, child.wait()).await {
        Ok(status) => clean_status("desktop", status?, false),
        Err(_) => {
            child.kill().await?;
            clean_status("desktop", child.wait().await?, true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a locally rebuilt and audited Browser host and paired PDF assets"]
    fn stage_reviewed_browser_bundle_for_native_probe() {
        let output = PathBuf::from(std::env::var_os("CATE_NATIVE_FIXTURE_STAGE_OUT").unwrap());
        let desktop = PathBuf::from(std::env::var_os("CATE_NATIVE_FIXTURE_DESKTOP").unwrap());
        let stage_id = std::env::var("CATE_NATIVE_FIXTURE_STAGE_ID").unwrap();
        let lane = crate::root()
            .join("target/lanes/browser-lane")
            .canonicalize()
            .unwrap();
        assert_eq!(output.parent(), Some(lane.as_path()));
        assert!(output.file_name().is_some_and(|name| name != ".."));
        assert!(stage_id.len() == 8 && stage_id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        fs::create_dir(&output).unwrap();
        stage(&output, &desktop, None, pdf_stage().unwrap().as_deref()).unwrap();
    }

    #[test]
    fn development_bundle_seals_the_nested_bonjour_executable() {
        let target = crate::root().join("target");
        fs::create_dir_all(&target).unwrap();
        let fixture = cate_test_support::TestRun::new_in(&target).unwrap();
        let binary = std::env::current_exe().unwrap();
        let desktop = stage(fixture.root(), &binary, None, None).unwrap();
        let bundle = fixture.root().join("Cate Dev.app");
        let contents = bundle.join("Contents");
        let helper = contents.join(bonjour::HELPER_RELATIVE_PATH);
        assert!(desktop.executable.starts_with(contents.join("MacOS")));
        assert!(fs::symlink_metadata(&helper).unwrap().is_file());
        let service = Command::new("/usr/bin/plutil")
            .args(["-extract", "NSBonjourServices.0", "raw"])
            .arg(contents.join("Info.plist"))
            .output()
            .unwrap();
        assert!(service.status.success());
        assert_eq!(
            String::from_utf8_lossy(&service.stdout).trim(),
            "_cate-direct._udp"
        );

        let output = Command::new(&helper).env_clear().output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            serde_json::json!({"kind": "error"})
        );

        let runtime_helper = runtime_bonjour(fixture.root(), &desktop).unwrap();
        assert_eq!(runtime_helper.parent(), Some(fixture.root()));
        let mut bytes = fs::read(&helper).unwrap();
        assert_eq!(fs::read(&runtime_helper).unwrap(), bytes);
        bytes[4096] ^= 1;
        fs::write(helper, bytes).unwrap();
        assert!(
            !Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", "--deep"])
                .arg(&bundle)
                .output()
                .unwrap()
                .status
                .success()
        );
        fs::remove_dir_all(bundle).unwrap();
        assert_eq!(
            Command::new(runtime_helper)
                .env_clear()
                .output()
                .unwrap()
                .status
                .code(),
            Some(1)
        );
    }

    #[tokio::test]
    async fn delayed_restart_acknowledgement_still_authorizes_replacement() {
        let (supervisor, mut desktop) = tokio::net::UnixStream::pair().unwrap();
        let (mut status, mut control) = supervisor.into_split();
        let notice_after = Duration::from_millis(10);
        let restart = restart_exchange(&mut status, &mut control, notice_after);
        tokio::pin!(restart);
        tokio::select! {
            result = &mut restart => panic!("restart completed without a reply: {result:?}"),
            request = desktop.read_u8() => assert_eq!(request.unwrap(), b'R'),
            () = tokio::time::sleep(Duration::from_secs(1)) => panic!("missing restart request"),
        }
        assert!(timeout(notice_after * 3, &mut restart).await.is_err());
        desktop.write_u8(b'R').await.unwrap();
        assert!(
            timeout(Duration::from_secs(1), restart)
                .await
                .unwrap()
                .unwrap()
        );
    }
}
