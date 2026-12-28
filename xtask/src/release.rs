use crate::Result;
use std::ffi::OsString;

#[cfg(target_os = "macos")]
pub(crate) mod beta;
#[cfg(target_os = "macos")]
mod candidate;
#[cfg(target_os = "macos")]
pub(crate) use candidate::{package, release_gate};

#[cfg(not(target_os = "macos"))]
pub(crate) fn package(_: &[String]) -> Result {
    Err("release candidates are implemented for macOS only".into())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn release_gate(_: &[String]) -> Result {
    Err("the release gate is implemented for macOS candidates only".into())
}

#[cfg(not(unix))]
pub(crate) fn prepare_feed(_: &[OsString]) -> Result {
    Err("native engine feed preparation is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn verify_feed(_: &[OsString]) -> Result {
    Err("native engine feed verification is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn retire_archive(_: &[OsString]) -> Result {
    Err("native engine archive retirement is not implemented on this platform".into())
}
#[cfg(not(unix))]
pub(crate) fn archive(_: &[OsString]) -> Result {
    Err("native engine archive assembly is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn verify_archive(_: &[OsString]) -> Result {
    Err("native engine archive verification is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn install_archive(_: &[OsString]) -> Result {
    Err("native engine archive installation is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn prepare(_: &[OsString]) -> Result {
    Err("native engine release preparation is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn verify(_: &[OsString]) -> Result {
    Err("native engine release verification is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn retire(_: &[OsString]) -> Result {
    Err("native engine release retirement is not implemented on this platform".into())
}

#[cfg(not(unix))]
pub(crate) fn prune(_: &[OsString]) -> Result {
    Err("native engine release pruning is not implemented on this platform".into())
}

#[cfg(unix)]
mod native {
    use super::*;
    use cate_foundation::{
        EngineInstallError, EngineReleaseIdentity, EngineRetirement, MAX_ENGINE_MANIFEST_BYTES,
        VerifiedEngineRelease, prepare_engine_release,
    };
    use cate_protocol::{BuildInfo, PROTOCOL_NAME, VersionInfo, verify_engine_metadata};
    use rustix::fs::{Mode, OFlags, open};
    use std::{
        collections::BTreeMap,
        fs::File,
        io::{self, Read, Seek},
        os::unix::ffi::OsStrExt,
        path::{Path, PathBuf},
    };
    mod engine_archive;
    pub(crate) use engine_archive::{
        assemble as archive, install as install_archive, prepare_feed, retire as retire_archive,
        verify as verify_archive, verify_feed,
    };

    fn release_flags<'a>(
        args: &'a [OsString],
        allowed: &[&str],
    ) -> Result<BTreeMap<&'a str, &'a OsString>> {
        let mut values = BTreeMap::new();
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let flag = flag.to_str().ok_or("invalid release flag")?;
            if !allowed.contains(&flag) {
                return Err("unknown release flag".into());
            }
            let value = args.next().ok_or("release flag requires a value")?;
            if values.insert(flag, value).is_some() {
                return Err("duplicate release flag".into());
            }
        }
        Ok(values)
    }

    struct Inputs {
        binary: Option<PathBuf>,
        manifest: PathBuf,
        signature: PathBuf,
        public_key: PathBuf,
        install_root: PathBuf,
        build: String,
        target: String,
    }
    impl Inputs {
        fn parse(args: &[OsString], verify_binary: bool) -> Result<Self> {
            let flags = [
                "--manifest",
                "--signature",
                "--public-key",
                "--install-root",
                "--build",
                "--target",
                "--binary",
            ];
            let values = release_flags(args, &flags)?;
            if !verify_binary && values.contains_key("--binary") {
                return Err("unknown release flag".into());
            }
            let get = |key| values.get(key).copied().ok_or("missing release flag");
            Ok(Self {
                binary: verify_binary
                    .then(|| get("--binary").map(PathBuf::from))
                    .transpose()?,
                manifest: get("--manifest")?.into(),
                signature: get("--signature")?.into(),
                public_key: get("--public-key")?.into(),
                install_root: get("--install-root")?.into(),
                build: get("--build")?
                    .to_str()
                    .ok_or("invalid selected build")?
                    .into(),
                target: get("--target")?
                    .to_str()
                    .ok_or("invalid selected target")?
                    .into(),
            })
        }

        fn release(&self) -> Result<VerifiedEngineRelease> {
            Ok(VerifiedEngineRelease::verify(
                &bytes(&self.manifest, MAX_ENGINE_MANIFEST_BYTES)?,
                &bytes(&self.signature, 64)?,
                &bytes(&self.public_key, 44)?,
                &self.build,
                &self.target,
            )?)
        }
    }
    fn regular(path: &Path) -> Result<File> {
        let file = File::from(open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        if !file.metadata()?.is_file() {
            return Err("release input must be a regular file".into());
        }
        Ok(file)
    }
    fn bytes(path: &Path, limit: usize) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        regular(path)?
            .take(limit as u64 + 1)
            .read_to_end(&mut output)?;
        if output.len() > limit {
            return Err("release input exceeds its size limit".into());
        }
        Ok(output)
    }

    pub(super) fn prepare(args: &[OsString]) -> Result {
        let values = release_flags(args, &["--binary", "--output-root", "--build", "--target"])?;
        let get = |key| values.get(key).copied().ok_or("missing release flag");
        let binary = Path::new(get("--binary")?);
        let output = Path::new(get("--output-root")?);
        let build = get("--build")?.to_str().ok_or("invalid selected build")?;
        let target = get("--target")?.to_str().ok_or("invalid selected target")?;
        if target != crate::host()? {
            return Err("prepare the engine on its native target host".into());
        }
        let expected = VersionInfo {
            build: Some(Box::new(BuildInfo {
                id: Some(build.to_owned()),
                target: target.to_owned(),
            })),
            ..VersionInfo::default()
        };
        let directory = prepare_engine_release(
            output,
            regular(binary)?,
            EngineReleaseIdentity {
                build,
                version: &expected.product,
                compatibility: expected.compatibility,
                target,
            },
            |bytes| {
                verify_engine_metadata(bytes, &expected)
                    .map(|_| ())
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            },
        )
        .map_err(|error| -> Box<dyn std::error::Error> {
            match error {
                EngineInstallError::Io(error) => Box::new(error),
                error => Box::new(error),
            }
        })?;
        println!(
            "{}",
            serde_json::json!({
                "scope": "unsignedEngineAssets", "version": expected,
                "directory": directory.to_str(),
                "directoryNative": {"encoding": "unixBytes", "bytes": directory.as_os_str().as_bytes()},
            })
        );
        Ok(())
    }
    pub(super) fn verify(args: &[OsString]) -> Result {
        let inputs = Inputs::parse(args, true)?;
        if inputs.target != crate::host()? {
            return Err("verify the engine on its native target host".into());
        }
        let release = inputs.release()?;
        let mut binary = regular(inputs.binary.as_deref().expect("verification binary"))?;
        release.verify_binary(&mut binary)?;
        binary.rewind()?;
        let installed = release.install(&inputs.install_root, &mut binary)?;
        let manifest = release.manifest();
        let expected = VersionInfo {
            product: manifest.version.clone(),
            compatibility: manifest.compatibility,
            protocol: PROTOCOL_NAME.to_owned(),
            build: Some(Box::new(BuildInfo {
                id: Some(manifest.build.clone()),
                target: manifest.target.clone(),
            })),
        };
        let version = verify_engine_metadata(&installed.version_output()?, &expected)?;
        let executable = installed.verified_executable()?;
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "verified": true, "scope": "engineBinary", "version": version,
                "binarySha256": release.manifest().binary_sha256,
                "verifiedBinary": executable.to_str(),
                "verifiedBinaryNative": {"encoding": "unixBytes", "bytes": executable.as_os_str().as_bytes()},
            }))?
        );
        Ok(())
    }

    pub(super) fn retire(args: &[OsString]) -> Result {
        let inputs = Inputs::parse(args, false)?;
        let release = inputs.release()?;
        let outcome = match release.retire(&inputs.install_root)? {
            EngineRetirement::Removed => "removed",
            EngineRetirement::AlreadyAbsent => "alreadyAbsent",
            EngineRetirement::InUse => "inUse",
        };
        println!(
            "{}",
            serde_json::json!({"build": inputs.build, "target": inputs.target, "outcome": outcome})
        );
        Ok(())
    }

    pub(super) fn prune(args: &[OsString]) -> Result {
        let mut flags = BTreeMap::new();
        let mut pins = Vec::new();
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let flag = flag.to_str().ok_or("invalid prune flag")?;
            let value = args.next().ok_or("prune flag requires a value")?;
            match flag {
                "--pin" => pins.push(value.to_str().ok_or("invalid pinned build")?.to_owned()),
                "--install-root" | "--public-key" | "--target" | "--current" | "--archive-root"
                | "--asset-root" => {
                    if flags.insert(flag, value).is_some() {
                        return Err("duplicate prune flag".into());
                    }
                }
                _ => return Err("unknown prune flag".into()),
            }
        }
        let get = |key| flags.get(key).copied().ok_or("missing prune flag");
        let root = Path::new(get("--install-root")?);
        let key = bytes(Path::new(get("--public-key")?), 44)?;
        let target = get("--target")?.to_str().ok_or("invalid selected target")?;
        let current = get("--current")?.to_str().ok_or("invalid current build")?;
        let report = match (flags.get("--archive-root"), flags.get("--asset-root")) {
            (Some(cache), catalog) => engine_archive::prune(
                root,
                Path::new(cache),
                catalog.map(Path::new),
                &key,
                target,
                current,
                &pins,
            )?,
            (None, None) => {
                cate_foundation::prune_engine_installations(root, &key, target, current, &pins)?
            }
            _ => {
                return Err("--asset-root requires --archive-root for pruning".into());
            }
        };
        println!("{}", serde_json::to_string(&report)?);
        if !report.failed.is_empty() {
            return Err("one or more engine retirements did not finish".into());
        }
        Ok(())
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn release_arguments_preserve_native_paths_and_reject_missing_or_repeated_flags() {
            use std::os::unix::ffi::OsStringExt;
            let mut args: Vec<OsString> = [
                "--binary",
                "/tmp/binary",
                "--manifest",
                "/tmp/manifest",
                "--signature",
                "/tmp/sig",
                "--public-key",
                "/tmp/key",
                "--install-root",
                "/tmp/install",
                "--build",
                "build-1",
                "--target",
                "target-1",
            ]
            .into_iter()
            .map(Into::into)
            .collect();
            let native = OsString::from_vec(b"/tmp/native-\xff".to_vec());
            args[1] = native.clone();
            assert_eq!(
                Inputs::parse(&args, true)
                    .unwrap()
                    .binary
                    .unwrap()
                    .as_os_str(),
                native
            );
            assert!(Inputs::parse(&args[..12], true).is_err());
            assert!(Inputs::parse(&args, false).is_err());
            assert!(Inputs::parse(&args[2..], false).unwrap().binary.is_none());
            args.extend([OsString::from("--build"), OsString::from("other")]);
            assert!(Inputs::parse(&args, true).is_err());
        }
    }
}
#[cfg(unix)]
pub(crate) use native::{
    archive, install_archive, prepare_feed, retire_archive, verify_archive, verify_feed,
};

#[cfg(unix)]
pub(crate) fn prepare(args: &[OsString]) -> Result {
    native::prepare(args)
}

#[cfg(unix)]
pub(crate) fn verify(args: &[OsString]) -> Result {
    native::verify(args)
}

#[cfg(unix)]
pub(crate) fn retire(args: &[OsString]) -> Result {
    native::retire(args)
}

#[cfg(unix)]
pub(crate) fn prune(args: &[OsString]) -> Result {
    native::prune(args)
}
