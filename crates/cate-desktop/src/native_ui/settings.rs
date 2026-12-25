use cate_desktop::{
    DesktopBonjourConfig, DesktopBrowserHostConfig, DesktopBundledEngineConfig,
    DesktopDeviceConfig, DesktopSshReleaseConfig,
};
use cate_foundation::{
    EngineArchiveCache, MAX_ENGINE_MANIFEST_BYTES, paths::DataPaths, prepare_private_directory,
};
use rustix::fs::{Mode, OFlags, open};
use std::{
    env,
    fs::File,
    io::{self, Read},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

const BOUNDED_PDF_HOST_PINS: [&str; 3] = [
    include_str!("../../../../config/bounded-pdf-host.json"),
    include_str!("../../../../config/bounded-pdf-outline-host.json"),
    include_str!("../../../../config/bounded-pdf-attachment-host.json"),
];

/// The engine release key `cargo xtask package` compiles into a packaged
/// desktop, as 88 hexadecimal digits. Development builds carry none and keep
/// requiring every path to be injected.
const PINNED_RELEASE_KEY: Option<&str> = option_env!("CATE_DESKTOP_RELEASE_KEY_SPKI");

/// Whether this build is a release build: only `cargo xtask package` compiles
/// in a release key. Release builds never read development overrides or test
/// hooks, and the constant lets the compiler drop that code.
pub(super) const RELEASE_BUILD: bool = PINNED_RELEASE_KEY.is_some();

/// A packaged desktop launched from its app bundle, for example from Finder.
/// Paths the launch does not inject default to the bundle and the account.
struct Packaged {
    contents: PathBuf,
    release_key: [u8; 44],
}

fn packaged() -> io::Result<Option<Packaged>> {
    let Some(pinned) = PINNED_RELEASE_KEY else {
        return Ok(None);
    };
    let release_key = decode_release_key(pinned)?;
    let executable = env::current_exe()?.canonicalize()?;
    Ok(bundle_contents(&executable).map(|contents| Packaged {
        contents: contents.to_owned(),
        release_key,
    }))
}

fn decode_release_key(hex: &str) -> io::Result<[u8; 44]> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "The compiled engine release key must be 88 hexadecimal digits",
        )
    };
    let digits = hex.as_bytes();
    if digits.len() != 88 {
        return Err(invalid());
    }
    let mut key = [0; 44];
    for (byte, pair) in key.iter_mut().zip(digits.as_chunks::<2>().0) {
        let text = std::str::from_utf8(pair).map_err(|_| invalid())?;
        *byte = u8::from_str_radix(text, 16).map_err(|_| invalid())?;
    }
    Ok(key)
}

/// Saved Browser passwords use the account's default keychain only in a
/// packaged desktop on its default data root. Development builds carry no
/// release key, and test runs inject their data root, so neither reaches it.
pub(super) fn browser_passwords_default_keychain() -> io::Result<bool> {
    Ok(env::var_os("CATE_DESKTOP_DATA_ROOT").is_none() && packaged()?.is_some())
}

/// The packaged default device root. It is short enough for workspace
/// endpoints under `workspaces/<runtime-id>/runtime.sock` and separate from
/// the legacy Electron data under `~/.cate` and Application Support.
fn default_data_root(home: &Path) -> io::Result<PathBuf> {
    if !home.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "CATE_DESKTOP_DATA_ROOT must be configured when HOME is not absolute",
        ));
    }
    Ok(home.join(".cate/native"))
}

/// The injected device data root, or the packaged default.
pub(super) fn data_root() -> io::Result<Option<PathBuf>> {
    if let Some(root) = optional_path("CATE_DESKTOP_DATA_ROOT")? {
        return Ok(Some(root));
    }
    if packaged()?.is_none() {
        return Ok(None);
    }
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    default_data_root(&home).map(Some)
}

/// The bundled engine archive directory of a packaged app.
fn bundled_engine_archive(contents: &Path) -> Option<PathBuf> {
    let archive = contents.join("Resources/engine");
    archive
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
        .then_some(archive)
}

