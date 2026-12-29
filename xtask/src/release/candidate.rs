//! macOS release candidates and the distribution gate.
//!
//! `package` builds, signs and verifies a complete app from one source
//! identity. What it signs with comes from the environment:
//!
//! - `CATE_MAC_SIGN_IDENTITY` (and `CATE_MAC_KEYCHAIN`): a Developer ID
//!   identity, with a secure timestamp. Without it the app is ad-hoc signed.
//! - `CATE_NOTARY_PROFILE`: a `notarytool` keychain profile; the app and the
//!   disk image are then notarized and stapled.
//! - `CATE_ENGINE_RELEASE_KEY`: the production engine key, base64 of its
//!   PKCS#8. Without it a fresh key signs, whose secret never leaves this
//!   process.
//!
//! The `release-gate` command then says what is still missing.

use super::beta;
use crate::{Result, building, root};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use cate_foundation::{
    APP_BUNDLE, APP_IDENTIFIER, APP_NAME, EngineReleaseChannel, SigningKey,
    macos_app_update::{self, Pins, mach_o},
    prepare_private_directory, sha256_hex,
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
};

mod entitlements;

const RECEIPT: &str = "release-candidate.json";
const CHECKSUMS: &str = "SHA256SUMS";
const KEY: &str = "release-key.spki";
const APP: &str = "app/Cate Beta.app";

struct Options {
    output_root: PathBuf,
    build: Option<String>,
    /// Only the app, with the Browser, for this Mac.
    local: bool,
    /// The update archive of the beta before this one, to sign the update feed.
    previous_app: Option<PathBuf>,
}

fn options(args: &[String]) -> Result<Options> {
    let mut output_root = None;
    let mut build = None;
    let mut derive = false;
    let mut local = false;
    let mut previous_app = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--output-root" if output_root.is_none() => {
                output_root = Some(PathBuf::from(
                    args.next().ok_or("--output-root requires a directory")?,
                ));
            }
            "--build-id" if build.is_none() && !derive => {
                build = Some(args.next().ok_or("--build-id requires a value")?.clone());
            }
            "--derive-build-id" if build.is_none() && !derive => derive = true,
            "--local" if !local => local = true,
            "--previous-app" if previous_app.is_none() => {
                previous_app = Some(PathBuf::from(
                    args.next().ok_or("--previous-app requires an archive")?,
                ));
            }
            _ => return Err(format!("unknown or repeated package argument: {flag}").into()),
        }
    }
    if build.is_none() && !derive {
        return Err("package requires --build-id <id> or --derive-build-id".into());
    }
    Ok(Options {
        output_root: output_root.ok_or("package requires --output-root <private directory>")?,
        build,
        local,
        previous_app,
    })
}

fn os(values: &[&dyn AsRef<std::ffi::OsStr>]) -> Vec<OsString> {
    values
        .iter()
        .map(|value| value.as_ref().to_owned())
        .collect()
}

fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn sign_input(signer: &SigningKey, input: &Path, signature: &Path) -> Result {
    write_new(signature, &signer.sign(&fs::read(input)?)?, 0o644)
}

fn minimum(path: &Path) -> Result<String> {
    let (_, minimum) =
        mach_o(&mut File::open(path)?).map_err(|error| -> Box<dyn std::error::Error> { error })?;
    Ok(minimum)
}

fn codesign(args: &[&str], path: &Path) -> Result {
    crate::run(Command::new("/usr/bin/codesign").args(args).arg(path))
}

fn code_directory_hash(app: &Path) -> Result<String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4"])
        .arg(app)
        .output()?;
    let description = String::from_utf8(output.stderr)?;
    description
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .map(str::to_owned)
        .ok_or_else(|| "the signed app does not expose a code directory hash".into())
}

/// Copy one executable the notices describe into the candidate, so later
/// builds in the shared target directory cannot change the packaged bytes.
fn retain(
    built: &std::collections::BTreeMap<String, PathBuf>,
    name: &str,
    directory: &Path,
    pin: &str,
) -> Result<PathBuf> {
    let source = built
        .get(name)
        .ok_or_else(|| format!("the release build did not report {name}"))?;
    let retained = directory.join(name);
    let bytes = fs::read(source)?;
    write_new(&retained, &bytes, 0o755)?;
    if minimum(&retained)? != pin {
        return Err(format!("{name} does not target macOS {pin}").into());
    }
    Ok(retained)
}

