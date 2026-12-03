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

pub(super) fn load() -> io::Result<DesktopDeviceConfig> {
    let data_root = required_path("CATE_DESKTOP_DATA_ROOT")?;
    let release_key_path = required_path("CATE_DESKTOP_RELEASE_KEY")?;
    let engine_root =
        optional_path("CATE_DESKTOP_ENGINE_ROOT")?.unwrap_or_else(|| data_root.join("engines"));
    let archive = optional_path("CATE_DESKTOP_BUNDLED_ENGINE")?;
    let legacy_asset_root = optional_path("CATE_DESKTOP_LEGACY_ASSETS")?;
    if archive.is_none() && legacy_asset_root.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "CATE_DESKTOP_LEGACY_ASSETS requires CATE_DESKTOP_BUNDLED_ENGINE",
        ));
    }

    let mut public_key = Vec::with_capacity(45);
    File::open(release_key_path)
        .and_then(|file| file.take(45).read_to_end(&mut public_key))
        .map_err(|error| {
            io::Error::new(error.kind(), format!("Reading the release key: {error}"))
        })?;
    let release_key = public_key.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "The trusted engine release key must be a 44-byte Ed25519 SPKI file",
        )
    })?;
    prepare_private_directory(&data_root)?;
    prepare_private_directory(&engine_root)?;

    Ok(DesktopDeviceConfig {
        data_root,
        engine_root,
        release_key,
        client_name: "Cate Desktop".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(30),
        feed: None,
        bundled_engine: archive.map(|archive| DesktopBundledEngineConfig {
            archive,
            legacy_asset_root,
            timeout: Duration::from_secs(30),
        }),
    })
}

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
        optional_path("CATE_DESKTOP_ENGINE_ARCHIVE_CACHE")?.map(|packages| {
            let catalog = config
                .bundled_engine
                .as_ref()
                .and_then(|engine| engine.legacy_asset_root.clone());
            EngineArchiveCache::new(packages, catalog)
        }),
    )
}

pub(super) fn ssh_launcher() -> io::Result<PathBuf> {
    Ok(optional_path("CATE_DESKTOP_SSH")?.unwrap_or_else(|| PathBuf::from("/usr/bin/ssh")))
}

pub(super) fn ssh_prompt_root() -> io::Result<PathBuf> {
    // The askpass endpoint and OpenSSH's control path must fit sockaddr_un.
    optional_path("CATE_DESKTOP_SSH_PROMPT_ROOT")?
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .canonicalize()
}

pub(super) fn ssh_releases() -> io::Result<Option<DesktopSshReleaseConfig>> {
    optional_path("CATE_DESKTOP_SSH_RELEASE_CATALOG")?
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
