use crate::{Result, build_identity, cargo, output, root, run, with_target};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::PathBuf,
    process::{Command, Stdio},
};

pub(crate) mod browser_engine;
mod notices;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuildScope {
    Workspace,
    Engine,
    Desktop,
    /// The browser host that the app carries, with its Chromium.
    Browser,
}

pub(crate) const NATIVE_UI: &str = "cate-desktop/native-ui";
const BROWSER_FEATURE: &str = "cate-browser/chromium";

pub(crate) fn native_desktop_target(target: &str) -> bool {
    target.ends_with("-apple-darwin")
}

impl BuildScope {
    fn name(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Engine => "engine",
            Self::Desktop => "desktop",
            Self::Browser => "browser",
        }
    }

    fn binary_names(self) -> &'static [&'static str] {
        match self {
            Self::Workspace => &[],
            Self::Engine => &["cate-engine", "cate"],
            Self::Desktop => &["cate-desktop"],
            Self::Browser => &["cate-browser-host", "cate-browser-helper"],
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    target: Option<String>,
    build_id: Option<String>,
    derive_build_id: bool,
    release: bool,
    dependency_inventory: bool,
    dependency_notices: bool,
    /// Engine release key compiled into a packaged desktop.
    release_key: Option<Vec<u8>>,
}
fn options(args: &[String]) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--target" if options.target.is_none() => {
                let target = args
                    .next()
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or("expected target triple after --target")?;
                options.target = Some(target.clone());
            }
            "--build-id" if options.build_id.is_none() && !options.derive_build_id => {
                let id = args.next().ok_or("expected identifier after --build-id")?;
                if id.is_empty()
                    || id.len() > 80
                    || !id.as_bytes()[0].is_ascii_alphanumeric()
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
                {
                    return Err(
                        "build ID must be a safe identifier of at most 80 ASCII bytes".into(),
                    );
                }
                options.build_id = Some(id.clone());
            }
            "--derive-build-id" if options.build_id.is_none() && !options.derive_build_id => {
                options.derive_build_id = true;
            }
            "--release" if !options.release => options.release = true,
            "--dependency-inventory"
                if !options.dependency_inventory && !options.dependency_notices =>
            {
                options.dependency_inventory = true;
            }
            "--dependency-notices"
                if !options.dependency_inventory && !options.dependency_notices =>
            {
                options.dependency_notices = true;
            }
            _ => return Err(format!("unknown or repeated build argument: {flag}").into()),
        }
    }
    Ok(options)
}

pub(crate) fn build(scope: BuildScope, args: &[String]) -> Result {
    if let Some((report, _)) = build_with(scope, &options(args)?)? {
        print!("{report}");
    }
    Ok(())
}

/// Build one scope's release executables for a target and return their
/// notices with the exact executables the notices describe.
/// Release executables and their notices. A desktop build compiles in the
/// engine release key, so a packaged app needs no injected trust anchor.
pub(crate) fn release_artifacts(
    scope: BuildScope,
    target: &str,
    build_id: &str,
    release_key: Option<&[u8]>,
) -> Result<(String, BTreeMap<String, PathBuf>)> {
    if release_key.is_some_and(|key| key.len() != 44) {
        return Err("the engine release key must be a 44-byte Ed25519 SPKI".into());
    }
    build_with(
        scope,
        &Options {
            target: Some(target.to_owned()),
            build_id: Some(build_id.to_owned()),
            release: true,
            dependency_notices: true,
            release_key: release_key.map(<[u8]>::to_vec),
            ..Options::default()
        },
    )?
    .ok_or_else(|| "the release build produced no notices".into())
}

