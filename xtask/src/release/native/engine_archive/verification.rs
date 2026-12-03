use super::{bytes, local_error, release_flags, verify_cli_version};
use crate::Result;
use cate_foundation::{
    EngineArchiveCache, EnginePruneReport, EngineRetirement, StagedEngineArchive,
    probe_trusted_version,
};
use cate_protocol::{BuildInfo, PROTOCOL_NAME, VersionInfo, verify_engine_metadata};
use std::{collections::BTreeMap, ffi::OsString, os::unix::ffi::OsStrExt, path::Path};

pub(crate) fn verify(args: &[OsString]) -> Result {
    process(args, Operation::Verify)
}

pub(crate) fn install(args: &[OsString]) -> Result {
    process(args, Operation::Install)
}

pub(crate) fn retire(args: &[OsString]) -> Result {
    process(args, Operation::Retire)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Verify,
    Install,
    Retire,
}

fn process(args: &[OsString], operation: Operation) -> Result {
    let root_flag = match operation {
        Operation::Verify => "--scratch-root",
        Operation::Install | Operation::Retire => "--install-root",
    };
    let values = release_flags(
        args,
        &[
            "--assets",
            "--public-key",
            "--asset-root",
            root_flag,
            "--build",
            "--target",
        ],
    )?;
    let inputs = ArchiveInputs::parse(&values, root_flag)?;
    let ArchiveInputs {
        build,
        target,
        root,
        ..
    } = inputs;
    if operation != Operation::Verify && matches!(build, "current" | "install.lock") {
        return Err("archive build uses a reserved installation name".into());
    }
    let staged = inputs.stage(&inputs.public_key()?)?;
    let manifest = staged.manifest();
    if operation != Operation::Retire {
        verify_native(&staged)?;
    }
    if operation != Operation::Verify {
        if operation == Operation::Retire {
            let outcome = staged.retire(root)?;
            let outcome = match outcome {
                EngineRetirement::Removed => "removed",
                EngineRetirement::AlreadyAbsent => "alreadyAbsent",
                EngineRetirement::InUse => "inUse",
            };
            println!(
                "{}",
                serde_json::json!({"scope": "retiredEngineArchive", "build": build, "target": target, "outcome": outcome})
            );
            return Ok(());
        }
        let published = staged.install(root).map_err(local_error)?;
        let directory = root.join(build);
        println!(
            "{}",
            serde_json::json!({
                "scope": "installedEngineArchive", "archive": manifest,
                "outcome": if published {"installed"} else {"reused"},
                "directory": directory.to_str(),
                "directoryNative": {"encoding": "unixBytes", "bytes": directory.as_os_str().as_bytes()},
            })
        );
        return Ok(());
    }
    println!(
        "{}",
        serde_json::json!({"verified": true, "scope": "engineArchive", "archive": manifest})
    );
    Ok(())
}
pub(super) struct ArchiveInputs<'a> {
    assets: &'a Path,
    legacy_catalog: Option<&'a Path>,
    key: &'a Path,
    root: &'a Path,
    pub(super) build: &'a str,
    pub(super) target: &'a str,
}

impl<'a> ArchiveInputs<'a> {
    pub(super) fn parse(values: &BTreeMap<&str, &'a OsString>, root_flag: &str) -> Result<Self> {
        let get = |key| {
            values
                .get(key)
                .copied()
                .ok_or("missing archive verification flag")
        };
        let build = get("--build")?.to_str().ok_or("invalid selected build")?;
        let target = get("--target")?.to_str().ok_or("invalid selected target")?;
        if target != crate::host()? {
            return Err("verify the engine archive on its native target host".into());
        }
        Ok(Self {
            assets: Path::new(get("--assets")?),
            legacy_catalog: values.get("--asset-root").copied().map(Path::new),
            key: Path::new(get("--public-key")?),
            root: Path::new(get(root_flag)?),
            build,
            target,
        })
    }

    pub(super) fn public_key(&self) -> Result<Vec<u8>> {
        bytes(self.key, 44)
    }

    pub(super) fn stage(&self, key: &[u8]) -> Result<StagedEngineArchive> {
        StagedEngineArchive::open(
            self.assets,
            self.legacy_catalog,
            self.root,
            key,
            self.build,
            self.target,
        )
        .map_err(local_error)
    }
}

pub(super) fn verify_native(staged: &StagedEngineArchive) -> Result {
    let manifest = staged.manifest();
    let version = VersionInfo {
        product: manifest.version.clone(),
        compatibility: manifest.compatibility,
        protocol: PROTOCOL_NAME.to_owned(),
        build: Some(Box::new(BuildInfo {
            id: Some(manifest.build.clone()),
            target: manifest.target.clone(),
        })),
    };
    verify_engine_metadata(&probe_trusted_version(&staged.engine())?, &version)?;
    verify_cli_version(&staged.cli(), &version)
}

pub(crate) fn prune(
    root: &Path,
    cache: &Path,
    legacy_catalog: Option<&Path>,
    key: &[u8],
    target: &str,
    current: &str,
    pins: &[String],
) -> Result<EnginePruneReport> {
    if target != crate::host()? {
        return Err("prune engine archives on their native target host".into());
    }
    Ok(
        EngineArchiveCache::new(cache.to_owned(), legacy_catalog.map(Path::to_owned))
            .prune(root, key, target, current, pins)?,
    )
}
