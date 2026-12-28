use super::{
    Action, INSTALLED, Installation, JOURNAL, Phase, Pins, Result, STAGED, archive, feed,
    fixture_https, shared, stage, transfer_runtime, valid_hash,
};
use cate_foundation::{
    JsonStore, SigningKey, fill_random, managed_app_exchange, managed_app_launch, paths::DataPaths,
    sha256_hex,
};
use flate2::{Compression, write::GzEncoder};
use rustix::{
    io::Errno,
    process::{Pid, test_kill_process},
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    pin::pin,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

mod welcome;
pub(crate) use welcome::test_welcome_restart;

const EXECUTABLE: &str = "Contents/MacOS/cate-desktop";
const ENGINE_SEED: &str = "seed_packaged_app_recovery_engine";
const ENGINE_VERIFY: &str = "verify_packaged_app_recovery_engine";
const ARCHIVE_URL: &str = "https://fixture.invalid/Cate.app.tar.gz";
const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>cate-desktop</string>
<key>CFBundleIdentifier</key><string>com.cate.app.beta</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{product}</string>
<key>CFBundleVersion</key><string>1</string>
</dict></plist>"#;

struct Fixture {
    root: PathBuf,
    update: PathBuf,
    engines: PathBuf,
    engine_fixture: PathBuf,
}

#[derive(Clone, Copy)]
enum Placement {
    Previous,
    Candidate,
}

impl Fixture {
    fn prepare() -> Result<Self> {
        let mut nonce = [0; 12];
        fill_random(&mut nonce)?;
        let target = crate::root().join("target");
        fs::create_dir_all(&target)?;
        let root = target.canonicalize()?.join(format!(
            "app-recovery-{}",
            cate_foundation::sha256_hex(&nonce)
        ));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let fixture = Self {
            update: root.join("apps"),
            engines: root.join("engines"),
            engine_fixture: root.join("d"),
            root,
        };
        fs::DirBuilder::new().mode(0o700).create(&fixture.update)?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&fixture.engine_fixture)?;
        Ok(fixture)
    }

    fn engine_selection(&self) -> Result<PathBuf> {
        Ok(DataPaths::new(&self.engine_fixture)?
            .device
            .join("engine-pins.json"))
    }

    fn engine_check(&self, harness: &Path, engine: &Path, case: &str) -> Result {
        crate::run(
            Command::new(harness)
                .args(["--ignored", "--exact", case])
                .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", &self.root)
                .env("CATE_TEST_DESKTOP_ENGINE_ROOT", &self.engines)
                .env("CATE_TEST_ENGINE", engine),
        )
    }

    fn app(&self, name: &str, label: &str, exit: i32) -> Result<String> {
        self.compile_app(
            name,
            label,
            &format!(
                "#include <stdio.h>\nint main(void) {{ puts(\"{label}\"); return {exit}; }}\n"
            ),
        )
    }

    fn compile_app(&self, name: &str, label: &str, program: &str) -> Result<String> {
        let app = self.update.join(name);
        fs::create_dir_all(app.join("Contents/MacOS"))?;
        fs::create_dir(app.join("Contents/Resources"))?;
        let product = if name == STAGED { "2.2.0" } else { "2.1.0" };
        fs::write(
            app.join("Contents/Info.plist"),
            PLIST.replace("{product}", product),
        )?;
        fs::write(app.join("Contents/Resources/build.txt"), label)?;
        let source = self.root.join(format!("{label}.c"));
        fs::write(&source, program)?;
        let executable = app.join(EXECUTABLE);
        crate::run(
            Command::new("/usr/bin/xcrun")
                .args(["--sdk", "macosx", "clang"])
                .arg(&source)
                .arg("-o")
                .arg(&executable),
        )?;
        crate::run(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&app),
        )?;
        bundle_hash(&app)
    }

    fn launch(&self, expected: &str, expected_exit: i32) -> Result {
        let output = Command::new(self.update.join(INSTALLED).join(EXECUTABLE))
            .env_clear()
            .env("CATE_DESKTOP_DATA_ROOT", &self.engine_fixture)
            .env("CATE_DESKTOP_ENGINE_ROOT", &self.engines)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .output()?;
        if output.status.code() != Some(expected_exit)
            || std::str::from_utf8(&output.stdout)?.trim_end() != expected
        {
            return Err(format!(
                "the installed app fixture did not run {expected} with exit {expected_exit}"
            )
            .into());
        }
        Ok(())
    }

    fn apply(&self, action: &str, pins: &Pins, phase: &str) -> Result {
        let executable = std::env::current_exe()?;
        let output = crate::output(
            Command::new(executable)
                .args(["desktop-app-update", action])
                .arg(&self.update)
                .arg(&pins.previous)
                .arg(&pins.candidate),
        )?;
        if serde_json::from_str::<serde_json::Value>(&output)?["phase"] != phase {
            return Err("desktop app transaction returned an unexpected recovery phase".into());
        }
        Ok(())
    }

    fn reject_live_exchange(&self, action: Action, pins: &Pins, placement: Placement) -> Result {
        let executable = self.update.join(INSTALLED).join(EXECUTABLE);
        let exclusive = managed_app_exchange(&self.update)?;
        if managed_app_launch(&executable)
            .err()
            .is_none_or(|error| error.kind() != std::io::ErrorKind::WouldBlock)
        {
            return Err("managed app startup did not respect the exchange lease".into());
        }
        drop(exclusive);
        let _running =
            managed_app_launch(&executable)?.ok_or("missing managed app launch lease")?;
        let installation = shared(Installation::open(&self.update))?;
        let identities = || -> Result<_> {
            let identity = |name| -> Result<_> {
                let metadata = fs::symlink_metadata(self.update.join(name))?;
                Ok((metadata.dev(), metadata.ino()))
            };
            Ok([identity(INSTALLED)?, identity(STAGED)?])
        };
        let before_identities = identities()?;
        let before = self.journal()?.read_only()?;
        let error = installation
            .apply(action, pins.clone())
            .err()
            .ok_or("replaced a running managed app")?;
        let after = self.journal()?.read_only()?;
        if !error
            .to_string()
            .contains("managed Cate app is still running")
            || before != after
            || before_identities != identities()?
        {
            return Err(
                format!("running app refusal did not preserve the journal: {error}").into(),
            );
        }
        let installed_order = match placement {
            Placement::Previous => pins.clone(),
            Placement::Candidate => Pins {
                previous: pins.candidate.clone(),
                candidate: pins.previous.clone(),
            },
        };
        shared(installation.verify_pair(installed_order))
    }

    // The fixture also observes and injects on-disk interruption points.
    fn journal(&self) -> Result<JsonStore<serde_json::Value>> {
        Ok(JsonStore::new(
            &self.update.join(JOURNAL),
            4096,
            serde_json::Value::is_object,
        )?)
    }

    fn durable(&self, journal: &serde_json::Value) -> Result {
        if self.journal()?.load_strict()?.as_ref() != Some(journal) {
            return Err("the app update journal did not survive reopening".into());
        }
        Ok(())
    }

    fn activation_command(&self, pins: &Pins, key: &Path) -> Result<Command> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["desktop-app-update", "activate"])
            .arg(&self.update)
            .arg(&pins.previous)
            .arg(&pins.candidate)
            .arg(&self.engine_fixture)
            .arg(&self.engines)
            .arg(key);
        Ok(command)
    }

    fn feed_activation_command(&self, key: &Path, records: &Path) -> Result<Command> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["desktop-app-update", "activate-feed"])
            .arg(&self.update)
            .arg("stable")
            .arg(records.join("feed.json"))
            .arg(records.join("feed.sig"))
            .arg(self.root.join("app-feed.spki"))
            .arg(&self.engine_fixture)
            .arg(&self.engines)
            .arg(key);
        Ok(command)
    }

    fn sign_feed(&self, signer: &SigningKey, bytes: &[u8]) -> Result {
        fs::write(self.root.join("feed.json"), bytes)?;
        fs::write(
            self.root.join("feed.sig"),
            signer.sign(&super::feed::signing_message(bytes))?,
        )?;
        Ok(())
    }

    fn prepare_feed(&self, pins: &Pins, channel: &str, archive: Option<&Path>) -> Result<String> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["desktop-app-update", "prepare-feed"])
            .arg(&self.update)
            .arg(channel)
            .arg(&pins.previous)
            .arg(&pins.candidate);
        if let Some(file) = archive {
            command.arg(ARCHIVE_URL).arg(file);
        }
        crate::output(&mut command)
    }

    fn stage_feed(&self, curl: &Path) -> Result {
        let manifest = feed::load(
            &self.root.join("feed.json"),
            &self.root.join("feed.sig"),
            &self.root.join("app-feed.spki"),
            &"stable".into(),
        )?;
        transfer_runtime()?.block_on(stage::run(&self.update, manifest, curl))
    }

    fn verify_feed_staging(&self, stable: &str, archive: &[u8], signer: &SigningKey) -> Result {
        let stage = self.update.join(STAGED);
        fs::rename(&stage, self.root.join("archive-source.app"))?;
        let curl = self.root.join("feed-download");
        fs::write(&curl, FIXTURE_DOWNLOAD)?;
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o700))?;
        let payload = self.root.join("download-payload");
        let journal = self.update.join(JOURNAL);
        let previous = fs::read(&journal)?;
        let expect_absent = |message: &str| -> Result {
            let error = self
                .stage_feed(&curl)
                .err()
                .ok_or("invalid archive was staged")?;
            if !error.to_string().contains(message)
                || stage.exists()
                || fs::read(&journal)? != previous
                || fs::read_dir(&self.update)?.any(|entry| {
                    entry.is_ok_and(|entry| {
                        entry
                            .file_name()
                            .as_encoded_bytes()
                            .starts_with(b".archive-stage-")
                    })
                })
            {
                return Err(format!(
                    "archive rejection did not preserve the previous app pair: {error}"
                )
                .into());
            }
            Ok(())
        };

        self.sign_feed(signer, stable.as_bytes())?;
        fs::write(&payload, &archive[..archive.len() - 1])?;
        expect_absent("length differs")?;
        let mut altered = archive.to_vec();
        altered.push(0);
        fs::write(&payload, &altered)?;
        expect_absent("length differs")?;
        altered.pop();
        altered[0] ^= 1;
        fs::write(&payload, altered)?;
        expect_absent("signed digest")?;

        let mut unsafe_tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        unsafe_tar.append_dir(INSTALLED, self.root.join("archive-source.app"))?;
        let mut symlink = tar::Header::new_ustar();
        symlink.set_entry_type(tar::EntryType::Symlink);
        symlink.set_size(0);
        symlink.set_mode(0o777);
        unsafe_tar.append_link(&mut symlink, "Cate.app/unsafe", "../../outside")?;
        let unsafe_archive = unsafe_tar.into_inner()?.finish()?;
        let mut unsafe_feed: serde_json::Value = serde_json::from_str(stable)?;
        unsafe_feed["archive"]["size"] = unsafe_archive.len().into();
        unsafe_feed["archive"]["sha256"] = sha256_hex(&unsafe_archive).into();
        self.sign_feed(signer, &serde_json::to_vec(&unsafe_feed)?)?;
        fs::write(&payload, unsafe_archive)?;
        expect_absent("only regular files and directories")?;

        self.sign_feed(signer, stable.as_bytes())?;
        fs::create_dir(&stage)?;
        fs::write(stage.join("existing"), b"preserve")?;
        if self.stage_feed(&curl).is_ok() || fs::read(stage.join("existing"))? != b"preserve" {
            return Err("existing staged app was replaced".into());
        }
        fs::remove_file(stage.join("existing"))?;
        fs::remove_dir(&stage)?;

        fs::write(&payload, archive)?;
        self.stage_feed(&curl)?;
        fs::remove_file(&payload)?;
        self.stage_feed(&curl)?;
        if fs::read(self.root.join("download-attempts"))? != b"run\nrun\nrun\nrun\nrun\n"
            || fs::read(journal)? != previous
        {
            return Err("retry fetched again or staging changed the recovery journal".into());
        }
        Ok(())
    }

    fn reject_feed(&self, key: &Path, pins: &Pins, error: &str) -> Result {
        let journal = self.update.join(JOURNAL);
        let before = if journal.exists() {
            Some(fs::read(&journal)?)
        } else {
            None
        };
        let output = self.feed_activation_command(key, &self.root)?.output()?;
        let after = if journal.exists() {
            Some(fs::read(&journal)?)
        } else {
            None
        };
        if output.status.success()
            || !String::from_utf8_lossy(&output.stderr).contains(error)
            || before != after
            || self.update.join("candidate-runs").exists()
        {
            return Err(format!(
                "invalid app feed did not preserve the staged transaction: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        let installation = shared(Installation::open(&self.update))?;
        shared(installation.verify_pair(pins.clone()))?;
        Ok(())
    }

    async fn verify_https_feed(
        &self,
        stable: &str,
        archive: &Path,
        signer: &SigningKey,
    ) -> Result<PathBuf> {
        let server = fixture_https::Server::start(&self.root)?;
        let mut payload: serde_json::Value = serde_json::from_str(stable)?;
        payload["archive"]["url"] = server.url("bundle.tar.gz").into();
        let bytes = serde_json::to_vec(&payload)?;
        let signature = signer.sign(&feed::signing_message(&bytes))?;
        fs::write(server.directory.join("feed.json"), &bytes)?;
        fs::write(server.directory.join("feed.sig"), signature)?;
        fs::write(server.directory.join("invalid.sig"), [0; 64])?;
        fs::write(server.directory.join("large.json"), [0; 4097])?;
        let served_archive = server.directory.join("bundle.tar.gz");
        let archive = fs::read(archive)?;
        fs::write(&served_archive, &archive)?;

        let key = self.root.join("app-feed.spki");
        // Retry an applicable feed in the same slot used for the stale claim.
        let records = self.root.join("old-version");
        let discover = async |destination: &Path| {
            feed::discover_and_stage(
                &self.update,
                &"stable".into(),
                &server.url("feed.json"),
                &server.url("feed.sig"),
                &key,
                destination,
                &server.curl,
            )
            .await
        };
        let fetch = async |manifest: &str, signature: &str, destination: &Path, curl: &Path| {
            feed::fetch(
                &"stable".into(),
                &server.url(manifest),
                &server.url(signature),
                &key,
                destination,
                curl,
            )
            .await
        };
        if fetch(
            "feed.json",
            "feed.sig",
            &records,
            Path::new("/usr/bin/curl"),
        )
        .await
        .is_ok()
            || fetch("feed.json", "invalid.sig", &records, &server.curl)
                .await
                .is_ok()
            || fetch("large.json", "feed.sig", &records, &server.curl)
                .await
                .is_ok()
            || records.exists()
        {
            return Err("an invalid HTTPS feed published records".into());
        }
        let journal = self.update.join(JOURNAL);
        let before = fs::read(&journal)?;
        let requests = server.directory.join("requests");
        for (name, claim, version, expected_error, archive_requests) in [
            (
                "downgrade",
                "candidate",
                "2.0.0",
                "must advance product version",
                0,
            ),
            (
                "same-version",
                "candidate",
                "2.1.0+build",
                "must advance product version",
                0,
            ),
            (
                "old-version",
                "previous",
                "2.0.0",
                "version does not match",
                0,
            ),
            (
                "new-version",
                "candidate",
                "2.3.0",
                "version does not match",
                1,
            ),
        ] {
            let mut wrong = payload.clone();
            wrong["versions"][claim] = version.into();
            let wrong = serde_json::to_vec(&wrong)?;
            fs::write(server.directory.join("feed.json"), &wrong)?;
            fs::write(
                server.directory.join("feed.sig"),
                signer.sign(&feed::signing_message(&wrong))?,
            )?;
            let seen = fs::read_to_string(&requests)?;
            let destination = self.root.join(name);
            let error = discover(&destination)
                .await
                .expect_err("invalid version claim cannot stage");
            let after = fs::read_to_string(&requests)?;
            let new_requests = after
                .strip_prefix(&seen)
                .ok_or("feed request log changed")?;
            if !error.to_string().contains(expected_error)
                || new_requests
                    .lines()
                    .filter(|path| *path == "/bundle.tar.gz")
                    .count()
                    != archive_requests
                || destination.exists() != (archive_requests != 0)
                || self.update.join(STAGED).exists()
                || fs::read(&journal)? != before
            {
                return Err(
                    format!("invalid {name} version claim changed the installation").into(),
                );
            }
        }
        fs::write(server.directory.join("feed.json"), &bytes)?;
        fs::write(server.directory.join("feed.sig"), signature)?;
        let seen = fs::read_to_string(&requests)?;
        {
            let _owner = shared(Installation::open(&self.update))?;
            if discover(&records).await.is_ok()
                || records.exists()
                || fs::read_to_string(&requests)? != format!("{seen}/feed.json\n/feed.sig\n")
                || fs::read(&journal)? != before
            {
                return Err("busy installation published discovery records".into());
            }
        }
        let cancelled = self.root.join("cancelled-feed");
        let hold = server.directory.join("hold-archive");
        fs::write(&hold, [])?;
        let (stage, pid) = {
            let mut transfer = pin!(discover(&cancelled));
            let stage = tokio::select! {
                result = &mut transfer => {
                    return Err(format!("archive transfer finished before cancellation: {result:?}").into());
                }
                observed = timeout(Duration::from_secs(5), async {
                    loop {
                        for entry in fs::read_dir(&self.update)? {
                            let entry = entry?;
                            if entry.file_name().as_encoded_bytes().starts_with(b".archive-stage-")
                                && entry.path().join("desktop-app.tar.gz").metadata().is_ok_and(|file| file.len() > 0)
                            {
                                return std::io::Result::Ok(entry.path());
                            }
                        }
                        sleep(Duration::from_millis(10)).await;
                    }
                }) => observed??,
            };
            let pid = fs::read_to_string(server.directory.join("transfer-pid"))?;
            let pid = Pid::from_raw(pid.trim().parse()?).ok_or("invalid archive transfer PID")?;
            test_kill_process(pid)?;
            (stage, pid)
        };
        timeout(Duration::from_secs(3), async {
            while test_kill_process(pid) != Err(Errno::SRCH) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        fs::remove_file(hold)?;
        if self.update.join(STAGED).exists()
            || stage.exists()
            || fs::read(&journal)? != before
            || fs::read(cancelled.join("feed.json"))? != bytes
            || fs::read(cancelled.join("feed.sig"))? != signature
        {
            return Err(
                "cancelling archive transfer changed installation state or lost signed records"
                    .into(),
            );
        }
        let before_retry = fs::read_to_string(&requests)?;
        stage::run(
            &self.update,
            feed::load(
                &cancelled.join("feed.json"),
                &cancelled.join("feed.sig"),
                &key,
                &"stable".into(),
            )?,
            &server.curl,
        )
        .await?;
        if fs::read_to_string(&requests)? != format!("{before_retry}/bundle.tar.gz\n")
            || fs::read(&journal)? != before
        {
            return Err("cancelled archive did not retry from its verified feed records".into());
        }
        fs::rename(self.update.join(STAGED), self.root.join("cancel-retry.app"))?;

        fs::write(&served_archive, &archive[..archive.len() - 1])?;
        let error = discover(&records)
            .await
            .expect_err("truncated HTTPS archive cannot stage");
        if !error
            .to_string()
            .contains("after saving the verified app feed")
            || self.update.join(STAGED).exists()
            || fs::read(&journal)? != before
        {
            return Err("failed automatic staging changed the installation".into());
        }
        if fs::read(records.join("feed.json"))? != bytes
            || fs::read(records.join("feed.sig"))? != signature
        {
            return Err("fetched records changed the signed bytes".into());
        }
        let expected = fs::read_to_string(&requests)?;
        if fetch("feed.json", "feed.sig", &records, &server.curl)
            .await
            .is_ok()
            || fs::read_to_string(&requests)? != expected
        {
            return Err("an occupied feed destination was fetched again".into());
        }
        fs::write(&served_archive, archive)?;
        stage::run(
            &self.update,
            feed::load(
                &records.join("feed.json"),
                &records.join("feed.sig"),
                &key,
                &"stable".into(),
            )?,
            &server.curl,
        )
        .await?;
        if !expected.ends_with("/feed.json\n/feed.sig\n/bundle.tar.gz\n")
            || fs::read_to_string(&requests)? != format!("{expected}/bundle.tar.gz\n")
            || fs::read(&journal)? != before
        {
            return Err("the signed archive was not retried from the saved verified feed".into());
        }
        fs::rename(
            self.update.join(STAGED),
            self.root.join("retried-online-stage.app"),
        )?;
        let fresh = self.root.join("online-staged-feed");
        discover(&fresh).await?;
        if fs::read(journal)? != before
            || fs::read(fresh.join("feed.json"))? != bytes
            || fs::read(fresh.join("feed.sig"))? != signature
            || fs::read_to_string(&requests)?
                != format!("{expected}/bundle.tar.gz\n/feed.json\n/feed.sig\n/bundle.tar.gz\n")
        {
            return Err("successful online staging changed the journal or signed records".into());
        }
        let mut legacy = payload;
        legacy["format"] = 1.into();
        legacy
            .as_object_mut()
            .expect("app feed object")
            .remove("versions");
        let legacy = serde_json::to_vec(&legacy)?;
        fs::write(server.directory.join("feed.json"), &legacy)?;
        fs::write(
            server.directory.join("feed.sig"),
            signer.sign(&feed::signing_message(&legacy))?,
        )?;
        let legacy_records = self.root.join("legacy-feed");
        let before_legacy = fs::read_to_string(&requests)?;
        let rejection = discover(&legacy_records)
            .await
            .expect_err("online staging requires version claims");
        if !rejection.to_string().contains("version-bound feed") {
            return Err(rejection);
        }
        if legacy_records.exists() {
            return Err("legacy feed occupied the automatic staging records".into());
        }
        fetch("feed.json", "feed.sig", &legacy_records, &server.curl).await?;
        stage::run(
            &self.update,
            feed::load(
                &legacy_records.join("feed.json"),
                &legacy_records.join("feed.sig"),
                &key,
                &"stable".into(),
            )?,
            &server.curl,
        )
        .await?;
        if fs::read_to_string(&requests)?
            != format!("{before_legacy}/feed.json\n/feed.sig\n/feed.json\n/feed.sig\n")
        {
            return Err("legacy explicit stage did not reuse the verified candidate".into());
        }
        Ok(fresh)
    }

    fn reject_live_startup(
        &self,
        previous: &str,
        key: &Path,
        label: &str,
        program: &str,
        expected_error: &str,
    ) -> Result {
        let pins = Pins {
            previous: previous.into(),
            candidate: self.compile_app(STAGED, label, program)?,
        };
        let installed = self.update.join(INSTALLED);
        let staged = self.update.join(STAGED);
        let pair = || -> Result<_> {
            Ok([
                fs::metadata(&installed)?.ino(),
                fs::metadata(&staged)?.ino(),
            ])
        };
        let identities = pair()?;
        let prior_runs = self.update.join("prior-runs");
        let mut expected_runs = match fs::read(&prior_runs) {
            Ok(runs) => runs,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        expected_runs.extend_from_slice(b"run\n");
        let runtime = transfer_runtime()?;
        let activate = || -> Result<_> {
            let outcome = shared(
                runtime.block_on(cate_foundation::macos_app_update::activate(
                    &self.update,
                    pins.clone(),
                    &self.engine_fixture,
                    &self.engines,
                    key,
                )),
            )?;
            Ok(serde_json::to_value(outcome)?)
        };
        let activated = activate()?;
        if activated["phase"] != "restored"
            || activated["previousRelaunched"] != true
            || activated["startupError"] != expected_error
            || pair()? != identities
        {
            return Err(
                format!("{label} did not roll back with the expected readiness error").into(),
            );
        }
        let pid_path = self.update.join("rejected-candidate-pid");
        let pid = fs::read_to_string(&pid_path)?;
        let pid = Pid::from_raw(pid.trim().parse()?).ok_or("invalid candidate PID")?;
        if test_kill_process(pid) != Err(Errno::SRCH) {
            return Err(format!("{label} survived rollback").into());
        }
        fs::remove_file(pid_path)?;
        wait_for_bytes(&prior_runs, &expected_runs)?;
        let retry = activate()?;
        if retry["phase"] != "restored"
            || retry.get("previousRelaunched").is_some()
            || fs::read(prior_runs)? != expected_runs
        {
            return Err(format!("{label} rollback was not idempotent").into());
        }
        fs::rename(
            self.update.join(STAGED),
            self.root.join(format!("{label}.app")),
        )?;
        Ok(())
    }

    fn verify_activation(&mut self) -> Result {
        self.update = self.root.join("activation");
        fs::DirBuilder::new().mode(0o700).create(&self.update)?;
        let key_path = self.root.join("app-recovery-engine.spki");

        let previous = self.compile_app(INSTALLED, "activation-previous", PRIOR_APP)?;
        let pins = Pins {
            previous: previous.clone(),
            candidate: self.app(STAGED, "activation-failed", 79)?,
        };
        let restored = crate::output(&mut self.activation_command(&pins, &key_path)?)?;
        let restored = serde_json::from_str::<serde_json::Value>(&restored)?;
        if restored["phase"] != "restored"
            || restored["previousRelaunched"] != true
            || restored["startupError"].as_str().is_none_or(str::is_empty)
        {
            return Err("activation did not report failed startup and restoration".into());
        }
        self.apply("rollback", &pins, "restored")?;
        wait_for_bytes(&self.update.join("prior-runs"), b"run\n")?;
        let retry = crate::output(&mut self.activation_command(&pins, &key_path)?)?;
        let retry = serde_json::from_str::<serde_json::Value>(&retry)?;
        if retry["phase"] != "restored" || retry.get("previousRelaunched").is_some() {
            return Err("retry launched an app for a completed rollback".into());
        }
        fs::rename(
            self.update.join(STAGED),
            self.root.join("activation-failed.app"),
        )?;
        self.reject_live_startup(
            &previous,
            &key_path,
            "activation-malformed",
            MALFORMED_APP,
            "app did not confirm startup readiness",
        )?;
        self.reject_live_startup(
            &previous,
            &key_path,
            "activation-partial",
            PARTIAL_READY_APP,
            "app readiness deadline",
        )?;

        let candidate = self.compile_app(STAGED, "activation-interrupted", READY_APP)?;
        let pins = Pins {
            previous: previous.clone(),
            candidate,
        };
        self.apply("replace", &pins, "pending")?;
        let saved = {
            let mut store = self.journal()?;
            let mut record = store
                .load_strict()?
                .ok_or("missing activation fixture journal")?;
            record["phase"] = serde_json::to_value(Phase::Activating)?;
            store.save(&record)?;
            record
        };
        if self
            .activation_command(&pins, &key_path)?
            .output()?
            .status
            .success()
            || self.update.join("candidate-runs").exists()
        {
            return Err("retry launched an app after an interrupted activation".into());
        }
        self.durable(&saved)?;
        self.apply("rollback", &pins, "restored")?;
        fs::rename(
            self.update.join(STAGED),
            self.root.join("activation-interrupted.app"),
        )?;
        let candidate = self.compile_app(STAGED, "activation-ready", READY_APP)?;
        let pins = Pins {
            previous,
            candidate,
        };
        let (signer, _) = SigningKey::generate()?;
        fs::write(self.root.join("app-feed.spki"), signer.public_key())?;
        let archive_path = self.root.join("publisher-app.tar.gz");
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["desktop-app-update", "archive"])
            .arg(self.update.join(STAGED))
            .arg(&archive_path);
        let receipt: serde_json::Value = serde_json::from_str(&crate::output(&mut command)?)?;
        if receipt["codeDirectoryHash"].as_str() != Some(pins.candidate.as_str()) {
            return Err("publisher archive did not authenticate the signed candidate".into());
        }
        let original_archive = fs::read(&archive_path)?;
        if command.output()?.status.success() || fs::read(&archive_path)? != original_archive {
            return Err("publisher archive replaced an occupied destination".into());
        }
        let unsigned_app = self.root.join("unsigned.app");
        let absent_archive = self.root.join("unsigned.tar.gz");
        fs::create_dir(&unsigned_app)?;
        if archive::create(&unsigned_app, &absent_archive).is_ok() || absent_archive.exists() {
            return Err("publisher archive accepted an unsigned bundle".into());
        }
        let stable = self.prepare_feed(&pins, "stable", Some(&archive_path))?;
        self.sign_feed(&signer, stable.as_bytes())?;
        fs::write(self.root.join("feed.json"), format!("{stable}\n"))?;
        self.reject_feed(&key_path, &pins, "signature verification failed")?;

        let beta = self.prepare_feed(&pins, "beta", None)?;
        self.sign_feed(&signer, beta.as_bytes())?;
        self.reject_feed(&key_path, &pins, "requested channel and target")?;

        let mut wrong: serde_json::Value = serde_json::from_str(&stable)?;
        wrong["target"] = "aarch64-unknown-linux-gnu".into();
        self.sign_feed(&signer, &serde_json::to_vec(&wrong)?)?;
        self.reject_feed(&key_path, &pins, "requested channel and target")?;

        let mut wrong: serde_json::Value = serde_json::from_str(&stable)?;
        wrong["pins"]["previous"] = "0".repeat(40).into();
        self.sign_feed(&signer, &serde_json::to_vec(&wrong)?)?;
        self.reject_feed(&key_path, &pins, "pinned code identity verification")?;

        let mut wrong: serde_json::Value = serde_json::from_str(&stable)?;
        wrong["versions"]["candidate"] = "2.3.0".into();
        self.sign_feed(&signer, &serde_json::to_vec(&wrong)?)?;
        self.reject_feed(&key_path, &pins, "version does not match")?;

        let previous_running = managed_app_launch(&self.update.join(INSTALLED).join(EXECUTABLE))?
            .ok_or("missing managed app lease during staging")?;
        self.verify_feed_staging(&stable, &fs::read(&archive_path)?, &signer)?;
        fs::rename(
            self.update.join(STAGED),
            self.root.join("controlled-stage.app"),
        )?;
        let records = transfer_runtime()?.block_on(self.verify_https_feed(
            &stable,
            &archive_path,
            &signer,
        ))?;
        drop(previous_running);
        for _ in 0..2 {
            let accepted = crate::output(&mut self.feed_activation_command(&key_path, &records)?)?;
            if serde_json::from_str::<serde_json::Value>(&accepted)?["phase"] != "accepted" {
                return Err("activation did not accept an observed healthy startup".into());
            }
        }
        wait_for_bytes(&self.update.join("candidate-runs"), b"run\n")?;
        fs::write(self.update.join("candidate-stop"), [])?;
        wait_for_bytes(&self.update.join("candidate-exited"), b"done\n")?;
        Ok(())
    }
}

const PRIOR_APP: &str = r#"
#include <stdio.h>
int main(void) {
    FILE *runs = fopen("prior-runs", "a");
    if (!runs) return 1;
    fputs("run\n", runs);
    return fclose(runs);
}
"#;

const MALFORMED_APP: &str = r#"
#include <stdio.h>
#include <unistd.h>
int main(void) {
    alarm(15);
    FILE *started = fopen("rejected-candidate-pid", "w");
    if (!started) return 1;
    if (fprintf(started, "%d\n", getpid()) < 0 || fclose(started)) return 2;
    if (fputs("CATE-APP-WRONG\n", stdout) == EOF || fflush(stdout)) return 3;
    while (1) pause();
}
"#;

const PARTIAL_READY_APP: &str = r#"
#include <stdio.h>
#include <unistd.h>
int main(void) {
    alarm(20);
    FILE *started = fopen("rejected-candidate-pid", "w");
    if (!started) return 1;
    if (fprintf(started, "%d\n", getpid()) < 0 || fclose(started)) return 2;
    if (fputs("CATE-APP-", stdout) == EOF || fflush(stdout)) return 3;
    while (1) pause();
}
"#;

#[test]
fn malformed_readiness_reaps_candidate_and_restores_once() -> Result {
    assert_rejected_live_startup(
        "activation-malformed",
        MALFORMED_APP,
        "app did not confirm startup readiness",
    )
}

#[test]
fn partial_readiness_times_out_reaps_candidate_and_restores_once() -> Result {
    assert_rejected_live_startup(
        "activation-partial",
        PARTIAL_READY_APP,
        "app readiness deadline",
    )
}

#[cfg(test)]
fn assert_rejected_live_startup(label: &str, program: &str, expected_error: &str) -> Result {
    let fixture = Fixture::prepare()?;
    fs::DirBuilder::new().mode(0o700).create(&fixture.engines)?;
    let key = fixture.root.join("engine-release.spki");
    let (signer, _) = SigningKey::generate()?;
    fs::write(&key, signer.public_key())?;
    let previous = fixture.compile_app(INSTALLED, "activation-previous", PRIOR_APP)?;
    fixture.reject_live_startup(&previous, &key, label, program, expected_error)
}

const FIXTURE_DOWNLOAD: &str = r#"#!/bin/sh
[ "$1" = --disable ] || exit 64
case " $* " in
    *' --proto =https --proto-redir =https '*' --url https://fixture.invalid/Cate.app.tar.gz ') ;;
    *) exit 64 ;;
esac
root=${0%/*}
printf 'run\n' >> "$root/download-attempts"
exec /bin/cat "$root/download-payload"
"#;

const READY_APP: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(void) {
    const char *probe = getenv("CATE_DESKTOP_UPDATE_PROBE");
    if (!probe || strcmp(probe, "1")) return 2;
    FILE *runs = fopen("candidate-runs", "a");
    if (!runs) return 3;
    fputs("run\n", runs);
    if (fclose(runs)) return 4;
    if (fputs("CATE-APP-READY\n", stdout) == EOF || fflush(stdout)) return 5;
    const char *root = getenv("CATE_DESKTOP_DATA_ROOT");
    if (!root) return 6;
    while (access(root, F_OK) == 0 && access("candidate-stop", F_OK) != 0) usleep(10000);
    FILE *finished = fopen("candidate-exited", "w");
    if (!finished) return 7;
    fputs("done\n", finished);
    return fclose(finished);
}
"#;

fn wait_for_bytes(path: &Path, expected: &[u8]) -> Result {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match fs::read(path) {
            Ok(bytes) if bytes == expected => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Err(format!("expected app startup evidence at {}", path.display()).into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn bundle_hash(app: &Path) -> Result<String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4"])
        .arg(app)
        .output()?;
    if !output.status.success() {
        return Err("could not obtain the fixture app's native code directory hash".into());
    }
    let description = std::str::from_utf8(&output.stderr)?;
    let hash = description
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .filter(|hash| valid_hash(hash))
        .ok_or("the fixture app does not expose a code directory hash")?;
    Ok(hash.to_owned())
}

fn seed_engine(fixture: &Fixture) -> Result<(PathBuf, PathBuf)> {
    let binaries = crate::testing::native_fixtures(&crate::root(), None, false)?;
    let built_engine = binaries
        .get("CATE_TEST_ENGINE")
        .ok_or("missing signed fixture engine input")?;
    // The shared Cargo output path may later be overwritten by an ordinary
    // build without fixture identity. Retain this run's bytes before building
    // the seeder and use the same artifact for every assertion.
    let engine = fixture.root.join("fixture-engine");
    fs::copy(built_engine, &engine)?;
    let mut build = crate::cargo();
    build.args([
        "test",
        "--no-run",
        "-p",
        "cate-desktop",
        "--test",
        "local_workspace",
    ]);
    let harness = crate::building::executables(
        build,
        Some("cate-test-fixture"),
        "test",
        &["local_workspace"],
    )?
    .remove("local_workspace")
    .ok_or("Cargo did not report the app recovery engine fixture harness")?;
    fixture.engine_check(&harness, &engine, ENGINE_SEED)?;
    Ok((harness, engine))
}

pub(crate) fn test_app_update() -> Result {
    let mut fixture = Fixture::prepare()?;
    let (harness, engine) = seed_engine(&fixture)?;
    let selection = fixture.engine_selection()?;
    let before = fs::read(&selection)?;
    let previous = fixture.app(INSTALLED, "previous-app", 0)?;
    let candidate = fixture.app(STAGED, "candidate-startup-failed", 79)?;
    let pins = Pins {
        previous,
        candidate,
    };
    fixture.launch("previous-app", 0)?;
    fixture.reject_live_exchange(Action::Replace, &pins, Placement::Previous)?;

    // Interruption before the exchange must preserve the original runnable app,
    // and an exact retry owns the same previously verified pair.
    let journal = {
        let installation = shared(Installation::open(&fixture.update))?;
        shared(installation.prepare_exchange(pins.clone()))?;
        fixture
            .journal()?
            .load_strict()?
            .ok_or("missing pending fixture journal")?
    };
    fixture.durable(&journal)?;
    fixture.launch("previous-app", 0)?;
    fixture.reject_live_exchange(Action::Replace, &pins, Placement::Previous)?;
    fixture.apply("replace", &pins, "pending")?;
    fixture.apply("replace", &pins, "pending")?;
    fixture.launch("candidate-startup-failed", 79)?;
    fixture.reject_live_exchange(Action::Rollback, &pins, Placement::Candidate)?;

    let installed_path = fixture.update.join(INSTALLED);
    let held_candidate = fixture.root.join("held-candidate.app");
    fs::rename(&installed_path, &held_candidate)?;
    fs::create_dir(&installed_path)?;
    let unrelated = installed_path.join("unrelated.txt");
    fs::write(&unrelated, "untouched")?;
    if shared(Installation::open(&fixture.update))?
        .apply(Action::Rollback, pins.clone())
        .is_ok()
        || fs::read(&unrelated)? != b"untouched"
    {
        return Err("rollback replaced an unrelated installed path".into());
    }
    fs::remove_file(unrelated)?;
    fs::remove_dir(&installed_path)?;
    fs::rename(&held_candidate, &installed_path)?;

    // Retain the original candidate directory even after its contents are damaged.
    // Rollback trusts the preserved previous app and the journaled directory identities.
    let candidate_resource = fixture
        .update
        .join(INSTALLED)
        .join("Contents/Resources/build.txt");
    let mut resource = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&candidate_resource)?;
    resource.write_all(b"candidate damaged")?;
    resource.sync_all()?;
    if shared(Installation::open(&fixture.update))?
        .apply(Action::Accept, pins.clone())
        .is_ok()
    {
        return Err("damaged candidate was accepted".into());
    }
    fixture.apply("rollback", &pins, "restored")?;
    fixture.apply("rollback", &pins, "restored")?;
    fixture.launch("previous-app", 0)?;
    fixture.engine_check(&harness, &engine, ENGINE_VERIFY)?;
    if fs::read(&selection)? != before
        || fs::read(
            fixture
                .update
                .join(STAGED)
                .join("Contents/Resources/build.txt"),
        )? != b"candidate damaged"
        || !fixture.update.join(JOURNAL).is_file()
        || fixture
            .journal()?
            .read_only()?
            .is_none_or(|record| record["phase"] != "restored")
    {
        return Err("rollback changed the engine selection or discarded recovery evidence".into());
    }

    fs::rename(
        fixture.update.join(STAGED),
        fixture.root.join("failed-candidate.app"),
    )?;
    let healthy_pins = Pins {
        previous: pins.previous,
        candidate: fixture.app(STAGED, "healthy-candidate", 0)?,
    };
    fixture.apply("replace", &healthy_pins, "pending")?;
    fixture.launch("healthy-candidate", 0)?;
    fixture.apply("accept", &healthy_pins, "accepted")?;
    fixture.apply("accept", &healthy_pins, "accepted")?;
    fixture.verify_activation()?;
    if fs::read(selection)? != before {
        return Err("successful app acceptance changed the engine selection".into());
    }
    println!(
        "{}",
        serde_json::json!({
            "scenario": "packaged-app-recovery",
            "candidateExit": 79,
            "previousRelaunched": true,
            "engineSelectionPreserved": true,
            "candidateRetained": true,
            "unrelatedDestinationPreserved": true,
            "healthyCandidateAccepted": true,
            "automaticStartupRollback": true,
            "malformedReadinessCandidateReapedAndRestored": true,
            "readyCandidateAccepted": true,
            "interruptedActivationFenced": true,
            "stagedFeedActivation": true,
            "tamperedAndWrongFeedPreservedApps": true,
            "authenticatedArchiveStagedWithoutReplacement": true,
            "invalidArchivePreservedInstalledApp": true,
            "httpsFeedFetchedAndActivated": true,
            "cancelledArchiveTransferReapedAndRetried": true,
            "interruptedOnlineStagingRetriedFromVerifiedRecords": true,
            "versionBoundOnlineStagingRejectedDowngradeAndMismatches": true,
            "runningAppProtectedDuringExchange": true
        })
    );
    Ok(())
}