fn build_with(
    scope: BuildScope,
    options: &Options,
) -> Result<Option<(String, BTreeMap<String, PathBuf>)>> {
    let target = options
        .target
        .as_ref()
        .map_or_else(crate::host, |value| Ok(value.clone()))?;
    let native_ui = matches!(scope, BuildScope::Desktop | BuildScope::Workspace)
        && native_desktop_target(&target);
    if scope == BuildScope::Desktop && !native_ui {
        return Err("the native desktop build currently requires a macOS target".into());
    }
    let derived = options
        .derive_build_id
        .then(|| build_identity::derive(&root()))
        .transpose()?;
    let mut command = cargo();
    command.args(["build", "--locked"]);
    match scope {
        BuildScope::Engine => command.args([
            "--package",
            "cate-engine",
            "--package",
            "cate-cli",
            "--bins",
        ]),
        BuildScope::Desktop => command.args(["--package", "cate-desktop", "--bin", "cate-desktop"]),
        BuildScope::Workspace => command.arg("--workspace"),
        BuildScope::Browser => command.args([
            "--package",
            "cate-browser",
            "--bins",
            "--features",
            BROWSER_FEATURE,
        ]),
    };
    if native_ui {
        command.args(["--features", NATIVE_UI]);
    }
    if options.release {
        command.arg("--release");
        if native_desktop_target(&target) {
            // Release Mach-O files carry the pinned minimum, which the
            // assembler copies into the bundle and verifies.
            command.env("MACOSX_DEPLOYMENT_TARGET", macos_minimum()?);
        }
    }
    // Keep ambient account/shell configuration from silently assigning a release
    // identity. Only this invocation's explicit selection reaches the compiler.
    command.env_remove("CATE_BUILD_ID");
    if let Some(id) = derived.as_ref().or(options.build_id.as_ref()) {
        command.env("CATE_BUILD_ID", id);
    }
    command.env_remove("CATE_DESKTOP_RELEASE_KEY_SPKI");
    if let Some(key) = &options.release_key {
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        command.env("CATE_DESKTOP_RELEASE_KEY_SPKI", hex);
    }
    let command = with_target(&mut command, options.target.as_deref());
    if options.dependency_inventory || options.dependency_notices {
        let inventory =
            dependency_inventory(command, scope, native_ui, options, derived.as_deref())?;
        let report = if options.dependency_notices {
            notices::collect(&root(), &inventory)?
        } else {
            serde_json::to_string_pretty(&inventory)? + "\n"
        };
        verify_derived_id(derived.as_deref())?;
        Ok(Some((report, inventory.executables)))
    } else {
        run(command)?;
        verify_derived_id(derived.as_deref())?;
        Ok(derived.map(|id| (format!("{id}\n"), BTreeMap::new())))
    }
}

