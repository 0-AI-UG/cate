use super::{
    EXECUTABLE, Fixture, INSTALLED, Installation, Pins, Result, STAGED, SigningKey, archive,
    bundle_hash, fs, managed_app_exchange, seed_engine, shared, wait_for_bytes,
};
use cate_foundation::{EngineReleaseChannel, macos_app_update, prepare_private_directory};
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const OFFLINE_ORIGIN: &str = "https://127.0.0.1:1";

pub(crate) fn test_welcome_restart(previous: &Path, candidate: &Path) -> Result {
    let _console = crate::native_console::acquire()?;
    let fixture = Fixture::prepare()?;
    let helper = compile_probe(&fixture)?;
    // No builds or app launches follow a failed console preflight.
    crate::run(Command::new(&helper).arg("preflight"))?;
    let installed = fixture.update.join(INSTALLED);
    let staged = fixture.update.join(STAGED);
    let pins = Pins {
        previous: copy_bundle(previous, &installed)?,
        candidate: copy_bundle(candidate, &staged)?,
    };
    prepare_feed(&fixture, &staged, &pins)?;
    seed_engine(&fixture)?;
    let selection = fixture.engine_selection()?;
    let before = fs::read(&selection)?;

    let executable = installed.join(EXECUTABLE);
    let mut previous = AppProcess::start(&fixture, &executable)?;
    wait_for_bytes(&fixture.root.join("previous-ready"), b"CATE-APP-READY\n")?;
    wait_for_lease(&fixture.update, true)?;
    if fixture.journal()?.read_only()?.is_some() {
        return Err("the private installation changed before the native Welcome press".into());
    }
    let observed = match crate::output(
        Command::new(&helper)
            .arg("restart")
            .arg(previous.child.id().to_string())
            .arg(&executable)
            .arg(&pins.previous)
            .arg(&pins.candidate),
    ) {
        Ok(observed) => observed,
        Err(error) => {
            let previous_exit = previous.child.try_wait()?;
            let journal = fixture.journal()?.read_only()?;
            let phase = journal
                .as_ref()
                .and_then(|journal| journal["phase"].as_str());
            let installed_hash = bundle_hash(&installed).ok();
            return Err(format!(
                "{error}\nWelcome restart evidence: previous exit {previous_exit:?}, journal phase {phase:?}, installed code hash {installed_hash:?}"
            ).into());
        }
    };
    let observed: Value = serde_json::from_str(&observed)?;
    let replacement = observed["replacementPID"].as_u64().unwrap_or_default();
    if observed["previousPID"].as_u64() != Some(u64::from(previous.child.id()))
        || replacement == 0
        || replacement == u64::from(previous.child.id())
    {
        return Err("the Welcome probe did not identify a separate replacement process".into());
    }
    previous.wait_for_success()?;

    let journal = fixture
        .journal()?
        .read_only()?
        .ok_or("the native Welcome restart did not publish its transaction")?;
    if journal["phase"] != "accepted" || journal["pins"] != serde_json::to_value(&pins)? {
        return Err(
            "the native Welcome restart did not accept the prepared signed transition".into(),
        );
    }
    let installation = shared(Installation::open(&fixture.update))?;
    shared(installation.verify_pair(Pins {
        previous: pins.candidate.clone(),
        candidate: pins.previous.clone(),
    }))?;
    drop(installation);
    if fs::read(selection)? != before {
        return Err("the Welcome restart changed the fixture's engine selection".into());
    }
    wait_for_lease(&fixture.update, true)?;
    previous.stop_group()?;
    wait_for_lease(&fixture.update, false)?;
    previous.group = None;
    println!(
        "{}",
        json!({
            "scenario": "welcome-restart",
            "phase": "accepted",
            "previousPID": observed["previousPID"],
            "replacementPID": replacement,
            "previousCodeHash": pins.previous,
            "replacementCodeHash": pins.candidate,
            "previousWorkerExited": true,
            "replacementWelcomeReady": true,
            "engineSelectionPreserved": true,
            "runningLeaseReleasedOnShutdown": true,
        })
    );
    Ok(())
}

