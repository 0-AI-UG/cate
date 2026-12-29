//! The Rust beta outside the build: the engine release key, checking a
//! downloaded artifact and publishing it.
//!
//! The beta lives in the Electron app's repository, in one rolling
//! pre-release with a tag that is no version. electron-updater reads that
//! repository's releases, so nothing here may look like a release of that app:
//! only the names below are ever uploaded.

use crate::{Result, root};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use cate_foundation::{
    APP_BUNDLE, APP_IDENTIFIER, APP_RELEASE_REPOSITORY as REPOSITORY, APP_RELEASE_TAG as TAG,
    ENGINE_ARCHIVE_FILE, SigningKey, app_download_url as download_url,
    app_feed_names as feed_names, prepare_private_directory, sha256_hex,
};
use rustix::fs::{FileType, fstat};
use semver::Version;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Where the tag is put: the repository's first commit, not the built one.
/// GitHub places a release in `releases.atom` by the date of its tag's commit,
/// and an Electron app on a stable version with beta updates takes the newest
/// entry there. On the oldest commit ours never stands above an Electron one.
const TAG_COMMIT: &str = "8b980b627a9256b1901773c828b0ac03edbfa2f6";
const TARGETS: [&str; 1] = ["aarch64-apple-darwin"];
const APP_FILES: [&str; 3] = [".app.tar.gz", ".dmg", ".sha256"];
const KEY_FIELD: &str = "engine_release_public_key_sha256";
const PREFIX: &str = "Cate-Rust-";
/// The files of the one beta published under the earlier names, which the
/// next publication removes.
const WITHDRAWN: &str = "Cate-Beta-3.0.0-beta.1-aarch64-apple-darwin";

/// The name every file of one build for one target starts with.
pub(super) fn stem(version: &str, target: &str) -> String {
    format!("{PREFIX}{version}-{target}")
}

/// `release-key [--replace]`: the new secret goes to the pipe on standard
/// output and nowhere else; its public half is pinned in the release config.
pub(crate) fn release_key(args: &[String]) -> Result {
    let replace = match args {
        [] => false,
        [flag] if flag == "--replace" => true,
        _ => return Err("expected release-key [--replace]".into()),
    };
    let piped = FileType::from_raw_mode(fstat(std::io::stdout())?.st_mode) == FileType::Fifo;
    if !piped {
        return Err("the secret is only written into a pipe, never a terminal or a file: cargo xtask release-key | gh secret set CATE_ENGINE_RELEASE_KEY --repo 0-AI-UG/cate".into());
    }
    let path = root().join("config/macos-release.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    if config.get(KEY_FIELD).is_some() && !replace {
        return Err("a release key is already pinned; apps built with it accept only that key. Pass --replace to start over".into());
    }
    let (signer, secret) = SigningKey::generate()?;
    let mut output = std::io::stdout().lock();
    output.write_all(BASE64.encode(secret.as_bytes()).as_bytes())?;
    output.flush()?;
    config[KEY_FIELD] = json!(sha256_hex(signer.public_key()));
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&config)?),
    )?;
    eprintln!("Pinned the public key in {}. Commit it.", path.display());
    Ok(())
}

/// One file to publish, by name.
struct File {
    path: PathBuf,
    digest: String,
}

/// The files of the artifact: in the directory and one level below it, where
/// `gh run download` puts each artifact.
fn files(directory: &Path) -> Result<BTreeMap<String, File>> {
    let mut found = BTreeMap::new();
    let mut directories = vec![(directory.to_owned(), true)];
    while let Some((directory, descend)) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() && descend {
                directories.push((entry.path(), false));
                continue;
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "non-UTF-8 artifact name")?;
            if !kind.is_file() {
                return Err(format!("{name} is not a file of a beta").into());
            }
            let file = File {
                digest: sha256_hex(&fs::read(entry.path())?),
                path: entry.path(),
            };
            if found.insert(name.clone(), file).is_some() {
                return Err(format!("{name} appears twice").into());
            }
        }
    }
    if found.is_empty() {
        return Err("the directory holds no files".into());
    }
    Ok(found)
}

/// The version and target of an app file name.
fn app_file(name: &str) -> Option<(Version, &'static str)> {
    let rest = name.strip_prefix(PREFIX)?;
    let rest = APP_FILES.iter().find_map(|end| rest.strip_suffix(end))?;
    TARGETS.iter().find_map(|target| {
        let version = rest.strip_suffix(target)?.strip_suffix('-')?;
        let version = Version::parse(version).ok()?;
        version
            .pre
            .starts_with("beta.")
            .then_some((version, *target))
    })
}

