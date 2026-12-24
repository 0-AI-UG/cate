//! An installed engine for tests in which the app starts a runtime itself.

use super::artifact;
use cate_desktop::{DeviceEnginePins, InstalledEngineVerifier};
use cate_foundation::{
    EngineReleaseManifest, VerifiedEngineRelease, engine_release_signing_message,
};
use cate_protocol::{BuildInfo, VersionInfo};
use std::{fs, path::Path};

/// Installs the engine under test as the device's current one, signed with
/// the key the app gets.
pub(super) fn install(root: &Path) {
    let source = artifact("CATE_E2E_ENGINE");
    let (binary_size, digest) =
        cate_foundation::sha256_reader(fs::File::open(&source).unwrap()).unwrap();
    let version = VersionInfo::default();
    let build = BuildInfo::default();
    let manifest = EngineReleaseManifest {
        format: 1,
        build: build.id.expect("use cargo xtask test-driver"),
        version: version.product,
        compatibility: version.compatibility,
        target: build.target,
        binary_size,
        binary_sha256: cate_foundation::sha256_hex_digest(digest),
    };
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let (key, _) = cate_foundation::SigningKey::generate().unwrap();
    let signature = key
        .sign(&engine_release_signing_message(&bytes).unwrap())
        .unwrap();
    let engines = root.join("engines");
    let installed = VerifiedEngineRelease::verify(
        &bytes,
        &signature,
        key.public_key(),
        &manifest.build,
        &manifest.target,
    )
    .unwrap()
    .install(&engines, fs::File::open(source).unwrap())
    .unwrap();
    fs::write(root.join("engine-release.spki"), key.public_key()).unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let pins = DeviceEnginePins::initialize(root.join("device"), engines, manifest.target)
                .await
                .unwrap();
            let verifier = InstalledEngineVerifier::new();
            assert!(pins.select_current(&verifier, &installed).await.unwrap());
        });
}