fn compile_probe(fixture: &Fixture) -> Result<PathBuf> {
    let source = crate::root().join("crates/cate-desktop/tests/e2e/native");
    let mut files: Vec<_> = fs::read_dir(&source)?
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("macos_probe_") && name.ends_with(".swift")
        })
        .map(|entry| entry.path())
        .collect();
    files.sort();
    let helper = fixture.root.join("update-welcome");
    crate::run(
        Command::new("/usr/bin/xcrun")
            .args([
                "--sdk",
                "macosx",
                "swiftc",
                "-j",
                "1",
                "-parse-as-library",
                "-warnings-as-errors",
                "-D",
                "CATE_UPDATE_WELCOME",
                "-module-cache-path",
            ])
            .arg(fixture.root.join("swift-cache"))
            .arg(source.join("macos_window_probe.swift"))
            .args(files)
            .arg(source.join("macos_update_welcome.swift"))
            .arg("-o")
            .arg(&helper),
    )?;
    Ok(helper)
}

fn copy_bundle(source: &Path, destination: &Path) -> Result<String> {
    let source = source.canonicalize()?;
    if source
        .extension()
        .is_none_or(|extension| extension != "app")
        || !source.join(EXECUTABLE).is_file()
    {
        return Err("the Welcome fixture expects a signed native Cate app bundle".into());
    }
    let hash = bundle_hash(&source)?;
    let requirement = format!(r#"-R=identifier "com.cate.app.beta" and cdhash H"{hash}""#);
    let verify = |bundle: &Path| {
        crate::run(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", "--deep", &requirement])
                .arg(bundle),
        )
    };
    verify(&source)?;
    crate::run(Command::new("/usr/bin/ditto").arg(source).arg(destination))?;
    verify(destination)?;
    Ok(hash)
}

fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?
        .write_all(contents)
}

fn prepare_feed(fixture: &Fixture, staged: &Path, pins: &Pins) -> Result {
    let archive = fixture.root.join("candidate.tar.gz");
    archive::create(staged, &archive)?;
    let manifest = shared(macos_app_update::prepare(
        &fixture.update,
        EngineReleaseChannel::Stable,
        pins.clone(),
        Some((&format!("{OFFLINE_ORIGIN}/candidate.tar.gz"), &archive)),
    ))?;
    let verified_claims: Value = serde_json::from_str(&manifest)?;
    let (signer, _) = SigningKey::generate()?;
    let key = fixture.root.join("welcome-feed.spki");
    write_private(&key, signer.public_key())?;
    let signature = signer.sign(&macos_app_update::signing_message(manifest.as_bytes()))?;
    let records = fixture.engine_fixture.join("app-updates");
    prepare_private_directory(&records)?;
    for claim in ["previous", "candidate"] {
        let version = verified_claims["versions"][claim]
            .as_str()
            .ok_or("missing verified app version")?;
        let slot = records.join(version);
        prepare_private_directory(&slot)?;
        write_private(&slot.join("feed.json"), manifest.as_bytes())?;
        write_private(&slot.join("feed.sig"), &signature)?;
    }
    let settings = json!({
        "channel": "stable",
        "manifestUrl": format!("{OFFLINE_ORIGIN}/feed.json"),
        "signatureUrl": format!("{OFFLINE_ORIGIN}/feed.sig"),
        "feedKey": key,
    });
    write_private(
        &fixture.engine_fixture.join("app-update.json"),
        &serde_json::to_vec(&settings)?,
    )?;
    Ok(())
}