fn feed_target(name: &str) -> Option<&'static str> {
    TARGETS
        .into_iter()
        .find(|target| feed_names(target).iter().any(|feed| feed == name))
}

/// The targets of a complete set of files, all of one version.
fn verify_set(files: &BTreeMap<String, File>) -> Result<(Version, BTreeSet<&'static str>)> {
    let mut versions = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for name in files.keys() {
        match app_file(name) {
            Some((version, target)) => {
                versions.insert(version);
                targets.insert(target);
            }
            None if feed_target(name).is_some() => {}
            None => {
                return Err(format!(
                    "{name} is not a file of the Rust beta and must not reach the release"
                )
                .into());
            }
        }
    }
    let mut versions = versions.into_iter();
    let (Some(version), None) = (versions.next(), versions.next()) else {
        return Err("expected the files of exactly one beta version".into());
    };
    if version.major != 0 {
        return Err(format!(
            "{version} is not a version of the Rust line, which has its own 0.x numbers so that it never looks like a release of Cate"
        )
        .into());
    }
    for name in files.keys() {
        if feed_target(name).is_some_and(|target| !targets.contains(target)) {
            return Err(format!("{name} has no app files beside it").into());
        }
    }
    for target in &targets {
        let stem = stem(&version.to_string(), target);
        let file = |name: &str| {
            files
                .get(name)
                .ok_or_else(|| format!("the beta lacks {name}"))
        };
        let checksums = fs::read_to_string(&file(&format!("{stem}.sha256"))?.path)?;
        let mut expected = String::new();
        for name in [format!("{stem}.app.tar.gz"), format!("{stem}.dmg")] {
            expected.push_str(&format!("{}  {name}\n", file(&name)?.digest));
        }
        if checksums != expected {
            return Err(format!("{stem}.sha256 does not match its files").into());
        }
        let [manifest, signature] = feed_names(target);
        file(&signature)?;
        let feed: Value = serde_json::from_slice(&fs::read(&file(&manifest)?.path)?)?;
        let archive = format!("{stem}.app.tar.gz");
        if feed["version"] != version.to_string().as_str()
            || feed["archive"]["url"] != download_url(&archive).as_str()
            || feed["archive"]["sha256"] != file(&archive)?.digest.as_str()
        {
            return Err(format!("the update feed of {target} names another release").into());
        }
    }
    Ok((version, targets))
}

/// What a publication does to the release, in this order.
#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    create: bool,
    /// New files, then the feeds and their signatures, which go up last.
    uploads: Vec<String>,
    feeds: Vec<String>,
    deletes: Vec<String>,
}

/// `release` is what `gh release view` reports, or none if it does not exist.
fn plan(files: &BTreeMap<String, File>, release: Option<&Value>) -> Result<Plan> {
    let (version, targets) = verify_set(files)?;
    let mut present = BTreeMap::new();
    if let Some(release) = release {
        if release["isPrerelease"] != true || release["isDraft"] != false {
            return Err(format!(
                "the release {TAG} is not a published pre-release; electron-updater would offer it to people with the stable app"
            )
            .into());
        }
        for asset in release["assets"].as_array().ok_or("release lacks assets")? {
            let name = asset["name"].as_str().ok_or("asset lacks a name")?;
            present.insert(
                name.to_owned(),
                asset["digest"].as_str().unwrap_or_default().to_owned(),
            );
        }
    }
    let mut plan = Plan {
        create: release.is_none(),
        ..Plan::default()
    };
    for (name, digest) in &present {
        match app_file(name) {
            Some((old, target)) if targets.contains(target) => {
                if old > version {
                    return Err(format!("the release already holds the newer {name}").into());
                }
                if old != version {
                    plan.deletes.push(name.clone());
                } else if files
                    .get(name)
                    .is_none_or(|file| *digest != format!("sha256:{}", file.digest))
                {
                    return Err(format!(
                        "the release holds another {name}; an installed beta or its feed may name it, so raise the version"
                    )
                    .into());
                }
            }
            Some(_) => {}
            None if feed_target(name).is_some() => {}
            None if name
                .strip_prefix(WITHDRAWN)
                .is_some_and(|end| APP_FILES.contains(&end)) =>
            {
                plan.deletes.push(name.clone());
            }
            None => {
                return Err(format!(
                    "the release holds {name}, which no Rust beta puts there; remove it first"
                )
                .into());
            }
        }
    }
    for name in files.keys() {
        if feed_target(name).is_some() {
            plan.feeds.push(name.clone());
        } else if !present.contains_key(name) {
            plan.uploads.push(name.clone());
        }
    }
    // Each feed before its signature: the app waits until they agree.
    plan.feeds.sort();
    Ok(plan)
}