/// A development or test hook switched on with `key=1`. Release builds
/// never enable one, whatever their environment.
pub(super) fn development_flag(key: &str) -> bool {
    flag_enabled(RELEASE_BUILD, || env::var_os(key))
}

fn flag_enabled(release: bool, value: impl FnOnce() -> Option<std::ffi::OsString>) -> bool {
    !release && value().is_some_and(|value| value == "1")
}

/// Development and test injections that replace the packaged trust anchor,
/// engine source or helper executables. A release build ignores them all:
/// only its data root can be injected.
const DEVELOPMENT_OVERRIDES: [&str; 8] = [
    "CATE_DESKTOP_RELEASE_KEY",
    "CATE_DESKTOP_BUNDLED_ENGINE",
    "CATE_DESKTOP_ENGINE_ROOT",
    "CATE_DESKTOP_LEGACY_ASSETS",
    "CATE_DESKTOP_ENGINE_ARCHIVE_CACHE",
    "CATE_DESKTOP_SSH",
    "CATE_DESKTOP_SSH_PROMPT_ROOT",
    "CATE_DESKTOP_SSH_RELEASE_CATALOG",
];

/// An injected development path, or none in a release build.
pub(super) fn development_path(key: &str) -> io::Result<Option<PathBuf>> {
    injected_development_path(RELEASE_BUILD, key, optional_path)
}

fn injected_development_path(
    release: bool,
    key: &str,
    lookup: impl FnOnce(&str) -> io::Result<Option<PathBuf>>,
) -> io::Result<Option<PathBuf>> {
    debug_assert!(DEVELOPMENT_OVERRIDES.contains(&key));
    if release {
        return Ok(None);
    }
    lookup(key)
}

/// The injected engine archive directory, or the packaged app's own.
pub(super) fn bundled_engine() -> io::Result<Option<PathBuf>> {
    if let Some(archive) = development_path("CATE_DESKTOP_BUNDLED_ENGINE")? {
        return Ok(Some(archive));
    }
    Ok(packaged()?.and_then(|packaged| bundled_engine_archive(&packaged.contents)))
}

/// A release key file for relaunching after an update: the injected file, or
/// the packaged app's sealed copy after checking it matches the compiled key.
pub(super) fn release_key_path() -> io::Result<PathBuf> {
    if let Some(path) = development_path("CATE_DESKTOP_RELEASE_KEY")? {
        return Ok(path);
    }
    let Some(packaged) = packaged()? else {
        return required_path("CATE_DESKTOP_RELEASE_KEY");
    };
    let path = packaged.contents.join("Resources/engine/release-key.spki");
    if read_release_key(&path)? != packaged.release_key {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The bundled release key differs from the compiled release key",
        ));
    }
    Ok(path)
}

fn read_release_key(path: &Path) -> io::Result<[u8; 44]> {
    let mut public_key = Vec::with_capacity(45);
    File::open(path)
        .and_then(|file| file.take(45).read_to_end(&mut public_key))
        .map_err(|error| {
            io::Error::new(error.kind(), format!("Reading the release key: {error}"))
        })?;
    public_key.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "The trusted engine release key must be a 44-byte Ed25519 SPKI file",
        )
    })
}

pub(super) fn load() -> io::Result<DesktopDeviceConfig> {
    let packaged = packaged()?;
    let data_root = data_root()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "CATE_DESKTOP_DATA_ROOT must be configured",
        )
    })?;
    let release_key = match (development_path("CATE_DESKTOP_RELEASE_KEY")?, &packaged) {
        (Some(path), _) => read_release_key(&path)?,
        (None, Some(packaged)) => packaged.release_key,
        (None, None) => read_release_key(&required_path("CATE_DESKTOP_RELEASE_KEY")?)?,
    };
    let engine_root =
        development_path("CATE_DESKTOP_ENGINE_ROOT")?.unwrap_or_else(|| data_root.join("engines"));
    let archive = bundled_engine()?;
    let legacy_asset_root = development_path("CATE_DESKTOP_LEGACY_ASSETS")?;
    if archive.is_none() && legacy_asset_root.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "CATE_DESKTOP_LEGACY_ASSETS requires CATE_DESKTOP_BUNDLED_ENGINE",
        ));
    }
    prepare_private_directory(&data_root)?;
    prepare_private_directory(&engine_root)?;

    Ok(DesktopDeviceConfig {
        data_root,
        engine_root,
        release_key,
        client_name: DEVICE_NAME.into(),
        client_features: Vec::new(),
        // For connections that drop: sleep, a network change, a restarting
        // app (legacy `IDLE_GRACE_MS`). Leaving on purpose stops sooner.
        idle_grace: Duration::from_secs(5 * 60),
        feed: None,
        bundled_engine: archive.map(|archive| DesktopBundledEngineConfig {
            archive,
            legacy_asset_root,
            timeout: Duration::from_secs(30),
        }),
    })
}