fn wait_for_lease(root: &Path, held: bool) -> Result {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let busy = match managed_app_exchange(root) {
            Ok(_) => false,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => true,
            Err(error) => return Err(error.into()),
        };
        if busy == held {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("the private running app lease did not reach the expected state".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
}

struct AppProcess {
    child: Child,
    group: Option<Pid>,
}

impl AppProcess {
    fn start(fixture: &Fixture, executable: &Path) -> Result<Self> {
        let child = Command::new(executable)
            .env_clear()
            .env("CATE_DESKTOP_DATA_ROOT", &fixture.engine_fixture)
            .env("CATE_DESKTOP_ENGINE_ROOT", &fixture.engines)
            .env("CATE_DESKTOP_UPDATE_PROBE", "1")
            .env(
                "CATE_DESKTOP_RELEASE_KEY",
                fixture.root.join("app-recovery-engine.spki"),
            )
            .current_dir(&fixture.update)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(fs::File::create(fixture.root.join("previous-ready"))?)
            .spawn()?;
        let group = Pid::from_raw(i32::try_from(child.id())?).ok_or("invalid private app PID")?;
        Ok(Self {
            child,
            group: Some(group),
        })
    }

    fn wait_for_success(&mut self) -> Result {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                return Err(format!(
                    "the previous Cate process failed to shut down cleanly ({status})"
                )
                .into());
            }
            if Instant::now() >= deadline {
                return Err(
                    "the previous Cate process did not exit after the native restart".into(),
                );
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn stop_group(&self) -> Result {
        if let Some(group) = self.group {
            kill_process_group(group, Signal::TERM)?;
        }
        Ok(())
    }
}

impl Drop for AppProcess {
    fn drop(&mut self) {
        if let Some(group) = self.group {
            let _ = kill_process_group(group, Signal::KILL);
        }
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn welcome_restart_can_revalidate_its_prepared_feed_without_a_transfer() -> Result {
        let inputs = Fixture::prepare()?;
        let pins = Pins {
            previous: inputs.app(INSTALLED, "welcome-previous", 0)?,
            candidate: inputs.app(STAGED, "welcome-candidate", 0)?,
        };
        let fixture = Fixture::prepare()?;
        let previous = inputs.update.join(INSTALLED);
        let candidate = inputs.update.join(STAGED);
        assert_eq!(
            copy_bundle(&previous, &fixture.update.join(INSTALLED))?,
            pins.previous
        );
        assert_eq!(
            copy_bundle(&candidate, &fixture.update.join(STAGED))?,
            pins.candidate
        );
        fs::write(
            candidate.join("Contents/Resources/build.txt"),
            b"modified input",
        )?;
        let rejected = fixture.root.join("rejected.app");
        assert!(copy_bundle(&candidate, &rejected).is_err());
        assert!(!rejected.exists());
        let staged = fixture.update.join(STAGED);
        prepare_feed(&fixture, &staged, &pins)?;
        let records = fixture.engine_fixture.join("app-updates/2.1.0");
        let manifest = records.join("feed.json");
        let signature = records.join("feed.sig");
        let saved_records = (fs::read(&manifest)?, fs::read(&signature)?);
        let downloader = fixture.root.join("unexpected-download");
        let runtime = super::super::transfer_runtime()?;
        let stage = || -> Result {
            let feed = shared(macos_app_update::load(
                &manifest,
                &signature,
                &fixture.root.join("welcome-feed.spki"),
                EngineReleaseChannel::Stable,
            ))?;
            shared(runtime.block_on(macos_app_update::stage_online(
                &fixture.update,
                feed,
                &downloader,
            )))
            .map(drop)
        };
        stage()?;
        let installed = fixture.update.join(INSTALLED);
        let previous_metadata = fs::metadata(&installed)?;
        let prepared = fixture.root.join("prepared-candidate.app");
        fs::rename(&staged, &prepared)?;
        // This uses the same Cate signing identifier and staged product
        // version. The retained feed pins only the original code directory.
        let other = fixture.app(STAGED, "welcome-different-signed-candidate", 0)?;
        assert_ne!(other, pins.candidate);
        let other_metadata = fs::metadata(&staged)?;
        let error =
            stage().expect_err("another signed app cannot satisfy the staged candidate pin");
        assert!(
            error
                .to_string()
                .contains("failed signature or pinned code identity verification")
        );
        assert!(fixture.journal()?.read_only()?.is_none());
        let preserved = fs::metadata(&staged)?;
        assert_eq!(
            (preserved.dev(), preserved.ino()),
            (other_metadata.dev(), other_metadata.ino())
        );
        let preserved = fs::metadata(&installed)?;
        assert_eq!(
            (preserved.dev(), preserved.ino()),
            (previous_metadata.dev(), previous_metadata.ino())
        );
        assert_eq!(bundle_hash(&staged)?, other);
        assert_eq!(bundle_hash(&installed)?, pins.previous);
        assert_eq!((fs::read(&manifest)?, fs::read(&signature)?), saved_records);

        fs::rename(&staged, fixture.root.join("other-candidate.app"))?;
        fs::rename(prepared, &staged)?;
        stage()?;
        assert!(fixture.journal()?.read_only()?.is_none());
        assert_eq!(bundle_hash(&installed)?, pins.previous);
        assert_eq!(bundle_hash(&staged)?, pins.candidate);
        Ok(())
    }
}