fn gh(args: &[&str]) -> Command {
    let mut command = Command::new("gh");
    command.args(args).args(["--repo", REPOSITORY]);
    command
}

fn view() -> Result<Option<Value>> {
    let output = gh(&["release", "view", TAG])
        .args(["--json", "isPrerelease,isDraft,assets"])
        .output()?;
    if output.status.success() {
        return Ok(Some(serde_json::from_slice(&output.stdout)?));
    }
    let error = String::from_utf8_lossy(&output.stderr);
    if error.trim() == "release not found" {
        return Ok(None);
    }
    Err(format!("gh release view: {}", error.trim()).into())
}

/// `beta-publish <directory> [--publish]`: lists what would happen; only
/// `--publish` changes the release.
pub(crate) fn publish(args: &[String]) -> Result {
    let (directory, publish) = match args {
        [directory] => (directory, false),
        [directory, flag] if flag == "--publish" => (directory, true),
        _ => return Err("expected beta-publish <directory> [--publish]".into()),
    };
    let files = files(Path::new(directory))?;
    let release = view()?;
    let plan = plan(&files, release.as_ref())?;
    let (version, _) = verify_set(&files)?;
    let title = format!("Cate Rust {version}");
    let notes = format!(
        "Cate Rust {version} is a beta of the Rust rewrite of Cate, for macOS. It is separate from the normal Cate versions. Download the .dmg. It installs as \"Cate Beta\" beside Cate. This release is replaced by each new beta."
    );
    println!("Release {TAG} of {REPOSITORY} ({title})");
    if plan.create {
        println!("  create as a pre-release, never latest, tag on the first commit {TAG_COMMIT}");
    }
    for name in plan.uploads.iter().chain(&plan.feeds) {
        println!("  upload {name}  sha256:{}", files[name].digest);
    }
    for name in &plan.deletes {
        println!("  delete {name}");
    }
    if !publish {
        println!("Dry run: nothing was changed. Add --publish to do this.");
        return Ok(());
    }
    if plan.create {
        crate::run(
            gh(&["release", "create", TAG])
                .args(["--prerelease", "--latest=false", "--target", TAG_COMMIT])
                .args(["--title", &title, "--notes", &notes]),
        )?;
    }
    if !plan.uploads.is_empty() {
        crate::run(
            gh(&["release", "upload", TAG])
                .args(plan.uploads.iter().map(|name| absolute(&files[name].path))),
        )?;
    }
    for name in &plan.feeds {
        crate::run(
            gh(&["release", "upload", TAG])
                .arg("--clobber")
                .arg(absolute(&files[name].path)),
        )?;
    }
    crate::run(
        gh(&["release", "edit", TAG])
            .args(["--prerelease", "--latest=false"])
            .args(["--title", &title, "--notes", &notes]),
    )?;
    for name in &plan.deletes {
        crate::run(gh(&["release", "delete-asset", TAG, name]).arg("--yes"))?;
    }
    println!("Published: {}", download_url(""));
    Ok(())
}

/// `run` starts commands at the workspace root.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

fn said(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(text)
    } else {
        Err(format!("{command:?} failed: {}", text.trim()).into())
    }
}

fn tool(program: &str, args: &[&str], path: &Path) -> Result<String> {
    said(Command::new(program).args(args).arg(path))
}

fn developer_id(code: &Path) -> Result {
    let shown = tool("/usr/bin/codesign", &["--display", "--verbose=4"], code)?;
    for wanted in ["Authority=Developer ID Application:", "Timestamp="] {
        if !shown.lines().any(|line| line.starts_with(wanted)) {
            return Err(format!("{} lacks {wanted}", code.display()).into());
        }
    }
    if !shown.contains("runtime)") && !shown.contains("runtime,") {
        return Err(format!("{} lacks the hardened runtime", code.display()).into());
    }
    Ok(())
}