/// What other people see as the name of this device: in the list of who is
/// here, and under the notes written on it.
pub(super) const DEVICE_NAME: &str = "Cate Desktop";

fn bundle_contents(desktop_executable: &Path) -> Option<&Path> {
    let binaries = desktop_executable.parent()?;
    let contents = binaries.parent()?;
    if !desktop_executable.is_absolute()
        || binaries.file_name()? != "MacOS"
        || contents.file_name()? != "Contents"
        || contents.parent()?.extension()? != "app"
    {
        return None;
    }
    Some(contents)
}

pub(super) fn bundled_bonjour(desktop_executable: &Path) -> Option<DesktopBonjourConfig> {
    let desktop = desktop_executable.canonicalize().ok()?;
    let helpers = bundle_contents(&desktop)?.join("Helpers");
    if !helpers.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let executable = helpers.join("cate-bonjour");
    let metadata = executable.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return None;
    }
    Some(DesktopBonjourConfig {
        executable,
        interface: 0,
    })
}

pub(super) fn bundled_browser_host(desktop_executable: &Path) -> Option<DesktopBrowserHostConfig> {
    let contents = bundle_contents(desktop_executable)?;
    let binaries = desktop_executable.parent()?;
    let executable = binaries.join("cate-browser-host");
    if !executable.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let resources = contents.join("Resources");
    let resources = resources
        .symlink_metadata()
        .ok()
        .filter(|metadata| metadata.is_dir())
        .map(|_| resources);
    let stage = |name| {
        let path = resources.as_ref()?.join(name);
        path.symlink_metadata().ok()?.is_dir().then_some(path)
    };
    let routed = stage("servo").and_then(|stage| {
        routed_browser_build(contents, &stage, &cate_protocol::BuildInfo::default())
    });
    Some(DesktopBrowserHostConfig {
        executable,
        pdf_assets: stage("pdf"),
        bounded_pdf: routed.is_some_and(|(_, bounded)| bounded),
        diagram_assets: stage("diagrams"),
        routed_pages: routed.is_some(),
        automatic_history: routed.is_some_and(|(build, _)| build == "servo-main-resource-outcome"),
    })
}