/// The minimum macOS version pinned for release builds.
pub(crate) fn macos_minimum() -> Result<String> {
    let version = crate::json_file("config/macos-release.json")?["minimum_system_version"]
        .as_str()
        .filter(|version| {
            version.split('.').count() == 2
                && version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
        .ok_or("config/macos-release.json needs a <major>.<minor> minimum_system_version")?
        .to_owned();
    Ok(version)
}

fn verify_derived_id(derived: Option<&str>) -> Result {
    if let Some(id) = derived
        && build_identity::derive(&root())? != id
    {
        return Err("source changed while building the identified artifacts".into());
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    source: Option<String>,
    license: Option<String>,
    license_file: Option<String>,
    #[serde(default, skip_serializing)]
    manifest_path: PathBuf,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Serialize)]
struct DependencyInventory<'a> {
    schema: u32,
    scope: &'static str,
    target: String,
    profile: &'static str,
    build_id: Option<&'a str>,
    cargo_lock_sha256: String,
    packages: Vec<Package>,
    #[serde(skip)]
    engine_artifacts: Option<[String; 2]>,
    #[serde(skip)]
    desktop_artifact: Option<String>,
    #[serde(skip)]
    executables: BTreeMap<String, PathBuf>,
}

fn dependency_inventory<'a>(
    build: &mut Command,
    scope: BuildScope,
    native_ui: bool,
    options: &'a Options,
    derived: Option<&'a str>,
) -> Result<DependencyInventory<'a>> {
    let target = match &options.target {
        Some(target) => target.clone(),
        None => {
            let host = crate::host()?;
            build.args(["--target", &host]);
            host
        }
    };
    let lockfile = root().join("Cargo.lock");
    let lock = std::fs::read(&lockfile)?;
    let mut observed = BTreeSet::new();
    let mut executables = BTreeMap::new();
    cargo_artifacts(build, |message| {
        let id = message["package_id"]
            .as_str()
            .ok_or("missing Cargo artifact package identity")?;
        observed.insert(id.to_owned());
        if options.dependency_notices {
            record_executable(&message, "bin", scope.binary_names(), &mut executables)?;
        }
        Ok(())
    })?;
    let mut metadata_command = cargo();
    metadata_command.args([
        "metadata",
        "--locked",
        "--format-version",
        "1",
        "--filter-platform",
        &target,
    ]);
    if scope == BuildScope::Browser {
        metadata_command.args(["--features", BROWSER_FEATURE]);
    } else if native_ui {
        metadata_command.args(["--features", NATIVE_UI]);
    }
    let metadata: Metadata = serde_json::from_str(&output(&mut metadata_command)?)?;
    let packages = observed_packages(observed, metadata)?;
    let engine_artifacts = if scope == BuildScope::Engine && options.dependency_notices {
        Some([
            artifact_sha256(&executables, "cate-engine")?,
            artifact_sha256(&executables, "cate")?,
        ])
    } else {
        None
    };
    let desktop_artifact = (scope == BuildScope::Desktop && options.dependency_notices)
        .then(|| artifact_sha256(&executables, "cate-desktop"))
        .transpose()?;
    if std::fs::read(lockfile)? != lock {
        return Err("Cargo.lock changed during dependency inventory collection".into());
    }
    Ok(DependencyInventory {
        schema: 1,
        scope: scope.name(),
        target,
        profile: if options.release { "release" } else { "dev" },
        build_id: derived.or(options.build_id.as_deref()),
        cargo_lock_sha256: sha256_hex(&lock),
        packages,
        engine_artifacts,
        desktop_artifact,
        executables,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn artifact_sha256(artifacts: &BTreeMap<String, PathBuf>, name: &str) -> Result<String> {
    let path = artifacts
        .get(name)
        .filter(|path| path.is_absolute() && path.is_file())
        .ok_or_else(|| format!("Cargo did not report a native executable for {name}"))?;
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hex_digest(&hash.finalize())),
            Ok(count) => hash.update(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

fn observed_packages(observed: BTreeSet<String>, metadata: Metadata) -> Result<Vec<Package>> {
    if observed.is_empty() {
        return Err("Cargo build did not report package artifacts".into());
    }
    let mut packages: BTreeMap<_, _> = metadata
        .packages
        .into_iter()
        .map(|package| (package.id.clone(), package))
        .collect();
    observed
        .into_iter()
        .map(|id| {
            packages
                .remove(&id)
                .ok_or_else(|| format!("Cargo metadata omitted observed package {id}").into())
        })
        .collect()
}

pub(crate) fn binaries(
    mut build: Command,
    id: Option<&str>,
    packages: &[&str],
    names: &[&str],
) -> Result<BTreeMap<String, PathBuf>> {
    build.arg("--bins");
    for package in packages {
        build.args(["--package", package]);
    }
    executables(build, id, "bin", names)
}

pub(crate) fn executables(
    mut build: Command,
    id: Option<&str>,
    kind: &str,
    names: &[&str],
) -> Result<BTreeMap<String, PathBuf>> {
    // Resolve the actual artifact rather than assuming a target directory,
    // target triple, profile layout or executable suffix.
    build.arg("--locked").env_remove("CATE_BUILD_ID");
    if let Some(id) = id {
        build.env("CATE_BUILD_ID", id);
    }
    let mut executables = BTreeMap::new();
    cargo_artifacts(&mut build, |message| {
        record_executable(&message, kind, names, &mut executables)
    })?;
    for path in executables.values() {
        if !path.is_absolute() || !path.is_file() {
            return Err("Cargo reported an invalid native executable".into());
        }
    }
    Ok(executables)
}

pub(crate) fn record_executable(
    message: &Value,
    kind: &str,
    names: &[&str],
    executables: &mut BTreeMap<String, PathBuf>,
) -> Result {
    if let Some(name) = message["target"]["name"].as_str()
        && names.contains(&name)
        && message["target"]["kind"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|item| item == kind))
        && let Some(path) = message["executable"].as_str()
        && executables
            .insert(name.to_owned(), PathBuf::from(path))
            .is_some()
    {
        return Err("duplicate executable in Cargo artifact output".into());
    }
    Ok(())
}

pub(crate) fn cargo_artifacts(
    build: &mut Command,
    mut observe: impl FnMut(Value) -> Result,
) -> Result {
    build
        .current_dir(root())
        .arg("--message-format=json-render-diagnostics")
        .stderr(Stdio::inherit());
    eprintln!("+ {build:?}");
    let output = build.output()?;
    for line in output.stdout.split(|byte| *byte == b'\n') {
        observe_cargo_artifact(line, &mut observe)?;
    }
    if !output.status.success() {
        return Err(format!("Cargo artifact build failed ({})", output.status).into());
    }
    Ok(())
}

pub(crate) fn observe_cargo_artifact(line: &[u8], observe: impl FnOnce(Value) -> Result) -> Result {
    if line.is_empty() {
        return Ok(());
    }
    let message: Value = serde_json::from_slice(line)?;
    if message["reason"] == "compiler-message"
        && let Some(rendered) = message["message"]["rendered"].as_str()
    {
        eprint!("{rendered}");
    }
    if message["reason"] == "compiler-artifact" {
        observe(message)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(args: &[&str]) -> Result<Options> {
        options(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }
    #[test]
    fn explicit_build_selection_is_validated_without_native_work() {
        assert_eq!(parse(&[]).unwrap(), Options::default());
        assert_eq!(
            parse(&[
                "--release",
                "--build-id",
                "2.1.0+abc123",
                "--target",
                "aarch64-apple-darwin"
            ])
            .unwrap(),
            Options {
                target: Some("aarch64-apple-darwin".into()),
                build_id: Some("2.1.0+abc123".into()),
                derive_build_id: false,
                release: true,
                dependency_inventory: false,
                dependency_notices: false,
                release_key: None,
            }
        );
        assert!(parse(&["--derive-build-id"]).unwrap().derive_build_id);
        assert!(
            parse(&["--dependency-inventory"])
                .unwrap()
                .dependency_inventory
        );
        assert!(parse(&["--dependency-notices"]).unwrap().dependency_notices);
        for args in [
            vec!["--release", "--release"],
            vec!["--dependency-inventory", "--dependency-inventory"],
            vec!["--dependency-notices", "--dependency-notices"],
            vec!["--dependency-inventory", "--dependency-notices"],
            vec!["--dependency-notices", "--dependency-inventory"],
            vec!["--build-id"],
            vec!["--build-id", "../bad"],
            vec!["--build-id", ""],
            vec!["--build-id", "a", "--build-id", "b"],
            vec!["--build-id", "a", "--derive-build-id"],
            vec!["--derive-build-id", "--build-id", "a"],
            vec!["--derive-build-id", "--derive-build-id"],
            vec!["--target"],
            vec!["--target", "--release"],
            vec!["--unknown"],
            vec!["--build-id", "white space"],
        ] {
            assert!(parse(&args).is_err());
        }
        assert!(parse(&["--build-id", &"x".repeat(81)]).is_err());
    }

    #[test]
    fn dependency_inventory_requires_metadata_for_every_observed_package() {
        let metadata = || {
            serde_json::from_value(serde_json::json!({"packages": [
                {"id": "observed", "name": "observed", "version": "1.0.0", "license": "MIT"},
                {"id": "unused", "name": "unused", "version": "2.0.0", "license": null}
            ]}))
            .unwrap()
        };
        let packages = observed_packages(["observed".into()].into(), metadata()).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].license.as_deref(), Some("MIT"));
        assert!(observed_packages(["missing".into()].into(), metadata()).is_err());
        assert!(observed_packages(BTreeSet::new(), metadata()).is_err());
    }
}