/// `beta-check <directory> [--unsigned] [--launch]`: checks what a person
/// would download. `--unsigned` leaves out what needs Apple; `--launch` also
/// starts this Mac's app on an empty data folder, which brings its window to
/// the front.
pub(crate) fn check(args: &[String]) -> Result {
    let Some((directory, flags)) = args.split_first() else {
        return Err("expected beta-check <directory> [--unsigned] [--launch]".into());
    };
    let (mut signed, mut start) = (true, false);
    for flag in flags {
        match flag.as_str() {
            "--unsigned" => signed = false,
            "--launch" => start = true,
            _ => return Err(format!("unknown beta-check argument: {flag}").into()),
        }
    }
    let files = files(Path::new(directory))?;
    let (version, targets) = verify_set(&files)?;
    println!("checksums and names of {version}: ok");
    // A short path, which the daemon's socket needs.
    let scratch = PathBuf::from(format!("/private/tmp/cate-beta-{}", std::process::id()));
    prepare_private_directory(&scratch)?;
    let result = targets.iter().try_for_each(|target| {
        let image = &files[&format!("{}.dmg", stem(&version.to_string(), target))].path;
        let work = scratch.join(target.split('-').next().unwrap_or(target));
        prepare_private_directory(&work)?;
        check_image(image, &work, target, signed, start)
    });
    fs::remove_dir_all(&scratch)?;
    result
}

fn check_image(image: &Path, work: &Path, target: &str, signed: bool, start: bool) -> Result {
    if signed {
        tool("/usr/bin/codesign", &["--verify", "--strict"], image)?;
        tool("/usr/bin/xcrun", &["stapler", "validate"], image)?;
        tool(
            "/usr/sbin/spctl",
            &[
                "--assess",
                "--type",
                "open",
                "--context",
                "context:primary-signature",
            ],
            image,
        )?;
        println!("{target}: disk image signed, notarized and accepted by Gatekeeper");
    }
    let mounted = work.join("volume");
    prepare_private_directory(&mounted)?;
    said(
        Command::new("/usr/bin/hdiutil")
            .args(["attach", "-quiet", "-nobrowse", "-readonly", "-noautoopen"])
            .arg("-mountpoint")
            .arg(&mounted)
            .arg(image),
    )?;
    let app = work.join(APP_BUNDLE);
    let copied = said(
        Command::new("/usr/bin/ditto")
            .arg(mounted.join(APP_BUNDLE))
            .arg(&app),
    );
    said(
        Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&mounted),
    )?;
    copied?;
    tool(
        "/usr/bin/codesign",
        &["--verify", "--strict", "--deep"],
        &app,
    )?;
    let identifier = tool(
        "/usr/bin/plutil",
        &["-extract", "CFBundleIdentifier", "raw"],
        &app.join("Contents/Info.plist"),
    )?;
    if identifier.trim() != APP_IDENTIFIER {
        return Err(format!("the app is {}, not {APP_IDENTIFIER}", identifier.trim()).into());
    }
    if signed {
        developer_id(&app)?;
        tool("/usr/bin/xcrun", &["stapler", "validate"], &app)?;
        tool("/usr/sbin/spctl", &["--assess", "--type", "execute"], &app)?;
        let engine = work.join("engine");
        prepare_private_directory(&engine)?;
        said(
            Command::new("/usr/bin/tar")
                .args(["--no-same-owner", "-xzf"])
                .arg(
                    app.join("Contents/Resources/engine")
                        .join(ENGINE_ARCHIVE_FILE),
                )
                .arg("-C")
                .arg(&engine)
                .args(["cate-engine", "cate"]),
        )?;
        for program in ["cate-engine", "cate"] {
            developer_id(&engine.join(program))?;
        }
        println!("{target}: app, engine and CLI signed with Developer ID; app notarized");
    } else {
        println!("{target}: app signature is consistent (Apple's checks left out)");
    }
    if start {
        launch(&app, work)?;
    }
    Ok(())
}

