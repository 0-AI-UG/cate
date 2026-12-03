use crate::{
    EngineInstallError, MAX_ENGINE_MANIFEST_BYTES, VerifiedEngineArchive,
    engine_install::valid_release_identity, verify_signature,
};
use serde::{Deserialize, Serialize};

const DOMAIN: &[u8] = b"cate-engine-feed-v1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineReleaseChannel {
    Development,
    Beta,
    Stable,
}

/// One release advertised for a particular channel and target.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EngineFeedManifest {
    pub format: u32,
    pub channel: EngineReleaseChannel,
    pub target: String,
    pub build: String,
    pub version: String,
    pub compatibility: u32,
    pub archive_manifest_sha256: String,
    pub archive_manifest_url: String,
    pub archive_signature_url: String,
    pub archive_url: String,
}

impl EngineFeedManifest {
    pub fn validate(&self) -> Result<(), EngineInstallError> {
        if self.format != 1
            || !valid_release_identity(&self.build, &self.version, self.compatibility, &self.target)
            || !crate::engine_archive::valid_sha256(&self.archive_manifest_sha256)
            || ![
                &self.archive_manifest_url,
                &self.archive_signature_url,
                &self.archive_url,
            ]
            .into_iter()
            .all(|url| https_asset_url(url))
        {
            return Err(EngineInstallError::InvalidManifest);
        }
        Ok(())
    }
}

pub fn engine_feed_signing_message(manifest: &[u8]) -> Result<Vec<u8>, EngineInstallError> {
    if manifest.is_empty() || manifest.len() > MAX_ENGINE_MANIFEST_BYTES {
        return Err(EngineInstallError::InvalidManifest);
    }
    let mut bytes = Vec::with_capacity(DOMAIN.len() + manifest.len());
    bytes.extend_from_slice(DOMAIN);
    bytes.extend_from_slice(manifest);
    Ok(bytes)
}

#[derive(Debug, Clone)]
pub struct VerifiedEngineFeed(EngineFeedManifest);

impl VerifiedEngineFeed {
    pub fn verify(
        bytes: &[u8],
        signature: &[u8],
        pinned_key: &[u8],
        channel: EngineReleaseChannel,
        target: &str,
    ) -> Result<Self, EngineInstallError> {
        let message = engine_feed_signing_message(bytes)?;
        verify_signature(pinned_key, &message, signature)
            .map_err(|_| EngineInstallError::Signature)?;
        let manifest: EngineFeedManifest =
            serde_json::from_slice(bytes).map_err(|_| EngineInstallError::InvalidManifest)?;
        manifest.validate()?;
        if manifest.channel != channel || manifest.target != target {
            return Err(EngineInstallError::FeedSelection);
        }
        Ok(Self(manifest))
    }

    pub fn manifest(&self) -> &EngineFeedManifest {
        &self.0
    }

    /// Match the feed against the exact separately signed archive manifest.
    pub fn check_archive(&self, archive: &VerifiedEngineArchive) -> Result<(), EngineInstallError> {
        let feed = &self.0;
        let metadata = archive.manifest();
        if feed.build != metadata.build
            || feed.target != metadata.target
            || feed.version != metadata.version
            || feed.compatibility != metadata.compatibility
        {
            return Err(EngineInstallError::FeedArchiveMismatch);
        }
        if feed.archive_manifest_sha256 != archive.manifest_sha256() {
            return Err(EngineInstallError::FeedArchiveMismatch);
        }
        Ok(())
    }
}

fn https_asset_url(url: &str) -> bool {
    url.len() <= 2048
        && !url.contains(|c: char| c.is_control() || c.is_whitespace() || c == '\\')
        && url.strip_prefix("https://").is_some_and(|rest| {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            !authority.is_empty() && !authority.contains('@')
        })
}
