use crate::{CLI_ARTIFACT, ENGINE_ARTIFACT, PROTOCOL_NAME, VersionInfo};
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt};

/// Status records on the machine install command's stdout.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum MachineInstallStatus {
    Upload,
    Ready { version: VersionInfo },
}

/// The selected bridge found no runtime and no installation for this build.
pub const MACHINE_ENGINE_MISSING_EXIT: u8 = 78;
/// An attach-only bridge found no runtime listening at the workspace endpoint.
pub const MACHINE_RUNTIME_MISSING_EXIT: u8 = 79;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineMetadataError {
    InvalidMetadata,
    WrongArtifact,
    UnidentifiedBuild,
    Mismatch,
}
impl fmt::Display for EngineMetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidMetadata => "invalid engine version metadata",
            Self::WrongArtifact => "version probe is not identified as a Cate engine",
            Self::UnidentifiedBuild => "engine has no identified build metadata",
            Self::Mismatch => "engine metadata disagrees with signed release",
        })
    }
}
impl Error for EngineMetadataError {}

/// Pure interpretation of a bounded, already trusted executable's probe output.
/// Expected values come from the caller's signed release, not the local client.
/// This does not verify signatures, execute code or establish wire compatibility.
pub fn verify_engine_metadata(
    bytes: &[u8],
    expected: &VersionInfo,
) -> Result<VersionInfo, EngineMetadataError> {
    verify_artifact_metadata(bytes, expected, ENGINE_ARTIFACT)
}

/// Check that a bounded probe identifies the CLI paired with this release.
pub fn cli_metadata_matches(bytes: &[u8], expected: &VersionInfo) -> bool {
    verify_artifact_metadata(bytes, expected, CLI_ARTIFACT).is_ok()
}

fn verify_artifact_metadata(
    bytes: &[u8],
    expected: &VersionInfo,
    artifact: &str,
) -> Result<VersionInfo, EngineMetadataError> {
    use EngineMetadataError as E;
    if bytes.len() > 4096 {
        return Err(E::InvalidMetadata);
    }
    let metadata: serde_json::Value = crate::decode_json(bytes).map_err(|_| E::InvalidMetadata)?;
    if metadata["artifact"].as_str() != Some(artifact) {
        return Err(E::WrongArtifact);
    }
    let actual: VersionInfo = serde_json::from_value(metadata).map_err(|_| E::InvalidMetadata)?;
    for version in [&actual, expected] {
        let build = version.build.as_ref().ok_or(E::UnidentifiedBuild)?;
        if build.id.is_none() {
            return Err(E::UnidentifiedBuild);
        }
        if !build.valid() || version.product.len() > 128 {
            return Err(E::InvalidMetadata);
        }
    }
    if actual.protocol != PROTOCOL_NAME || expected.protocol != PROTOCOL_NAME || &actual != expected
    {
        return Err(E::Mismatch);
    }
    Ok(actual)
}