/// Starts the app on an empty data folder and waits until it has written
/// there and stays running.
fn launch(app: &Path, work: &Path) -> Result {
    let data = work.join("data");
    prepare_private_directory(&data)?;
    let mut child = Command::new(app.join("Contents/MacOS/cate-desktop"))
        .env("CATE_DESKTOP_DATA_ROOT", &data)
        .stdin(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(90);
    let outcome = loop {
        if let Some(status) = child.try_wait()? {
            break Err(format!("the app ended while starting: {status}"));
        }
        if fs::read_dir(&data)?.next().is_some() {
            std::thread::sleep(Duration::from_secs(15));
            break match child.try_wait()? {
                Some(status) => Err(format!("the app ended after starting: {status}")),
                None => Ok(()),
            };
        }
        if Instant::now() > deadline {
            break Err("the app wrote nothing to its data folder".to_owned());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let _ = child.kill();
    let _ = child.wait();
    let written: Vec<_> = fs::read_dir(&data)?
        .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
        .collect();
    // The daemon it started stays on its own; it names this folder.
    let _ = Command::new("/usr/bin/pkill").arg("-f").arg(work).status();
    outcome?;
    println!("started on an empty data folder and wrote {written:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    const TARGET: &str = TARGETS[0];

    fn beta(fixture: &TestRun, version: &str) -> PathBuf {
        let directory = fixture.root().join(version);
        fs::create_dir(&directory).unwrap();
        let stem = stem(version, TARGET);
        let mut checksums = String::new();
        for name in [format!("{stem}.app.tar.gz"), format!("{stem}.dmg")] {
            fs::write(directory.join(&name), &name).unwrap();
            checksums.push_str(&format!("{}  {name}\n", sha256_hex(name.as_bytes())));
        }
        fs::write(directory.join(format!("{stem}.sha256")), checksums).unwrap();
        let archive = format!("{stem}.app.tar.gz");
        let [feed, signature] = feed_names(TARGET);
        let manifest = json!({"version": version, "archive": {
            "url": download_url(&archive), "sha256": sha256_hex(archive.as_bytes())
        }});
        fs::write(directory.join(feed), manifest.to_string()).unwrap();
        fs::write(directory.join(signature), [0; 64]).unwrap();
        directory
    }

    fn release(prerelease: bool, names: &[&str]) -> Value {
        let assets: Vec<_> = names
            .iter()
            .map(|name| json!({"name": name, "digest": "sha256:other"}))
            .collect();
        json!({"isPrerelease": prerelease, "isDraft": false, "assets": assets})
    }

    #[test]
    fn publication_uploads_only_the_betas_own_files_and_the_feed_last() {
        let fixture = TestRun::new().unwrap();
        let directory = beta(&fixture, "0.0.1-beta.2");
        let found = files(&directory).unwrap();
        let [feed, signature] = feed_names(TARGET);
        let old = format!("{}.dmg", stem("0.0.1-beta.1", TARGET));
        let planned = plan(
            &found,
            Some(&release(true, &[old.as_str(), &feed, &signature])),
        )
        .unwrap();
        assert_eq!(planned.feeds, [feed.clone(), signature]);
        assert_eq!(planned.uploads.len(), 3);
        assert_eq!(planned.deletes, [old]);
        assert!(plan(&found, None).unwrap().create);
        assert!(!TAG.starts_with('v') && Version::parse(TAG).is_err());

        // A release the Electron app's users would be offered.
        assert!(plan(&found, Some(&release(false, &[]))).is_err());
        // Files of the Electron app, on either side.
        for name in [
            "latest-mac.yml",
            "latest.yml",
            "Cate-2.2.0-arm64.dmg",
            "Cate-2.2.0-arm64-mac.zip.blockmap",
            "Cate-Rust-0.0.1-beta.2-aarch64-apple-darwin.dmg.blockmap",
            "Cate-Beta-3.0.0-beta.2-aarch64-apple-darwin.dmg",
        ] {
            assert!(
                plan(&found, Some(&release(true, &[name]))).is_err(),
                "{name}"
            );
            fs::write(directory.join(name), "other").unwrap();
            assert!(plan(&files(&directory).unwrap(), None).is_err(), "{name}");
            fs::remove_file(directory.join(name)).unwrap();
        }
    }

    #[test]
    fn publication_never_replaces_a_named_file_or_goes_back() {
        let fixture = TestRun::new().unwrap();
        let found = files(&beta(&fixture, "0.0.1-beta.2")).unwrap();
        let same = format!("{}.dmg", stem("0.0.1-beta.2", TARGET));
        let newer = format!("{}.dmg", stem("0.0.1-beta.10", TARGET));
        for name in [&same, &newer] {
            assert!(
                plan(&found, Some(&release(true, &[name]))).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn publication_takes_only_the_rust_line_and_removes_the_withdrawn_names() {
        let fixture = TestRun::new().unwrap();
        let directory = beta(&fixture, "1.0.0-beta.1");
        let error = plan(&files(&directory).unwrap(), None).unwrap_err();
        assert!(error.to_string().contains("its own 0.x numbers"), "{error}");
        fs::remove_dir_all(directory).unwrap();

        let found = files(&beta(&fixture, "0.0.1-beta.1")).unwrap();
        let withdrawn: Vec<_> = APP_FILES
            .iter()
            .map(|end| format!("Cate-Beta-3.0.0-beta.1-{TARGET}{end}"))
            .collect();
        let names: Vec<_> = withdrawn.iter().map(String::as_str).collect();
        let mut deletes = plan(&found, Some(&release(true, &names))).unwrap().deletes;
        deletes.sort();
        let mut expected = withdrawn.clone();
        expected.sort();
        assert_eq!(deletes, expected);
    }
}