fn routed_browser_build(
    contents: &Path,
    stage: &Path,
    build: &cate_protocol::BuildInfo,
) -> Option<(&'static str, bool)> {
    let development = contents.parent().is_some_and(|app| {
        app.file_name().is_some_and(|name| name == "Cate Dev.app")
            && app.symlink_metadata().is_ok_and(|metadata| {
                metadata.is_dir() && metadata.permissions().mode() & 0o777 == 0o700
            })
    });
    let broker =
        contents.join("XPCServices/CateBrowserBroker.xpc/Contents/MacOS/cate-browser-broker");
    if !broker
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    {
        return None;
    }
    let Ok(fd) = open(
        stage.join("release.json"),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return None;
    };
    let file = File::from(fd);
    if !file
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 4096)
    {
        return None;
    }
    let receipt: serde_json::Value = serde_json::from_reader(file.take(4097)).ok()?;
    let host_build = match receipt["build"].as_str()? {
        "servo-page-routing" => "servo-page-routing",
        "servo-main-resource-outcome" => "servo-main-resource-outcome",
        _ => return None,
    };
    let [original, outline, attachment] =
        BOUNDED_PDF_HOST_PINS.map(serde_json::from_str::<serde_json::Value>);
    let pins = [original.ok()?, outline.ok()?, attachment.ok()?];
    let bounded_host = pins
        .iter()
        .find(|pin| receipt["hostSha256"] == pin["hostSha256"]);
    let reviewed_bounded = bounded_host.is_some_and(|pin| {
        host_build == "servo-main-resource-outcome"
            && receipt["boundedPdfManifestSha256"] == pin["assetManifestSha256"]
            && receipt["sourceEvidenceSha256"] == pin["sourceEvidenceSha256"]
            && receipt["compatibility"] == pin["workspaceCompatibility"]
    });
    let development_bounded = development
        && bounded_host.is_none()
        && host_build == "servo-main-resource-outcome"
        && receipt["boundedPdfManifestSha256"] == pins[2]["assetManifestSha256"]
        && (receipt["sourceEvidenceSha256"] == pins[2]["sourceEvidenceSha256"]
            || (matches!(
                receipt["sourceEvidenceSha256"].as_str(),
                Some(
                    "c81aa1e0dcb4df4326a9479cacfe74f7e9574527695dfaf4ef21d42728d12674"
                        | "56e22cd0b1f8ee249575267c9966d753183198351be92e1267c1cf628f4a379b"
                )
            ) && receipt["browserProtocolVersion"]
                == cate_protocol::browser_host::BOOTSTRAP_VERSION))
        && match receipt.get("browserProtocolVersion") {
            Some(version) => version == cate_protocol::browser_host::BOOTSTRAP_VERSION,
            None => receipt["compatibility"] == cate_protocol::COMPATIBILITY_VERSION,
        };
    let bounded = reviewed_bounded || development_bounded;
    if !bounded && (bounded_host.is_some() || receipt.get("boundedPdfManifestSha256").is_some()) {
        return None;
    }
    (receipt["schema"] == 1
        && receipt["target"] == build.target
        && (bounded
            || receipt["compatibility"] == cate_protocol::COMPATIBILITY_VERSION
            || (development
                && receipt["compatibility"]
                    == cate_protocol::browser_host::PRE_PDF_CAPTURE_WORKSPACE_COMPATIBILITY))
        && (development || build.id.as_deref() == Some(host_build)))
    .then_some((host_build, bounded))
}

pub(super) fn required_path(key: &str) -> io::Result<PathBuf> {
    optional_path(key)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{key} must be configured")))
}

pub(super) fn engine_archive_cache(
    config: &DesktopDeviceConfig,
) -> io::Result<Option<EngineArchiveCache>> {
    Ok(
        development_path("CATE_DESKTOP_ENGINE_ARCHIVE_CACHE")?.map(|packages| {
            let catalog = config
                .bundled_engine
                .as_ref()
                .and_then(|engine| engine.legacy_asset_root.clone());
            EngineArchiveCache::new(packages, catalog)
        }),
    )
}

pub(super) fn ssh_launcher() -> io::Result<PathBuf> {
    Ok(development_path("CATE_DESKTOP_SSH")?.unwrap_or_else(|| PathBuf::from("/usr/bin/ssh")))
}

pub(super) fn ssh_prompt_root() -> io::Result<PathBuf> {
    // The askpass endpoint and OpenSSH's control path must fit sockaddr_un.
    development_path("CATE_DESKTOP_SSH_PROMPT_ROOT")?
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .canonicalize()
}

pub(super) fn ssh_releases() -> io::Result<Option<DesktopSshReleaseConfig>> {
    development_path("CATE_DESKTOP_SSH_RELEASE_CATALOG")?
        .map(|path| read_ssh_release_catalog(&path))
        .transpose()
}

pub(super) fn read_ssh_release_catalog(
    path: &std::path::Path,
) -> io::Result<DesktopSshReleaseConfig> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SSH release catalog must be a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take((MAX_ENGINE_MANIFEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ENGINE_MANIFEST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SSH release catalog exceeds its size limit",
        ));
    }
    let catalog: DesktopSshReleaseConfig = serde_json::from_slice(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Reading SSH release catalog: {error}"),
        )
    })?;
    DataPaths::new(&catalog.curl)?;
    Ok(catalog)
}

