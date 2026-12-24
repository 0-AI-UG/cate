//! Installed engines for tests in which the app starts a runtime itself.

use super::artifact;
use cate_desktop::{DeviceEnginePins, InstalledEngineVerifier};
use cate_foundation::{
    EngineReleaseManifest, SigningKey, VerifiedEngineRelease, engine_release_signing_message,
};
use cate_protocol::{BuildInfo, VersionInfo};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The engines of one device, signed with the key its app gets.
pub(super) struct Engines {
    root: PathBuf,
    key: SigningKey,
}

/// Installs the engine under test as the device's current one.
pub(super) fn install(root: &Path) {
    Engines::new(root).install(&artifact("CATE_E2E_ENGINE"), |_| {});
}

impl Engines {
    pub(super) fn new(root: &Path) -> Self {
        let (key, _) = SigningKey::generate().unwrap();
        fs::write(root.join("engine-release.spki"), key.public_key()).unwrap();
        Self {
            root: root.to_owned(),
            key,
        }
    }

    /// The build new runtimes start with.
    pub(super) fn current(&self) -> String {
        let target = BuildInfo::default().target;
        let (device, engines) = (self.root.join("device"), self.root.join("engines"));
        wait(async {
            let pins = DeviceEnginePins::open(device, engines, target)
                .await
                .unwrap();
            pins.current().await.unwrap().unwrap()
        })
    }

    /// Installs `source` and makes it the current one. `change` says what of
    /// its release differs from the engine under test.
    pub(super) fn install(&self, source: &Path, change: impl FnOnce(&mut EngineReleaseManifest)) {
        let (binary_size, digest) =
            cate_foundation::sha256_reader(fs::File::open(source).unwrap()).unwrap();
        let version = VersionInfo::default();
        let build = BuildInfo::default();
        let mut manifest = EngineReleaseManifest {
            format: 1,
            build: build.id.expect("use cargo xtask test-e2e"),
            version: version.product,
            compatibility: version.compatibility,
            target: build.target,
            binary_size,
            binary_sha256: cate_foundation::sha256_hex_digest(digest),
        };
        change(&mut manifest);
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let signature = self
            .key
            .sign(&engine_release_signing_message(&bytes).unwrap())
            .unwrap();
        let engines = self.root.join("engines");
        let installed = VerifiedEngineRelease::verify(
            &bytes,
            &signature,
            self.key.public_key(),
            &manifest.build,
            &manifest.target,
        )
        .unwrap()
        .install(&engines, fs::File::open(source).unwrap())
        .unwrap();
        let device = self.root.join("device");
        wait(async {
            let pins = DeviceEnginePins::initialize(device, engines, manifest.target)
                .await
                .unwrap();
            let verifier = InstalledEngineVerifier::new();
            assert!(pins.select_current(&verifier, &installed).await.unwrap());
        });
    }
}

fn wait<T>(work: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    runtime.unwrap().block_on(work)
}
