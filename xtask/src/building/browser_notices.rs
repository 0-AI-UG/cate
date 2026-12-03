use super::{Metadata, notices, observed_packages, sha256_hex};
use crate::{
    Result,
    desktop_bundle::servo::{
        HOST_TARGET, HostCandidate, browser_notices_header, reviewed_packages,
        verify_browser_notices,
    },
};
use cate_foundation::{macos_app_update::mach_o, sha256_hex_digest, sha256_reader};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufRead, BufReader, Seek},
    path::{Path, PathBuf},
};

pub(crate) fn emit(args: &[String]) -> Result {
    let [
        candidate_flag,
        candidate,
        artifacts_flag,
        artifacts,
        metadata_flag,
        metadata,
        binary_flag,
        binary,
    ] = args
    else {
        return Err(
            "expected --candidate <dir> --artifacts <jsonl> --metadata <json> --binary <path>"
                .into(),
        );
    };
    if [candidate_flag, artifacts_flag, metadata_flag, binary_flag]
        != ["--candidate", "--artifacts", "--metadata", "--binary"]
        || [candidate, artifacts, metadata, binary]
            .into_iter()
            .any(|path| !Path::new(path).is_absolute())
    {
        return Err("browser host notices require four explicit absolute input paths".into());
    }
    let candidate = Path::new(candidate).canonicalize()?;
    let binary = Path::new(binary).canonicalize()?;
    let lock_path = candidate.join("Cargo.lock");
    let lock = fs::read(&lock_path)?;
    let lock_digest = sha256_hex(&lock);
    let selected = HostCandidate::from_lock(&lock_digest)?;
    let metadata: Metadata = serde_json::from_reader(BufReader::new(File::open(metadata)?))?;
    let reader = BufReader::new(File::open(artifacts)?);
    let manifests = artifact_manifests(reader, &binary, &candidate, selected.feature())?;
    let observed = manifests.keys().cloned().collect();
    let packages = observed_packages(observed, metadata)?;
    for package in &packages {
        if manifests[&package.id] != package.manifest_path {
            return Err(format!("Cargo reports disagree on source for {}", package.id).into());
        }
    }
    let mut executable = File::open(&binary)?;
    let (target, _) = mach_o(&mut executable).map_err(|error| error.to_string())?;
    if target != HOST_TARGET {
        return Err("browser host executable differs from the audited native target".into());
    }
    executable.rewind()?;
    let (_, digest) = sha256_reader(executable)?;
    let host = sha256_hex_digest(digest);
    let header = browser_notices_header(HOST_TARGET, selected.build(), &lock_digest, &host);
    let text = notices::collect_browser(
        &crate::root().canonicalize()?,
        &candidate,
        &packages,
        &reviewed_packages()?,
        // Each package begins with a newline in the shared notice writer.
        header
            .strip_suffix('\n')
            .expect("notice header ends in newline")
            .to_owned(),
    )?;
    let count = verify_browser_notices(text.as_bytes(), target, selected.build(), &lock, &host)?;
    if count != packages.len() || fs::read(lock_path)? != lock {
        return Err("browser host notice inventory changed during collection".into());
    }
    print!("{text}");
    Ok(())
}

fn artifact_manifests(
    input: impl BufRead,
    binary: &Path,
    candidate: &Path,
    expected_feature: &str,
) -> Result<BTreeMap<String, PathBuf>> {
    let mut state = BTreeMap::new();
    let mut executables = BTreeMap::new();
    let mut finished = false;
    for line in input.lines() {
        let message: Value = serde_json::from_str(&line?)?;
        match message["reason"].as_str() {
            Some("compiler-artifact") if !finished => {
                let id = message["package_id"]
                    .as_str()
                    .ok_or("missing browser artifact package identity")?;
                let manifest = message["manifest_path"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .ok_or("missing browser artifact manifest path")?;
                if let Some(previous) = state.insert(id.to_owned(), manifest.clone())
                    && previous != manifest
                {
                    return Err("conflicting browser artifact manifests".into());
                }
                super::record_executable(
                    &message,
                    "bin",
                    &["cate-browser-host"],
                    &mut executables,
                )?;
                if message["target"]["name"] == "cate-browser-host"
                    && (manifest != candidate.join("crates/cate-browser/Cargo.toml")
                        || message["profile"]["opt_level"] != "0"
                        || !message["features"].as_array().is_some_and(|features| {
                            features.iter().any(|feature| feature == expected_feature)
                        }))
                {
                    return Err(
                        "Cargo did not compile the audited browser host feature and profile".into(),
                    );
                }
            }
            Some("compiler-artifact") | Some("build-finished") if finished => {
                return Err("multiple Cargo builds in browser artifact report".into());
            }
            Some("build-finished") if message["success"] == true => finished = true,
            Some("build-finished") => return Err("browser host Cargo build failed".into()),
            _ => {}
        }
    }
    let expected = executables.get("cate-browser-host");
    if !finished || expected.map(fs::canonicalize).transpose()?.as_deref() != Some(binary) {
        return Err("Cargo artifact report does not identify the selected browser host".into());
    }
    Ok(state)
}