/// `CATE_DESKTOP_SAME_NETWORK_BIND`: the address and port a development or
/// test run binds for Nearby only instead of this machine's local network
/// address.
pub(super) fn same_network_bind() -> Option<std::net::SocketAddr> {
    env::var("CATE_DESKTOP_SAME_NETWORK_BIND")
        .ok()?
        .parse()
        .ok()
}

pub(super) fn optional_path(key: &str) -> io::Result<Option<PathBuf>> {
    let Some(path) = env::var_os(key).map(PathBuf::from) else {
        return Ok(None);
    };
    DataPaths::new(&path)
        .map_err(|error| io::Error::new(error.kind(), format!("{key}: {error}")))?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    #[ignore = "spawned only with a private desktop settings fixture"]
    fn read_unbundled_desktop_feature_declaration() {
        let config = load().unwrap();
        let receipt = config.data_root.join("declared-features.json");
        fs::write(
            receipt,
            serde_json::to_vec(&config.client_features).unwrap(),
        )
        .unwrap();
    }

    fn unbundled_desktop_features() -> Vec<String> {
        let fixture = TestRun::new().unwrap();
        let data = fixture.root().join("data");
        let key = fixture.root().join("fixture-release.spki");
        let (signing_key, _) = cate_foundation::SigningKey::generate().unwrap();
        fs::write(&key, signing_key.public_key()).unwrap();
        let output = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "native_ui::settings::tests::read_unbundled_desktop_feature_declaration",
            ])
            .env_clear()
            .env("CATE_DESKTOP_DATA_ROOT", &data)
            .env("CATE_DESKTOP_RELEASE_KEY", key)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "private desktop settings fixture: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&fs::read(data.join("declared-features.json")).unwrap()).unwrap()
    }

    #[test]
    #[ignore = "gap: desktop-core-client-features-undeclared"]
    fn the_desktop_declares_its_core_native_window_features() {
        let features = unbundled_desktop_features();
        for feature in [
            "windows",
            "canvas",
            "fileDrop",
            "osNotifications",
            "screenCapture",
            "clipboard",
        ] {
            assert!(
                features.iter().any(|name| name == feature),
                "native desktop settings did not declare {feature}; advertised {features:?}"
            );
        }
    }

    #[test]
    fn the_unbundled_desktop_omits_camera_and_unavailable_passkeys() {
        let features = unbundled_desktop_features();
        for unavailable in ["camera", "passkeys"] {
            assert!(!features.iter().any(|name| name == unavailable));
        }
    }

    #[test]
    fn a_release_build_ignores_every_development_override() {
        for key in DEVELOPMENT_OVERRIDES {
            let injected = |_: &str| Ok(Some(PathBuf::from("/private/injected")));
            assert_eq!(
                injected_development_path(true, key, injected).unwrap(),
                None
            );
            assert_eq!(
                injected_development_path(false, key, injected).unwrap(),
                Some(PathBuf::from("/private/injected")),
                "{key}"
            );
        }
        assert!(!flag_enabled(true, || Some("1".into())));
        assert!(flag_enabled(false, || Some("1".into())));
        assert!(!flag_enabled(false, || Some("0".into())));
        for (source, hook) in [
            (include_str!("dev_process.rs"), "CATE_DESKTOP_DEV_CONTROL"),
            (include_str!("dev_process.rs"), "CATE_DESKTOP_DEV_TRUST"),
            (include_str!("pdf_viewer.rs"), "CATE_BROWSER_FRAME_TRACE"),
            (
                include_str!("worker/browser_page.rs"),
                "CATE_BROWSER_FRAME_TRACE",
            ),
            (
                include_str!("worker/terminal_startup_probe.rs"),
                "CATE_DESKTOP_TERMINAL_STARTUP_PROBE",
            ),
        ] {
            assert!(
                source.contains(&format!("development_flag(\"{hook}\")"))
                    && !source.contains(&format!("var_os(\"{hook}\")")),
                "{hook} must be read through development_flag"
            );
        }
        let source = include_str!("settings.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        for key in DEVELOPMENT_OVERRIDES {
            assert!(
                !production.contains(&format!("optional_path(\"{key}\")")),
                "{key} must be read through development_path"
            );
        }
    }

    #[test]
    fn compiled_release_key_requires_exactly_44_hexadecimal_bytes() {
        let key: Vec<u8> = (0..44).collect();
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(decode_release_key(&hex).unwrap().as_slice(), key.as_slice());
        assert_eq!(
            decode_release_key(&hex.to_uppercase()).unwrap().as_slice(),
            key.as_slice()
        );
        for invalid in [
            &hex[..86],
            &format!("{hex}00"),
            &format!("zz{}", &hex[2..]),
            "",
        ] {
            assert!(decode_release_key(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn an_unbundled_desktop_never_uses_the_default_keychain() {
        // The test binary is outside any app bundle, so whether or not a
        // release key was compiled in, saved passwords stay unavailable.
        assert!(!browser_passwords_default_keychain().unwrap());
    }

    #[test]
    fn packaged_defaults_use_a_short_private_root_and_the_bundled_archive() {
        let fixture = TestRun::new().unwrap();
        let home = fixture.root().join("account");
        assert_eq!(default_data_root(&home).unwrap(), home.join(".cate/native"));
        assert!(default_data_root(Path::new("relative")).is_err());
        assert!(default_data_root(Path::new("")).is_err());
        // The longest workspace endpoint stays below the Unix socket limit for
        // an ordinary macOS account home.
        let endpoint = default_data_root(Path::new("/Users/a-twenty-char-account"))
            .unwrap()
            .join("workspaces")
            .join("0".repeat(32))
            .join("runtime.sock");
        assert!(endpoint.as_os_str().len() < 104, "{}", endpoint.display());

        let contents = fixture.root().join("Cate.app/Contents");
        assert_eq!(bundled_engine_archive(&contents), None);
        let resources = contents.join("Resources");
        fs::create_dir_all(&resources).unwrap();
        let elsewhere = fixture.root().join("engine");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, resources.join("engine")).unwrap();
        assert_eq!(bundled_engine_archive(&contents), None);
        fs::remove_file(resources.join("engine")).unwrap();
        fs::create_dir(resources.join("engine")).unwrap();
        assert_eq!(
            bundled_engine_archive(&contents),
            Some(resources.join("engine"))
        );

        let key = resources.join("engine/release-key.spki");
        fs::write(&key, [7; 44]).unwrap();
        assert_eq!(read_release_key(&key).unwrap(), [7; 44]);
        fs::write(&key, [7; 45]).unwrap();
        assert!(read_release_key(&key).is_err());
    }

    #[test]
    fn bundled_bonjour_requires_an_executable_in_the_real_helpers_directory() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let contents = root.join("Cate.app/Contents");
        let binaries = contents.join("MacOS");
        fs::create_dir_all(&binaries).unwrap();
        let desktop = binaries.join("cate-desktop");
        fs::write(&desktop, b"desktop").unwrap();
        let helpers = contents.join("Helpers");
        let elsewhere = root.join("alternate");
        fs::create_dir(&elsewhere).unwrap();
        let alternate = elsewhere.join("cate-bonjour");
        fs::write(&alternate, b"helper").unwrap();
        fs::set_permissions(&alternate, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&elsewhere, &helpers).unwrap();
        assert!(bundled_bonjour(&desktop).is_none());
        fs::remove_file(&helpers).unwrap();
        fs::create_dir(&helpers).unwrap();

        let helper = helpers.join("cate-bonjour");
        symlink(&alternate, &helper).unwrap();
        assert!(bundled_bonjour(&desktop).is_none());
        fs::remove_file(&helper).unwrap();
        fs::write(&helper, b"helper").unwrap();
        assert!(bundled_bonjour(&desktop).is_none());
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let provided = bundled_bonjour(&desktop).unwrap();
        assert_eq!(provided.executable, helper);
        assert_eq!(provided.interface, 0);
    }

    #[test]
    fn bundled_browser_host_uses_only_the_app_sibling_and_its_resource_directories() {
        let fixture = TestRun::new().unwrap();
        let contents = fixture.root().join("Cate.app/Contents");
        let binaries = contents.join("MacOS");
        fs::create_dir_all(&binaries).unwrap();
        let desktop = binaries.join("cate-desktop");
        assert!(bundled_browser_host(&desktop).is_none());

        let external = fixture.root().join("external");
        fs::write(&external, b"fixture executable").unwrap();
        let host = binaries.join("cate-browser-host");
        symlink(&external, &host).unwrap();
        assert!(bundled_browser_host(&desktop).is_none());
        fs::remove_file(&host).unwrap();
        fs::write(&host, b"fixture executable").unwrap();
        let assets = contents.join("Resources");
        let diagrams = assets.join("diagrams");
        let pdf = assets.join("pdf");
        fs::create_dir_all(&diagrams).unwrap();
        symlink(&diagrams, &pdf).unwrap();
        let configured = bundled_browser_host(&desktop).unwrap();
        assert_eq!(configured.executable, host);
        assert_eq!(configured.diagram_assets, Some(diagrams));
        assert!(configured.pdf_assets.is_none());

        fs::remove_file(&pdf).unwrap();
        fs::create_dir(&pdf).unwrap();
        assert_eq!(
            bundled_browser_host(&desktop).unwrap().pdf_assets,
            Some(pdf)
        );
        assert!(bundled_browser_host(&fixture.root().join("cate-desktop")).is_none());
    }

    #[test]
    fn routed_browser_requires_matching_release_receipt_and_executable_broker() {
        let fixture = TestRun::new().unwrap();
        let contents = fixture.root().join("Cate.app/Contents");
        let stage = contents.join("Resources/servo");
        let broker =
            contents.join("XPCServices/CateBrowserBroker.xpc/Contents/MacOS/cate-browser-broker");
        fs::create_dir_all(&stage).unwrap();
        fs::create_dir_all(broker.parent().unwrap()).unwrap();
        fs::write(&broker, b"fixture").unwrap();
        let build = cate_protocol::BuildInfo {
            id: Some("servo-page-routing".into()),
            target: "aarch64-apple-darwin".into(),
        };
        let receipt = stage.join("release.json");
        let mut metadata = serde_json::json!({"schema": 1, "build": "servo-page-routing", "target": build.target,
            "compatibility": cate_protocol::COMPATIBILITY_VERSION });
        fs::write(&receipt, metadata.to_string()).unwrap();
        assert_eq!(routed_browser_build(&contents, &stage, &build), None);
        fs::set_permissions(&broker, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            routed_browser_build(&contents, &stage, &build),
            Some(("servo-page-routing", false))
        );
        metadata["build"] = "servo-main-resource-outcome".into();
        fs::write(&receipt, metadata.to_string()).unwrap();
        assert_eq!(routed_browser_build(&contents, &stage, &build), None);
        let build = cate_protocol::BuildInfo {
            id: Some("servo-main-resource-outcome".into()),
            ..build
        };
        assert_eq!(
            routed_browser_build(&contents, &stage, &build),
            Some(("servo-main-resource-outcome", false))
        );
        let pins = BOUNDED_PDF_HOST_PINS
            .map(|pin| serde_json::from_str::<serde_json::Value>(pin).unwrap());
        for (index, pin) in pins.iter().enumerate() {
            metadata["compatibility"] = pin["workspaceCompatibility"].clone();
            metadata["hostSha256"] = pin["hostSha256"].clone();
            metadata["sourceEvidenceSha256"] = pin["sourceEvidenceSha256"].clone();
            metadata["boundedPdfManifestSha256"] = pin["assetManifestSha256"].clone();
            fs::write(&receipt, metadata.to_string()).unwrap();
            assert_eq!(
                routed_browser_build(&contents, &stage, &build),
                Some(("servo-main-resource-outcome", true))
            );
            for (other_index, other) in pins.iter().enumerate() {
                if other_index != index {
                    metadata["boundedPdfManifestSha256"] = other["assetManifestSha256"].clone();
                    fs::write(&receipt, metadata.to_string()).unwrap();
                    assert_eq!(routed_browser_build(&contents, &stage, &build), None);
                }
            }
            metadata
                .as_object_mut()
                .unwrap()
                .remove("boundedPdfManifestSha256");
            fs::write(&receipt, metadata.to_string()).unwrap();
            assert_eq!(routed_browser_build(&contents, &stage, &build), None);
            metadata["boundedPdfManifestSha256"] = pin["assetManifestSha256"].clone();
        }
        metadata["target"] = "x86_64-apple-darwin".into();
        fs::write(&receipt, metadata.to_string()).unwrap();
        assert_eq!(routed_browser_build(&contents, &stage, &build), None);
    }

    #[test]
    fn private_development_bundle_accepts_the_matching_routed_host_without_a_release_build_id() {
        let fixture = TestRun::new().unwrap();
        let app = fixture.root().join("Cate Dev.app");
        let contents = app.join("Contents");
        let stage = contents.join("Resources/servo");
        fs::create_dir_all(&stage).unwrap();
        let broker =
            contents.join("XPCServices/CateBrowserBroker.xpc/Contents/MacOS/cate-browser-broker");
        fs::create_dir_all(broker.parent().unwrap()).unwrap();
        fs::write(&broker, b"fixture").unwrap();
        fs::set_permissions(&broker, fs::Permissions::from_mode(0o700)).unwrap();
        let build = cate_protocol::BuildInfo {
            id: None,
            target: "aarch64-apple-darwin".into(),
        };
        let receipt = stage.join("release.json");
        fs::write(
            &receipt,
            serde_json::json!({"schema": 1, "build": "servo-page-routing", "target": build.target,
                "compatibility": cate_protocol::browser_host::PRE_PDF_CAPTURE_WORKSPACE_COMPATIBILITY})
            .to_string(),
        )
        .unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(routed_browser_build(&contents, &stage, &build), None);
        fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            routed_browser_build(&contents, &stage, &build),
            Some(("servo-page-routing", false))
        );
        let pin: serde_json::Value = serde_json::from_str(BOUNDED_PDF_HOST_PINS[2]).unwrap();
        let mut bounded = serde_json::json!({
            "schema": 1, "build": "servo-main-resource-outcome", "target": build.target,
            "compatibility": cate_protocol::COMPATIBILITY_VERSION - 1,
            "hostSha256": "0".repeat(64),
            "boundedPdfManifestSha256": pin["assetManifestSha256"],
            "sourceEvidenceSha256": pin["sourceEvidenceSha256"],
            "browserProtocolVersion": cate_protocol::browser_host::BOOTSTRAP_VERSION
        });
        fs::write(&receipt, bounded.to_string()).unwrap();
        assert_eq!(
            routed_browser_build(&contents, &stage, &build),
            Some(("servo-main-resource-outcome", true))
        );
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        let release = cate_protocol::BuildInfo {
            id: Some("servo-main-resource-outcome".into()),
            target: build.target.clone(),
        };
        assert_eq!(routed_browser_build(&contents, &stage, &release), None);
        fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).unwrap();
        bounded["compatibility"] = cate_protocol::COMPATIBILITY_VERSION.into();
        bounded["browserProtocolVersion"] =
            (cate_protocol::browser_host::BOOTSTRAP_VERSION + 1).into();
        fs::write(&receipt, bounded.to_string()).unwrap();
        assert_eq!(routed_browser_build(&contents, &stage, &build), None);
        bounded
            .as_object_mut()
            .unwrap()
            .remove("browserProtocolVersion");
        fs::write(&receipt, bounded.to_string()).unwrap();
        assert_eq!(
            routed_browser_build(&contents, &stage, &build),
            Some(("servo-main-resource-outcome", true))
        );
        fs::remove_file(receipt).unwrap();
        assert_eq!(routed_browser_build(&contents, &stage, &build), None);
    }
}