/// Everything the bundle signs, innermost first, with the role whose
/// entitlements it carries. Most nested code carries none.
fn bundle_code(app: &Path) -> Vec<(PathBuf, Option<&'static str>)> {
    let contents = app.join("Contents");
    let mut code: Vec<(PathBuf, Option<&'static str>)> = [
        contents.join(crate::desktop_bundle::bonjour::HELPER_RELATIVE_PATH),
        contents.join("XPCServices/CateBrowserBroker.xpc"),
    ]
    .into_iter()
    .filter(|path| path.exists())
    .map(|path| (path, None))
    .collect();
    if contents
        .join(crate::desktop_bundle::browser_host::BUNDLE)
        .is_dir()
    {
        for part in crate::desktop_bundle::browser_host::signed_parts(&contents) {
            let name = part.file_name().and_then(|name| name.to_str());
            let jit = name.is_some_and(|name| {
                name.ends_with("Helper (Renderer).app") || name.ends_with("Helper (GPU).app")
            });
            code.push((part, jit.then_some("browser-jit")));
        }
    }
    code.push((app.to_owned(), Some("desktop")));
    code
}

/// What signs: a Developer ID from the environment, else ad hoc.
struct Identity {
    name: Option<String>,
    keychain: Option<String>,
}

impl Identity {
    fn from_environment() -> Self {
        let read = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        Self {
            name: read("CATE_MAC_SIGN_IDENTITY"),
            keychain: read("CATE_MAC_KEYCHAIN"),
        }
    }

    fn arguments(&self) -> Vec<String> {
        let mut args = vec!["--force".to_owned(), "--sign".to_owned()];
        match &self.name {
            Some(name) => args.extend([name.clone(), "--timestamp".to_owned()]),
            None => args.extend(["-".to_owned(), "--timestamp=none".to_owned()]),
        }
        if let Some(keychain) = &self.keychain {
            args.extend(["--keychain".to_owned(), keychain.clone()]);
        }
        args
    }

    fn sign(&self, path: &Path, role: Option<&str>) -> Result {
        let mut command = Command::new("/usr/bin/codesign");
        command
            .args(self.arguments())
            .args(["--options", "runtime"]);
        if let Some(role) = role {
            command.arg("--entitlements").arg(entitlements::path(role)?);
        }
        crate::run(command.arg(path))
    }
}

