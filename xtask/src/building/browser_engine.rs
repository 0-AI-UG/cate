//! The pinned Chromium Embedded Framework, which only the browser host uses.
use crate::{Result, root, run};
use cate_foundation::{sha256_hex_digest, sha256_reader};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const PIN: &str = "config/browser-engine.json";
/// Written last, so a directory without it is not whole.
const CHECKED: &str = "checked";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    schema: u8,
    source: String,
    targets: BTreeMap<String, Archive>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    version: String,
    archive: String,
    bytes: u64,
    sha256: String,
}

fn pin(target: &str) -> Result<Option<(String, Archive)>> {
    let mut pin: Pin = serde_json::from_slice(&fs::read(root().join(PIN))?)?;
    if pin.schema != 1 || !pin.source.starts_with("https://") {
        return Err("invalid browser engine pin".into());
    }
    let archive = pin.targets.remove(target);
    if let Some(archive) = &archive
        && (!archive.archive.contains(&archive.version)
            || archive.archive.contains(['/', '\\'])
            || archive.sha256.len() != 64)
    {
        return Err("invalid browser engine archive pin".into());
    }
    Ok(archive.map(|archive| (pin.source, archive)))
}

#[cfg(target_os = "macos")]
pub(crate) fn pinned(target: &str) -> Result<bool> {
    Ok(pin(target)?.is_some())
}

fn stage() -> PathBuf {
    root().join("target/cef")
}

/// The checked engine of this target, or `None` before `browser-engine` ran.
pub(crate) fn directory(target: &str) -> Result<Option<PathBuf>> {
    let Some((_, archive)) = pin(target)? else {
        return Ok(None);
    };
    let directory = stage().join(&archive.archive);
    Ok(match fs::read_to_string(directory.join(CHECKED)) {
        Ok(digest) if digest == archive.sha256 => Some(directory),
        _ => None,
    })
}

/// Downloads the pinned archive, checks its size and digest, and unpacks it.
pub(crate) fn fetch(target: &str) -> Result<PathBuf> {
    if let Some(directory) = directory(target)? {
        return Ok(directory);
    }
    let (source, archive) = pin(target)?.ok_or("there is no browser engine for this target")?;
    let stage = stage();
    let incoming = stage.join(format!("incoming-{}", std::process::id()));
    fs::create_dir_all(&stage)?;
    fs::create_dir(&incoming)?;
    let fetched = unpack(&source, &archive, &incoming);
    let placed = fetched.and_then(|unpacked| {
        let directory = stage.join(&archive.archive);
        if directory.exists() {
            fs::remove_dir_all(&directory)?;
        }
        fs::write(unpacked.join(CHECKED), &archive.sha256)?;
        fs::rename(unpacked, &directory)?;
        Ok(directory)
    });
    let _ = fs::remove_dir_all(&incoming);
    placed
}

fn unpack(source: &str, archive: &Archive, incoming: &Path) -> Result<PathBuf> {
    let download = incoming.join("archive.tar.bz2");
    let address = format!("{source}{}.tar.bz2", archive.archive.replace('+', "%2B"));
    run(Command::new("/usr/bin/curl")
        .args(["--disable", "--fail", "--silent", "--show-error"])
        .args(["--proto", "=https", "--tlsv1.2", "--max-time", "1800"])
        .args(["--max-filesize", &archive.bytes.to_string()])
        .arg("--output")
        .arg(&download)
        .arg(address))?;
    check(&download, archive)?;
    let contents = incoming.join("contents");
    fs::create_dir(&contents)?;
    run(Command::new("/usr/bin/tar")
        .args(["--no-same-owner", "-xjf"])
        .arg(&download)
        .arg("-C")
        .arg(&contents))?;
    Ok(contents.join(&archive.archive))
}

fn check(download: &Path, archive: &Archive) -> Result {
    let (bytes, digest) = sha256_reader(fs::File::open(download)?)?;
    if bytes != archive.bytes || sha256_hex_digest(digest) != archive.sha256 {
        return Err("the browser engine archive differs from its pin".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_that_differs_from_its_pin_is_refused_before_it_is_unpacked() {
        let directory = cate_test_support::TestRun::new_in(&root().join("target")).unwrap();
        let download = directory.root().join("archive.tar.bz2");
        fs::write(&download, b"engine").unwrap();
        let pin = |bytes, sha256: String| Archive {
            version: "1".into(),
            archive: "engine-1".into(),
            bytes,
            sha256,
        };
        let digest = cate_foundation::sha256_hex(b"engine");
        check(&download, &pin(6, digest.clone())).unwrap();
        check(&download, &pin(7, digest)).unwrap_err();
        check(&download, &pin(6, "0".repeat(64))).unwrap_err();
    }

    #[test]
    fn the_engine_and_its_binding_have_the_same_version() {
        let (_, archive) = pin("aarch64-apple-darwin").unwrap().unwrap();
        let version = archive.version.split_once("+g").unwrap().0;
        let lock = fs::read_to_string(root().join("Cargo.lock")).unwrap();
        let (_, binding) = lock.split_once("name = \"cef\"\n").unwrap();
        let binding = binding.lines().next().unwrap();
        assert!(binding.ends_with(&format!("+{version}\"")), "{binding}");
    }
}