/// Submits to Apple and waits; a refusal shows Apple's log.
fn notarize(identity: &Identity, profile: &str, file: &Path) -> Result {
    let notarytool = |args: &[&str]| {
        let mut command = Command::new("/usr/bin/xcrun");
        command.arg("notarytool").args(args);
        command.args(["--keychain-profile", profile]);
        if let Some(keychain) = &identity.keychain {
            command.args(["--keychain", keychain]);
        }
        command
    };
    let output = notarytool(&["submit", "--wait", "--output-format", "json"])
        .arg(file)
        .output()?;
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    if answer["status"] == "Accepted" {
        return Ok(());
    }
    if let Some(id) = answer["id"].as_str() {
        let _ = notarytool(&["log", id]).status();
    }
    Err(format!(
        "notarization of {} was not accepted: {answer} {}",
        file.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .into())
}

fn staple(path: &Path) -> Result {
    crate::run(
        Command::new("/usr/bin/xcrun")
            .args(["stapler", "staple"])
            .arg(path),
    )
}

/// The key that signs the engine archive and the update feed: the production
/// key from the environment, which must be the pinned one, else a fresh one.
fn release_key(encoded: Option<String>, pinned: Option<&str>) -> Result<(SigningKey, bool)> {
    let Some(encoded) = encoded.filter(|value| !value.trim().is_empty()) else {
        let (signer, secret) = SigningKey::generate()?;
        drop(secret);
        return Ok((signer, false));
    };
    // No error here may repeat any part of the value.
    let secret = BASE64
        .decode(encoded.trim())
        .map_err(|_| "CATE_ENGINE_RELEASE_KEY is not base64")?;
    let signer = SigningKey::from_pkcs8(&secret)
        .map_err(|_| "CATE_ENGINE_RELEASE_KEY is not an Ed25519 PKCS#8 key")?;
    if pinned != Some(sha256_hex(signer.public_key()).as_str()) {
        return Err(
            "CATE_ENGINE_RELEASE_KEY is not the key pinned in config/macos-release.json".into(),
        );
    }
    Ok((signer, true))
}

fn copy_app(from: &Path, to: &Path) -> Result {
    crate::run(Command::new("/usr/bin/ditto").arg(from).arg(to))
}

/// A disk image with the app and a link to Applications.
fn disk_image(app: &Path, scratch: &Path, image: &Path) -> Result {
    let content = scratch.join("image");
    prepare_private_directory(&content)?;
    copy_app(app, &content.join(APP_BUNDLE))?;
    std::os::unix::fs::symlink("/Applications", content.join("Applications"))?;
    // `hdiutil` fails now and then while macOS still looks at the new files.
    const TRIES: u64 = 5;
    for attempt in 1..=TRIES {
        let made = crate::run(
            Command::new("/usr/bin/hdiutil")
                .args(["create", "-ov", "-volname", APP_NAME, "-format", "UDZO"])
                .arg("-srcfolder")
                .arg(&content)
                .arg(image),
        );
        match made {
            Ok(()) => break,
            Err(error) if attempt == TRIES => return Err(error),
            Err(error) => eprintln!("disk image, attempt {attempt}: {error}"),
        }
        std::thread::sleep(std::time::Duration::from_secs(20 * attempt));
    }
    fs::remove_dir_all(&content)?;
    Ok(())
}

/// The signed update feed from the previous beta to this one.
fn update_feed(
    previous: &Path,
    app: &Path,
    archive: &Path,
    scratch: &Path,
    signer: &SigningKey,
    target: &str,
    dist: &Path,
) -> Result<Vec<String>> {
    let pair = scratch.join("feed");
    prepare_private_directory(&pair)?;
    let pair = pair.canonicalize()?;
    crate::run(
        Command::new("/usr/bin/tar")
            .args(["--no-same-owner", "-xzf"])
            .arg(previous)
            .arg("-C")
            .arg(&pair),
    )?;
    copy_app(app, &pair.join(macos_app_update::STAGED))?;
    let pins = Pins {
        previous: code_directory_hash(&pair.join(macos_app_update::INSTALLED))?,
        candidate: code_directory_hash(app)?,
    };
    let name = archive
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("invalid update archive name")?;
    let url = beta::download_url(name);
    let manifest = macos_app_update::prepare(
        &pair,
        EngineReleaseChannel::Beta,
        pins,
        Some((&url, archive)),
    )
    .map_err(|error| format!("update feed: {error}"))?;
    let [feed, signature] = beta::feed_names(target);
    write_new(&dist.join(&feed), manifest.as_bytes(), 0o644)?;
    write_new(
        &dist.join(&signature),
        &signer.sign(&macos_app_update::signing_message(manifest.as_bytes()))?,
        0o644,
    )?;
    fs::remove_dir_all(&pair)?;
    Ok(vec![feed, signature])
}

pub(crate) fn package(args: &[String]) -> Result {
    let options = options(args)?;
    let target = crate::host()?;
    if !building::native_desktop_target(&target) {
        return Err("the release candidate requires a macOS host".into());
    }
    let pinned = building::macos_minimum()?;
    let derived = options.build.is_none();
    let build = match options.build {
        Some(build) => build,
        None => crate::build_identity::derive(&root())?,
    };
    let output_root = options.output_root.canonicalize()?;
    if !output_root.starts_with(root().join("target").canonicalize()?) {
        return Err("use a private output root under target/".into());
    }
    let candidate = output_root.join(format!("{build}-{target}"));
    if candidate.exists() {
        return Err(format!(
            "{} already exists; candidates are immutable",
            candidate.display()
        )
        .into());
    }
    for directory in ["", "engine", "archives", "scratch", "app", "dist"] {
        prepare_private_directory(&candidate.join(directory))?;
    }

    // Assets: the candidate records what is still pending; the gate rejects it.
    crate::assets::check(false)?;
    let manifest = crate::json_file("assets/manifest.json")?;
    let pending_assets = manifest["pending"].clone();

    let identity = Identity::from_environment();
    let notary = std::env::var("CATE_NOTARY_PROFILE")
        .ok()
        .filter(|profile| !profile.is_empty());
    if notary.is_some() && identity.name.is_none() {
        return Err("notarization needs CATE_MAC_SIGN_IDENTITY".into());
    }
    let release = crate::json_file("config/macos-release.json")?;
    let (signer, production) = release_key(
        std::env::var(crate::RELEASE_KEY_ENV).ok(),
        release["engine_release_public_key_sha256"].as_str(),
    )?;

    // Engine: build, stage, sign, archive and verify.
    let engine_notices = candidate.join("engine-notices.txt");
    let (notices, built) =
        building::release_artifacts(building::BuildScope::Engine, &target, &build, None)?;
    let mut notices = notices;
    let binaries = candidate.join("bin");
    prepare_private_directory(&binaries)?;
    let pin = format!("{pinned}.0");
    let engine = retain(&built, "cate-engine", &binaries, &pin)?;
    let cli = retain(&built, "cate", &binaries, &pin)?;
    // Apple checks the programs inside the archive too. Signing changes their
    // bytes, so the notices that name them follow.
    if identity.name.is_some() {
        for program in [&engine, &cli] {
            let unsigned = sha256_hex(&fs::read(program)?);
            identity.sign(program, Some("engine"))?;
            notices = notices.replace(&unsigned, &sha256_hex(&fs::read(program)?));
        }
    }
    write_new(&engine_notices, notices.as_bytes(), 0o644)?;
    crate::release::prepare(&os(&[
        &"--binary",
        &engine,
        &"--output-root",
        &candidate.join("engine"),
        &"--build",
        &build,
        &"--target",
        &target,
    ]))?;
    let key = candidate.join(KEY);
    let signer_key = signer.public_key().to_vec();
    write_new(&key, &signer_key, 0o644)?;
    let staged = candidate.join("engine").join(&build);
    sign_input(
        &signer,
        &staged.join("manifest.signing-input"),
        &staged.join("manifest.sig"),
    )?;
    crate::release::archive(&os(&[
        &"--assets",
        &staged,
        &"--public-key",
        &key,
        &"--cli",
        &cli,
        &"--dependency-notices",
        &engine_notices,
        &"--asset-root",
        &root(),
        &"--output-root",
        &candidate.join("archives"),
        &"--build",
        &build,
        &"--target",
        &target,
    ]))?;
    let archive = candidate.join("archives").join(format!("{build}-{target}"));
    sign_input(
        &signer,
        &archive.join("archive.signing-input"),
        &archive.join("archive.sig"),
    )?;
    crate::release::verify_archive(&os(&[
        &"--assets",
        &archive,
        &"--public-key",
        &key,
        &"--scratch-root",
        &candidate.join("scratch"),
        &"--build",
        &build,
        &"--target",
        &target,
    ]))?;
    fs::remove_dir_all(candidate.join("scratch"))?;

    // Desktop: build, assemble with the same engine bytes, sign.
    let desktop_notices = candidate.join("desktop-notices.txt");
    let (notices, built) = building::release_artifacts(
        building::BuildScope::Desktop,
        &target,
        &build,
        Some(signer_key.as_slice()),
    )?;
    write_new(&desktop_notices, notices.as_bytes(), 0o644)?;
    let desktop = retain(&built, "cate-desktop", &binaries, &pin)?;
    let app = candidate.join(APP);
    let mut assembly = os(&[
        &"--binary",
        &desktop,
        &"--notices",
        &desktop_notices,
        &"--build-id",
        &build,
        &"--output",
        &app,
        &"--engine-archive",
        &archive,
        &"--engine-public-key",
        &key,
    ]);
    match crate::dev::native::pdf_stage()? {
        Some(stage) => assembly.extend(os(&[&"--pdf-stage", &stage])),
        None if production => {
            return Err("a release needs the PDF viewer: run scripts/ci-pdf-viewer.sh".into());
        }
        None => eprintln!("without the PDF viewer: run scripts/ci-pdf-viewer.sh to include it"),
    }
    if options.local {
        crate::desktop_bundle::assemble(&assembly)?;
        let app = crate::dev::native::for_this_mac(&app, &target)?;
        eprintln!("{} is ready to open on this Mac", app.display());
        return Ok(());
    }
    crate::desktop_bundle::assemble(&assembly)?;
    let contents = app.join("Contents");

    // The Browser, where Chromium is pinned for this Mac.
    let browser = building::browser_engine::pinned(&target)?;
    if browser {
        building::browser_engine::fetch(&target)?;
        let (notices, built) =
            building::release_artifacts(building::BuildScope::Browser, &target, &build, None)?;
        write_new(
            &candidate.join("browser-notices.txt"),
            notices.as_bytes(),
            0o644,
        )?;
        let built = crate::desktop_bundle::browser_host::Built {
            host: retain(&built, "cate-browser-host", &binaries, &pin)?,
            helper: retain(&built, "cate-browser-helper", &binaries, &pin)?,
        };
        crate::desktop_bundle::browser_broker::stage(&contents, &target)?;
        let bundle = crate::desktop_bundle::browser_host::stage(&contents, &built)?;
        write_new(
            &bundle.join("Contents/Resources/THIRD-PARTY-NOTICES.txt"),
            notices.as_bytes(),
            0o644,
        )?;
    }
    for executable in [
        contents.join(crate::desktop_bundle::bonjour::HELPER_RELATIVE_PATH),
        contents.join("MacOS/cate-desktop"),
    ] {
        if minimum(&executable)? != pin {
            return Err(format!("{} does not target macOS {pin}", executable.display()).into());
        }
    }
    for (code, role) in bundle_code(&app) {
        identity.sign(&code, role)?;
    }
    codesign(&["--verify", "--strict", "--deep"], &app)?;
    entitlements_gate(&app).map_err(|error| format!("signed entitlements: {error}"))?;
    let scratch = candidate.join("scratch");
    prepare_private_directory(&scratch)?;
    if let Some(profile) = &notary {
        let upload = scratch.join("app.zip");
        crate::run(
            Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(&app)
                .arg(&upload),
        )?;
        notarize(&identity, profile, &upload)?;
        staple(&app)?;
    }

    // What a person downloads.
    let dist = candidate.join("dist");
    let stem = beta::stem(env!("CARGO_PKG_VERSION"), &target);
    let update_archive = dist.join(format!("{stem}.app.tar.gz"));
    let code_hash = crate::desktop_bundle::archive_app(&app, &update_archive)?;
    if code_hash != code_directory_hash(&app)? {
        return Err("the update archive does not hold the signed app".into());
    }
    let image = dist.join(format!("{stem}.dmg"));
    disk_image(&app, &scratch, &image)?;
    if identity.name.is_some() {
        crate::run(
            Command::new("/usr/bin/codesign")
                .args(identity.arguments())
                .arg(&image),
        )?;
    }
    if let Some(profile) = &notary {
        notarize(&identity, profile, &image)?;
        staple(&image)?;
    }
    let mut published = vec![format!("{stem}.app.tar.gz"), format!("{stem}.dmg")];
    let mut checksums = String::new();
    for name in &published {
        let digest = sha256_hex(&fs::read(dist.join(name))?);
        checksums.push_str(&format!("{digest}  {name}\n"));
    }
    write_new(
        &dist.join(format!("{stem}.sha256")),
        checksums.as_bytes(),
        0o644,
    )?;
    published.push(format!("{stem}.sha256"));
    if let Some(previous) = &options.previous_app {
        published.extend(update_feed(
            previous,
            &app,
            &update_archive,
            &scratch,
            &signer,
            &target,
            &dist,
        )?);
    }
    drop(signer);
    fs::remove_dir_all(&scratch)?;
    if derived && crate::build_identity::derive(&root())? != build {
        return Err("the source changed while the candidate was built".into());
    }

    let mut files = vec![
        PathBuf::from(KEY),
        PathBuf::from("engine-notices.txt"),
        PathBuf::from("desktop-notices.txt"),
    ];
    if browser {
        files.push(PathBuf::from("browser-notices.txt"));
    }
    files.extend(published.iter().map(|name| Path::new("dist").join(name)));
    for name in [
        "archive.json",
        "archive.sig",
        cate_foundation::ENGINE_ARCHIVE_FILE,
    ] {
        files.push(archive.join(name).strip_prefix(&candidate)?.to_owned());
    }
    let mut sums = String::new();
    let mut digests = serde_json::Map::new();
    for file in &files {
        let digest = sha256_hex(&fs::read(candidate.join(file))?);
        let name = file.to_str().ok_or("non-UTF-8 candidate path")?;
        sums.push_str(&format!("{digest}  {name}\n"));
        digests.insert(name.to_owned(), Value::String(digest));
    }
    write_new(&candidate.join(CHECKSUMS), sums.as_bytes(), 0o644)?;
    let receipt = json!({
        "schema": 1,
        "scope": "macosReleaseCandidate",
        "product": env!("CARGO_PKG_VERSION"),
        "identifier": APP_IDENTIFIER,
        "compatibility": cate_protocol::COMPATIBILITY_VERSION,
        "build": build,
        "buildIdDerived": derived,
        "target": target,
        "minimumSystemVersion": pinned,
        "app": APP,
        "appCodeDirectoryHash": code_hash,
        "files": digests,
        "signing": {
            "engineArchive": if production {
                "production key"
            } else {
                "candidate key; the private key was discarded after signing"
            },
            "app": if identity.name.is_some() {
                "Developer ID with hardened runtime"
            } else {
                "ad-hoc with hardened runtime"
            },
            "notarized": notary.is_some(),
        },
        "browserHost": if browser {
            "included"
        } else {
            "not included: no Chromium is pinned for this target"
        },
        "assets": {"complete": pending_assets.as_array().is_some_and(Vec::is_empty), "pending": pending_assets},
    });
    write_new(
        &candidate.join(RECEIPT),
        serde_json::to_string_pretty(&receipt)?.as_bytes(),
        0o644,
    )?;
    println!("{receipt}");
    eprintln!(
        "Release candidate ready at {}. Run cargo xtask release-gate {} before publication.",
        candidate.display(),
        candidate.display()
    );
    Ok(())
}

/// One gate result: `Ok` when satisfied, otherwise what the release still needs.
type Gate = (&'static str, std::result::Result<String, String>);

fn command_output(command: &mut Command) -> std::result::Result<String, String> {
    let output = command.output().map_err(|error| error.to_string())?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(text)
    } else {
        Err(text.trim().to_owned())
    }
}

fn verify_candidate(candidate: &Path) -> Result<Value> {
    let receipt: Value = serde_json::from_slice(&fs::read(candidate.join(RECEIPT))?)?;
    if receipt["schema"] != 1 || receipt["scope"] != "macosReleaseCandidate" {
        return Err("not a macOS release candidate receipt".into());
    }
    let files = receipt["files"].as_object().ok_or("receipt lacks files")?;
    let sums = fs::read_to_string(candidate.join(CHECKSUMS))?;
    if sums.lines().count() != files.len() {
        return Err("SHA256SUMS does not match the receipt".into());
    }
    for line in sums.lines() {
        let (digest, name) = line.split_once("  ").ok_or("invalid SHA256SUMS line")?;
        if files.get(name).and_then(Value::as_str) != Some(digest)
            || sha256_hex(&fs::read(crate::assets::safe_path_at(candidate, name)?)?) != digest
        {
            return Err(format!("candidate file changed: {name}").into());
        }
    }
    Ok(receipt)
}

fn gates(candidate: &Path, receipt: &Value) -> Vec<Gate> {
    let app = candidate.join(APP);
    let release = crate::json_file("config/macos-release.json").unwrap_or(Value::Null);
    let pending = receipt["assets"]["pending"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let assets = if receipt["assets"]["complete"] == true && pending.is_empty() {
        crate::assets::check(true)
            .map(|()| "complete".to_owned())
            .map_err(|e| e.to_string())
    } else {
        Err(format!("pending asset groups: {}", Value::Array(pending)))
    };
    let developer_id = command_output(
        Command::new("/usr/bin/codesign").args(["--display", "--verbose=2"]).arg(&app),
    )
    .and_then(|description| {
        description
            .lines()
            .find(|line| line.starts_with("Authority=Developer ID Application:"))
            .map(str::to_owned)
            .ok_or_else(|| {
                "the app is not signed with a Developer ID Application identity; sign nested code and the app with \
                 codesign --force --options runtime --timestamp --sign \"Developer ID Application: <team>\""
                    .to_owned()
            })
    });
    let notarized = command_output(
        Command::new("/usr/bin/xcrun").args(["stapler", "validate"]).arg(&app),
    )
    .map_err(|error| {
        format!(
            "no stapled notarization ticket ({error}); submit with xcrun notarytool submit --wait using an App Store Connect API key, then xcrun stapler staple"
        )
    });
    let gatekeeper = command_output(
        Command::new("/usr/sbin/spctl")
            .args(["--assess", "--type", "execute", "--verbose"])
            .arg(&app),
    );
    let engine_key = match release["engine_release_public_key_sha256"].as_str() {
        None => Err("no production engine release key is pinned in config/macos-release.json; sign the archive offline with the release key".to_owned()),
        Some(expected) => {
            let actual = fs::read(candidate.join(KEY)).map(|key| sha256_hex(&key)).map_err(|e| e.to_string());
            match actual {
                Ok(actual) if actual == expected => Ok("production key".to_owned()),
                Ok(_) => Err("the engine archive is signed with a candidate key, not the production key".to_owned()),
                Err(error) => Err(error),
            }
        }
    };
    let derived = if receipt["buildIdDerived"] == true {
        Ok("derived from the committed source".to_owned())
    } else {
        Err("the build ID was chosen explicitly; rebuild with --derive-build-id from a clean checkout".to_owned())
    };
    vec![
        ("reproducibleBuildId", derived),
        ("entitlements", entitlements_gate(&app)),
        ("passkeyProvisioning", passkey_gate(&app)),
        ("assetsComplete", assets),
        ("developerIdSignature", developer_id),
        ("notarization", notarized),
        ("gatekeeper", gatekeeper),
        ("productionEngineKey", engine_key),
        (
            "publication",
            Err("not published: publication is its own step, cargo xtask beta-publish".to_owned()),
        ),
    ]
}

/// The app and its nested code use the hardened runtime and carry exactly
/// their role's entitlements plus any profile-approved passkey grant.
fn entitlements_gate(app: &Path) -> std::result::Result<String, String> {
    for (code, role) in bundle_code(app) {
        let expected = match role {
            Some(role) => entitlements::path(role)
                .and_then(|path| entitlements::read(&path))
                .map_err(|error| error.to_string())?,
            None => serde_json::Map::new(),
        };
        if !entitlements::hardened(&code)? {
            return Err(format!("{} lacks the hardened runtime", code.display()));
        }
        let mut signed = entitlements::signed(&code)?;
        if signed.get(entitlements::PASSKEY).is_some() {
            for key in [
                entitlements::PASSKEY,
                "com.apple.application-identifier",
                "com.apple.developer.team-identifier",
            ] {
                signed.remove(key);
            }
        }
        if signed != expected {
            return Err(format!(
                "{} carries other entitlements than its role: {}",
                code.display(),
                Value::Object(signed)
            ));
        }
    }
    Ok("hardened runtime with each role's entitlements".to_owned())
}

/// Browser passkeys need Apple's restricted entitlement from an approved,
/// embedded provisioning profile for this exact app and team.
fn passkey_gate(app: &Path) -> std::result::Result<String, String> {
    let profile = app.join("Contents/embedded.provisionprofile");
    if !profile.is_file() {
        return Err(
            "no Contents/embedded.provisionprofile; sign with an Apple-issued profile that approves \
             com.apple.developer.web-browser.public-key-credential for <team>.com.cate.app.beta"
                .to_owned(),
        );
    }
    let release = crate::json_file("config/macos-release.json").map_err(|e| e.to_string())?;
    let bundle_id = release["bundle_identifier"]
        .as_str()
        .ok_or("config/macos-release.json lacks bundle_identifier")?;
    let decoded = entitlements::decode_profile(&profile)?;
    let granted = entitlements::passkey_entitlements(
        &entitlements::read_profile(&decoded),
        bundle_id,
        entitlements::now(),
    )
    .map_err(|error| error.to_string())?;
    let signed = entitlements::signed(app)?;
    if granted
        .iter()
        .any(|(key, value)| signed.get(key) != Some(value))
    {
        return Err("the signed app does not carry the profile's passkey entitlements".to_owned());
    }
    Ok(format!(
        "passkeys approved for {}",
        granted["com.apple.application-identifier"]
    ))
}

pub(crate) fn release_gate(args: &[String]) -> Result {
    let [candidate] = args else {
        return Err("expected release-gate <candidate-directory>".into());
    };
    let candidate = Path::new(candidate).canonicalize()?;
    if fs::metadata(&candidate)?.mode() & 0o077 != 0 {
        return Err("the candidate directory must be owner-private".into());
    }
    let receipt = verify_candidate(&candidate)?;
    let results = gates(&candidate, &receipt);
    let report: serde_json::Map<_, _> = results
        .iter()
        .map(|(name, result)| {
            let value = match result {
                Ok(detail) => json!({"passed": true, "detail": detail.trim()}),
                Err(reason) => json!({"passed": false, "reason": reason}),
            };
            ((*name).to_owned(), value)
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&report)?);
    let failed: Vec<_> = results
        .iter()
        .filter(|(_, r)| r.is_err())
        .map(|(n, _)| *n)
        .collect();
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("release gate failed: {}", failed.join(", ")).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    fn parse(args: &[&str]) -> Result<Options> {
        options(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn package_requires_an_output_root_and_one_build_identity() {
        let parsed = parse(&["--output-root", "target/rc", "--build-id", "rc1"]).unwrap();
        assert_eq!(parsed.output_root, Path::new("target/rc"));
        assert_eq!(parsed.build.as_deref(), Some("rc1"));
        assert!(
            parse(&["--output-root", "target/rc", "--derive-build-id"])
                .unwrap()
                .build
                .is_none()
        );
        for invalid in [
            &["--output-root", "target/rc"][..],
            &["--build-id", "rc1"],
            &[
                "--output-root",
                "a",
                "--build-id",
                "rc1",
                "--derive-build-id",
            ],
            &[
                "--output-root",
                "a",
                "--derive-build-id",
                "--build-id",
                "rc1",
            ],
            &[
                "--output-root",
                "a",
                "--output-root",
                "b",
                "--build-id",
                "rc1",
            ],
            &["--output-root", "a", "--build-id"],
            &["--output-root", "a", "--build-id", "rc1", "--sign"],
        ] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn only_the_pinned_key_signs_as_the_production_key_and_errors_hide_it() {
        let (signer, secret) = SigningKey::generate().unwrap();
        let encoded = BASE64.encode(secret.as_bytes());
        let pin = sha256_hex(signer.public_key());
        let (used, production) = release_key(Some(format!("{encoded}\n")), Some(&pin)).unwrap();
        assert!(production);
        assert_eq!(used.public_key(), signer.public_key());
        assert!(!release_key(None, Some(&pin)).unwrap().1);
        for (value, pinned) in [
            (encoded.clone(), None),
            (encoded.clone(), Some("0".repeat(64))),
            (encoded[..20].to_owned(), Some(pin.clone())),
            (format!("!{encoded}"), Some(pin.clone())),
        ] {
            let error = release_key(Some(value), pinned.as_deref())
                .expect_err("refused")
                .to_string();
            assert!(!error.contains(&encoded[..16]), "{error}");
        }
    }

    #[test]
    fn gate_rejects_changed_candidate_files_and_an_unsigned_candidate() {
        let fixture = TestRun::new().unwrap();
        let candidate = fixture.root().canonicalize().unwrap().join("candidate");
        prepare_private_directory(&candidate.join("app")).unwrap();
        fs::write(candidate.join(KEY), [7; 44]).unwrap();
        let digest = sha256_hex(&[7; 44]);
        let receipt = json!({
            "schema": 1, "scope": "macosReleaseCandidate", "buildIdDerived": false,
            "files": {KEY: digest},
            "assets": {"complete": false, "pending": ["Mermaid"]},
        });
        fs::write(candidate.join(RECEIPT), receipt.to_string()).unwrap();
        fs::write(candidate.join(CHECKSUMS), format!("{digest}  {KEY}\n")).unwrap();
        let verified = verify_candidate(&candidate).unwrap();
        let results = gates(&candidate, &verified);
        assert_eq!(results.len(), 9);
        // Without a Developer ID app, notarization, production key or
        // publication, every gate fails and names what it needs.
        for (name, result) in &results {
            assert!(result.is_err(), "{name}");
        }
        let gate = |name| &results.iter().find(|(gate, _)| *gate == name).unwrap().1;
        assert!(
            gate("assetsComplete")
                .as_ref()
                .unwrap_err()
                .contains("Mermaid")
        );
        assert!(
            gate("passkeyProvisioning")
                .as_ref()
                .unwrap_err()
                .contains("embedded.provisionprofile")
        );
        assert!(release_gate(&[candidate.to_str().unwrap().to_owned()]).is_err());

        fs::write(candidate.join(KEY), [8; 44]).unwrap();
        assert!(verify_candidate(&candidate).is_err());
        fs::write(candidate.join(KEY), [7; 44]).unwrap();
        fs::write(candidate.join(CHECKSUMS), format!("{digest}  ../{KEY}\n")).unwrap();
        assert!(verify_candidate(&candidate).is_err());
    }
}
