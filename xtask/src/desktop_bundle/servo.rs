use super::{Result, macos::append, native_result};
use crate::assets::PdfAssetBundle;
use cate_foundation::{
    ConfinedDirectory, MAX_ENGINE_BINARY_BYTES,
    macos_app_update::{mach_o, regular},
    sha256_hex, sha256_hex_digest, sha256_reader,
};
use flate2::{Compression, GzBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Component, Path},
};

const SOURCE_EVIDENCE_SHA256: &str =
    "de5ef4f132ddd84a3ebe44ba79a12f4ef7416b05db55f8f083e41f446e2025b8";
const NUMBERED_SOURCE_EVIDENCE_SHA256: &str =
    "3ee521c86b82f27523d1eca51dc162407aa7510151b5f3e60242b7c8c6c3dada";
const ROUTED_SOURCE_EVIDENCE_SHA256: &str =
    "35459e2b386018c639bc77f9df66df13f959fd5b29321ca6a4caef539d6e67e8";
const HISTORY_SOURCE_EVIDENCE_SHA256: &str =
    "08004fa1a2b33598e4086f63b307050b53d22bca571324c40e5e05e8260cf308";
const TITLE_SOURCE_EVIDENCE_SHA256: &str =
    "ed3b4873c210b99677d92d5ef62823316caf5592eaa95cd7761045dfa28c3aaa";
const NATIVE_PULL_SOURCE_EVIDENCE_SHA256: &str =
    "35a4fd4c84de8b8ba6bd445c8c96af01f99e15c14987a250e0b08160ca6711ec";
const SCOPED_FAVICON_SOURCE_EVIDENCE_SHA256: &str =
    "c81aa1e0dcb4df4326a9479cacfe74f7e9574527695dfaf4ef21d42728d12674";
const EXPANDED_FAVICON_SOURCE_EVIDENCE_SHA256: &str =
    "56e22cd0b1f8ee249575267c9966d753183198351be92e1267c1cf628f4a379b";
const PUBLIC_SITES_SOURCE_EVIDENCE_SHA256: &str =
    "23ec7e9c6601f7cbe342c0983b2fc461b8483f3d88ba3e047014b4781a82e0f7";
const SOURCE_EVIDENCE_LOCK_SHA256: &str =
    "086e66ddf7d430e869fa26b612f0880890ca84bc4b5dc36bbd14d35cfde9924d";
// The reviewed host lock adds the already-locked dpi and rustls to cate-browser.
pub(crate) const HOST_LOCK_SHA256: &str =
    "620d562a3ee6ce3f3cc87e88cacfde1dc5c0457ab9950366742be48f62c40db4";
const NUMBERED_HOST_LOCK_SHA256: &str =
    "6c2b5f0fa9ab6c0a8159b3e8dbb6d8a4efe37e87ee2ff50d1f6a572942fb7fac";
const ROUTED_HOST_LOCK_SHA256: &str =
    "db204e823997761655d0257a62990405a19d4db0fdbedbfc9a91d3dcef6aa22e";
const HISTORY_HOST_LOCK_SHA256: &str =
    "75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202";
// The v4 locks with yanked registry packages repinned build current
// first-party sources with the expanded favicon Servo sources.
const HISTORICAL_CURRENT_SOURCES_HOST_LOCK_SHA256: &str =
    "7a3fdc893e6ffe0282560bf04dd06162a044ce18d9abddba9d80ab5e3ef6eee4";
const CURRENT_SOURCES_HOST_LOCK_SHA256: &str =
    "de3caddaf7709bc6cae1d11d465155eb562d68ae8c3974511c092c4783d937a8";
pub(crate) const HOST_TARGET: &str = "aarch64-apple-darwin";
pub(crate) const HOST_BUILD: &str = "servo-frame-probe";
const MAX_METADATA_BYTES: usize = 2 * 1024 * 1024;
const MAX_BROWSER_NOTICES_BYTES: usize = 8 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SOURCE_DEPTH: usize = 32;
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

#[derive(Clone, Copy)]
pub(crate) enum HostCandidate {
    FrameProbe,
    NumberedFrames,
    RoutedFrames,
    HistoryFrames,
    TitleFrames,
    NativePull,
    ScopedFavicon,
    ExpandedFavicon,
    /// Current first-party sources on Servo as it was before public websites.
    CurrentSources,
    PublicSites,
}

impl HostCandidate {
    pub(crate) fn from_lock(digest: &str) -> Result<Self> {
        match digest {
            HOST_LOCK_SHA256 => Ok(Self::FrameProbe),
            NUMBERED_HOST_LOCK_SHA256 => Ok(Self::NumberedFrames),
            ROUTED_HOST_LOCK_SHA256 => Ok(Self::RoutedFrames),
            HISTORY_HOST_LOCK_SHA256 => Ok(Self::HistoryFrames),
            CURRENT_SOURCES_HOST_LOCK_SHA256 | HISTORICAL_CURRENT_SOURCES_HOST_LOCK_SHA256 => {
                Ok(Self::CurrentSources)
            }
            _ => Err("Servo host requires an exact reviewed candidate lock".into()),
        }
    }

    pub(crate) fn build(self) -> &'static str {
        match self {
            Self::FrameProbe => HOST_BUILD,
            Self::NumberedFrames => "servo-native-surface",
            Self::RoutedFrames => "servo-page-routing",
            Self::HistoryFrames
            | Self::TitleFrames
            | Self::NativePull
            | Self::ScopedFavicon
            | Self::ExpandedFavicon
            | Self::CurrentSources
            | Self::PublicSites => "servo-main-resource-outcome",
        }
    }

    pub(crate) fn feature(self) -> &'static str {
        self.build()
    }

    fn source_evidence_sha256(self) -> &'static str {
        match self {
            Self::FrameProbe => SOURCE_EVIDENCE_SHA256,
            Self::NumberedFrames => NUMBERED_SOURCE_EVIDENCE_SHA256,
            Self::RoutedFrames => ROUTED_SOURCE_EVIDENCE_SHA256,
            Self::HistoryFrames => HISTORY_SOURCE_EVIDENCE_SHA256,
            Self::TitleFrames => TITLE_SOURCE_EVIDENCE_SHA256,
            Self::NativePull => NATIVE_PULL_SOURCE_EVIDENCE_SHA256,
            Self::ScopedFavicon => SCOPED_FAVICON_SOURCE_EVIDENCE_SHA256,
            Self::ExpandedFavicon | Self::CurrentSources => EXPANDED_FAVICON_SOURCE_EVIDENCE_SHA256,
            Self::PublicSites => PUBLIC_SITES_SOURCE_EVIDENCE_SHA256,
        }
    }

    fn from_receipt(receipt: &Receipt) -> Result<Self> {
        let locked = Self::from_lock(&receipt.candidate_lock_sha256)?;
        let candidate = match (locked, receipt.source_evidence_sha256.as_str()) {
            (Self::HistoryFrames, TITLE_SOURCE_EVIDENCE_SHA256) => Self::TitleFrames,
            (Self::HistoryFrames, NATIVE_PULL_SOURCE_EVIDENCE_SHA256) => Self::NativePull,
            (Self::HistoryFrames, SCOPED_FAVICON_SOURCE_EVIDENCE_SHA256) => Self::ScopedFavicon,
            (Self::HistoryFrames, EXPANDED_FAVICON_SOURCE_EVIDENCE_SHA256) => Self::ExpandedFavicon,
            (Self::CurrentSources, PUBLIC_SITES_SOURCE_EVIDENCE_SHA256) => Self::PublicSites,
            _ => locked,
        };
        if candidate.source_evidence_sha256() != receipt.source_evidence_sha256 {
            return Err("Servo receipt differs from the reviewed source evidence".into());
        }
        Ok(candidate)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    schema: u32,
    build: String,
    target: String,
    compatibility: u32,
    browser_protocol_version: Option<u8>,
    candidate_lock_sha256: String,
    host_sha256: String,
    source_evidence_sha256: String,
    audit_sha256: String,
    frame_proof_sha256: String,
    browser_host_notices_sha256: String,
    bounded_pdf_manifest_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BoundedPdfHostPin {
    host_sha256: String,
    asset_manifest_sha256: String,
    source_evidence_sha256: String,
    workspace_compatibility: u32,
}

const BOUNDED_PDF_HOSTS: [(PdfAssetBundle, &str); 3] = [
    (
        PdfAssetBundle::Bounded,
        include_str!("../../../config/bounded-pdf-host.json"),
    ),
    (
        PdfAssetBundle::Outline,
        include_str!("../../../config/bounded-pdf-outline-host.json"),
    ),
    (
        PdfAssetBundle::AttachmentRestricted,
        include_str!("../../../config/bounded-pdf-attachment-host.json"),
    ),
];

impl Receipt {
    fn verify_pdf_pair(
        &self,
        candidate: HostCandidate,
        development: bool,
    ) -> Result<PdfAssetBundle> {
        let mismatched = "the bounded PDF stage requires its exact reviewed host and assets";
        for (bundle, pin) in BOUNDED_PDF_HOSTS {
            let pin: BoundedPdfHostPin = serde_json::from_str(pin)?;
            if self.host_sha256 != pin.host_sha256 {
                continue;
            }
            if matches!(candidate, HostCandidate::NativePull)
                && self.bounded_pdf_manifest_sha256.as_deref()
                    == Some(pin.asset_manifest_sha256.as_str())
                && self.source_evidence_sha256 == pin.source_evidence_sha256
                && self.compatibility == pin.workspace_compatibility
                && bundle.matches_manifest(&pin.asset_manifest_sha256)?
            {
                return Ok(bundle);
            }
            return Err(mismatched.into());
        }
        if let Some(manifest) = self.bounded_pdf_manifest_sha256.as_deref() {
            if development
                && matches!(
                    candidate,
                    HostCandidate::NativePull
                        | HostCandidate::ScopedFavicon
                        | HostCandidate::ExpandedFavicon
                        | HostCandidate::CurrentSources
                        | HostCandidate::PublicSites
                )
                && self.browser_protocol_version.map_or(
                    self.compatibility == cate_protocol::COMPATIBILITY_VERSION,
                    |version| version == cate_protocol::browser_host::BOOTSTRAP_VERSION,
                )
                && PdfAssetBundle::AttachmentRestricted.matches_manifest(manifest)?
            {
                return Ok(PdfAssetBundle::AttachmentRestricted);
            }
            return Err(mismatched.into());
        }
        if self.compatibility == cate_protocol::COMPATIBILITY_VERSION
            || (development
                && self.compatibility
                    == cate_protocol::browser_host::PRE_PDF_CAPTURE_WORKSPACE_COMPATIBILITY)
        {
            return Ok(PdfAssetBundle::Stock);
        }
        Err("Servo receipt has different workspace compatibility".into())
    }
}

pub(super) struct Staged {
    pub(super) receipt: Value,
    pub(super) pdf_assets: PdfAssetBundle,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Audit {
    schema: u32,
    candidate_lock_sha256: String,
    policy_sha256: String,
    cargo_deny_version: String,
    rust_version: String,
    advisory_revision: String,
    targets: BTreeMap<String, Findings>,
}

#[derive(Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
struct Findings {
    advisories: u64,
    bans: u64,
    licenses: u64,
    sources: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FrameProof {
    schema: u32,
    host_sha256: String,
    width: u32,
    height: u32,
    left: [u8; 4],
    right: [u8; 4],
    loopback: bool,
    numbered: Option<NumberedFrameProof>,
    routed: Option<RoutedFrameProof>,
    main_resource_outcome: Option<bool>,
    page_titles: Option<bool>,
    browser_protocol_version: Option<u8>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NumberedFrameProof {
    sequences: [u64; 2],
    second_left: [u8; 4],
    second_right: [u8; 4],
    retained_first: bool,
    busy_rejected: bool,
    stale_release_rejected: bool,
    clean_exit: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RoutedFrameProof {
    sequences: [u64; 2],
    second_left: [u8; 4],
    second_right: [u8; 4],
    retained_first: bool,
    busy_rejected: bool,
    stale_release_rejected: bool,
    clean_exit: bool,
    original_authority: bool,
    routed_stylesheets: bool,
}

#[derive(Deserialize)]
struct SourceEvidence {
    schema: u32,
    lock_sha256: String,
    selected_source_verified: PackageSource,
    verified_registry_archives: Vec<PackageSource>,
    verified_patched_sources: Vec<PackageSource>,
    missing_source_notice_evidence: Vec<Value>,
}

#[derive(Deserialize)]
struct PackageSource {
    name: String,
    version: String,
    archive_sha256: String,
    source_files: Option<usize>,
    source_tree_sha256: Option<String>,
    notice_sha256: Option<String>,
    upstream_notice: Option<UpstreamNotice>,
    embedded_mpl_notice: Option<EmbeddedNotice>,
}

#[derive(Deserialize)]
struct UpstreamNotice {
    sha256: String,
    pointer_sha256: Option<String>,
    provenance_sha256: Option<String>,
}

#[derive(Deserialize)]
struct EmbeddedNotice {
    license_text_sha256: String,
}

#[derive(Deserialize)]
struct CargoLock {
    package: Vec<LockedPackage>,
}

#[derive(Deserialize)]
struct LockedPackage {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}

pub(crate) fn reviewed_packages() -> Result<BTreeSet<(String, String)>> {
    // Both locks retain the same reviewed package names and versions.
    let bytes = fs::read(crate::root().join(
        "reports/servo-embedding-probe/compatibility-syn-final-release-source-complete.json",
    ))?;
    if sha256_hex(&bytes) != SOURCE_EVIDENCE_SHA256 {
        return Err("Servo source evidence differs from the reviewed notice inputs".into());
    }
    let evidence: SourceEvidence = serde_json::from_slice(&bytes)?;
    Ok(std::iter::once(evidence.selected_source_verified)
        .chain(evidence.verified_registry_archives)
        .chain(evidence.verified_patched_sources)
        .map(|record| (record.name, record.version))
        .collect())
}

pub(crate) fn browser_notices_header(target: &str, build: &str, lock: &str, host: &str) -> String {
    format!(
        "Cate dependency notices\nScope: browser-host\nTarget: {target}\nProfile: dev\nBuild: {build}\nCargo.lock SHA-256: {lock}\nBrowser Host SHA-256: {host}\n\n"
    )
}

pub(crate) fn verify_browser_notices(
    bytes: &[u8],
    target: &str,
    build: &str,
    lock_bytes: &[u8],
    host: &str,
) -> Result<usize> {
    if bytes.len() > MAX_BROWSER_NOTICES_BYTES {
        return Err("browser host dependency notices exceed their size limit".into());
    }
    let lock_digest = sha256_hex(lock_bytes);
    let header = browser_notices_header(target, build, &lock_digest, host);
    let contents = std::str::from_utf8(bytes)?
        .strip_prefix(&header)
        .ok_or("browser host notices do not match the candidate, target and executable")?;
    let cargo_lock: CargoLock = toml::from_str(std::str::from_utf8(lock_bytes)?)?;
    let locked: BTreeSet<_> = cargo_lock
        .package
        .iter()
        .map(|package| format!("{} {}", package.name, package.version))
        .collect();
    let mut seen = BTreeSet::new();
    for section in contents.split("\n===== ") {
        let section = section.strip_prefix("===== ").unwrap_or(section);
        let (heading, terms) = section
            .split_once(" =====\n")
            .ok_or("invalid browser host dependency notice section")?;
        if !locked.contains(heading) || !seen.insert(heading) || !terms.contains("\n--- ") {
            return Err("unknown or duplicate browser package or missing notice text".into());
        }
    }
    for name in [
        format!("cate-browser {}", env!("CARGO_PKG_VERSION")),
        "dpi 0.1.2".into(),
        "rustls 0.23.46".into(),
        "servo 0.8.0".into(),
        "servo-script 0.8.0".into(),
        "mozjs_sys 153.6.0-1".into(),
    ] {
        if !seen.contains(name.as_str()) {
            return Err(format!("browser host dependency notices omit {name}").into());
        }
    }
    Ok(seen.len())
}

pub(super) fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn read_pinned(
    stage: &ConfinedDirectory,
    path: &Path,
    max_bytes: usize,
    expected: &str,
) -> Result<Vec<u8>> {
    let bytes = stage.read_unaliased(path, max_bytes)?;
    if sha256_hex(&bytes) != expected {
        return Err(format!("Servo stage member digest mismatch: {}", path.display()).into());
    }
    Ok(bytes)
}

fn verify_audit(bytes: &[u8], lock: &str) -> Result {
    let audit: Audit = serde_json::from_slice(bytes)?;
    let tools = crate::json_file("config/tools.json")?;
    let release = crate::json_file("config/release.json")?;
    let mut targets = BTreeSet::new();
    for group in ["desktop_targets", "engine_targets", "mobile_targets"] {
        for target in release[group].as_array().ok_or("missing release targets")? {
            targets.insert(target.as_str().ok_or("invalid release target")?);
        }
    }
    let policy = fs::read(crate::root().join("deny.toml"))?;
    if audit.schema != 1
        || audit.candidate_lock_sha256 != lock
        || audit.policy_sha256 != sha256_hex(&policy)
        || tools["cargo_deny"].as_str() != Some(&audit.cargo_deny_version)
        || tools["rust"].as_str() != Some(&audit.rust_version)
        || tools["advisory_db"]["revision"].as_str() != Some(&audit.advisory_revision)
        || audit
            .targets
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
            != targets
        || audit
            .targets
            .values()
            .any(|findings| *findings != Findings::default())
    {
        return Err(
            "Servo dependency audit differs from the pinned release policy or has findings".into(),
        );
    }
    Ok(())
}

fn verify_frame(bytes: &[u8], host: &str, candidate: HostCandidate) -> Result<Option<u8>> {
    let frame: FrameProof = serde_json::from_slice(bytes)?;
    let exact_mode = match (candidate, frame.numbered, frame.routed) {
        (HostCandidate::FrameProbe, None, None) => frame.schema == 1,
        (HostCandidate::NumberedFrames, Some(numbered), None) => {
            frame.schema == 2
                && numbered.sequences == [1, 2]
                && numbered.second_left == frame.right
                && numbered.second_right == frame.left
                && numbered.retained_first
                && numbered.busy_rejected
                && numbered.stale_release_rejected
                && numbered.clean_exit
        }
        (
            HostCandidate::RoutedFrames
            | HostCandidate::HistoryFrames
            | HostCandidate::TitleFrames
            | HostCandidate::NativePull
            | HostCandidate::ScopedFavicon
            | HostCandidate::ExpandedFavicon
            | HostCandidate::CurrentSources
            | HostCandidate::PublicSites,
            None,
            Some(routed),
        ) => {
            frame.schema
                == match candidate {
                    HostCandidate::TitleFrames
                    | HostCandidate::NativePull
                    | HostCandidate::ScopedFavicon
                    | HostCandidate::ExpandedFavicon
                    | HostCandidate::CurrentSources
                    | HostCandidate::PublicSites => 5,
                    HostCandidate::HistoryFrames => 4,
                    _ => 3,
                }
                && routed.sequences == [1, 2]
                && routed.second_left == frame.right
                && routed.second_right == frame.left
                && routed.retained_first
                && routed.busy_rejected
                && routed.stale_release_rejected
                && routed.clean_exit
                && routed.original_authority
                && routed.routed_stylesheets
        }
        _ => false,
    };
    // The frame probe uses the exact colors in cate-browser/src/servo/frame/loopback_page.rs.
    let supports_outcome = matches!(
        candidate,
        HostCandidate::HistoryFrames
            | HostCandidate::TitleFrames
            | HostCandidate::NativePull
            | HostCandidate::ScopedFavicon
            | HostCandidate::ExpandedFavicon
            | HostCandidate::CurrentSources
            | HostCandidate::PublicSites
    );
    let supports_titles = matches!(
        candidate,
        HostCandidate::TitleFrames
            | HostCandidate::NativePull
            | HostCandidate::ScopedFavicon
            | HostCandidate::ExpandedFavicon
            | HostCandidate::CurrentSources
            | HostCandidate::PublicSites
    );
    if !exact_mode
        || frame.main_resource_outcome != supports_outcome.then_some(true)
        || frame.page_titles != supports_titles.then_some(true)
        || frame.host_sha256 != host
        || (frame.width, frame.height) != (64, 64)
        || frame.left != [29, 103, 187, 255]
        || frame.right != [241, 169, 43, 255]
        || !frame.loopback
    {
        return Err(
            "Servo native frame proof differs from the selected browser host or loopback fixture"
                .into(),
        );
    }
    Ok(frame.browser_protocol_version)
}

fn checked_package(
    record: &PackageSource,
    lock: &BTreeMap<(&str, &str), &LockedPackage>,
    patched: bool,
) -> Result<String> {
    let safe = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".+-_".contains(&byte))
    };
    let package = lock
        .get(&(record.name.as_str(), record.version.as_str()))
        .ok_or("Servo source package is absent from the candidate lock")?;
    if !safe(&record.name)
        || !safe(&record.version)
        || !valid_digest(&record.archive_sha256)
        || if patched {
            package.source.is_some()
                || record.source_files.is_none()
                || record
                    .source_tree_sha256
                    .as_deref()
                    .is_none_or(|digest| !valid_digest(digest))
        } else {
            package.source.as_deref() != Some(REGISTRY)
                || package.checksum.as_deref() != Some(record.archive_sha256.as_str())
                || record.source_files.is_some()
                || record.source_tree_sha256.is_some()
        }
    {
        return Err("Servo source package differs from the audited lock".into());
    }
    Ok(format!("{}-{}", record.name, record.version))
}

fn append_tree(
    stage: &ConfinedDirectory,
    directory: &Path,
    entries: &mut BTreeMap<String, String>,
    relative: &Path,
    max_files: usize,
    tar: &mut tar::Builder<impl Write>,
) -> Result {
    if relative.components().count() > MAX_SOURCE_DEPTH {
        return Err("Servo patched source directory exceeds its depth limit".into());
    }
    let mut children = fs::read_dir(directory.join(relative))?
        .take(max_files.saturating_add(1))
        .collect::<io::Result<Vec<_>>>()?;
    if children.len() > max_files {
        return Err("Servo patched source directory has more entries than the audit".into());
    }
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        let nested = relative.join(child.file_name());
        let kind = child.file_type()?;
        if kind.is_dir() {
            append_tree(stage, directory, entries, &nested, max_files, tar)?;
        } else if kind.is_file() {
            let name = nested
                .to_str()
                .filter(|name| name.is_ascii() && !name.contains('\\'))
                .ok_or("invalid Servo patched source file name")?;
            if entries.len() >= max_files {
                return Err("Servo patched source directory has more files than the audit".into());
            }
            // The input paths are confined by the package directory checked by the caller.
            let bytes = stage.read_unaliased(&nested, MAX_SOURCE_BYTES)?;
            entries.insert(name.to_owned(), sha256_hex(&bytes));
            let package = directory
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("invalid Servo patched source package directory")?;
            append(tar, &format!("patched-sources/{package}/{name}"), &bytes)?;
        } else {
            return Err("Servo patched source member is not a regular file or directory".into());
        }
    }
    Ok(())
}

fn write_sources(
    stage: &ConfinedDirectory,
    stage_dir: &Path,
    evidence: &SourceEvidence,
    lock: &CargoLock,
    destination: &Path,
) -> Result<(usize, usize)> {
    let packages: BTreeMap<_, _> = lock
        .package
        .iter()
        .map(|record| ((record.name.as_str(), record.version.as_str()), record))
        .collect();
    if packages.len() != lock.package.len()
        || evidence.schema != 4
        || (
            evidence.selected_source_verified.name.as_str(),
            evidence.selected_source_verified.version.as_str(),
        ) != ("servo", "0.8.0")
        || !evidence.missing_source_notice_evidence.is_empty()
    {
        return Err("incomplete or ambiguous Servo covered source inventory".into());
    }
    let archive = File::create_new(destination.join("Corresponding-Sources.tar.gz"))?;
    let mut tar = tar::Builder::new(
        GzBuilder::new()
            .mtime(0)
            .operating_system(255)
            .write(archive, Compression::fast()),
    );
    let mut seen = BTreeSet::new();
    let mut notices = BTreeSet::new();
    let selected = &evidence.selected_source_verified;
    for (patched, record) in std::iter::once((selected.source_tree_sha256.is_some(), selected))
        .chain(
            evidence
                .verified_registry_archives
                .iter()
                .map(|record| (false, record)),
        )
        .chain(
            evidence
                .verified_patched_sources
                .iter()
                .map(|record| (true, record)),
        )
    {
        let package = checked_package(record, &packages, patched)?;
        if !seen.insert(package.clone()) {
            return Err("duplicate package in Servo source evidence".into());
        }
        let archive = format!("registry/{package}.crate");
        let bytes = read_pinned(
            stage,
            Path::new(&archive),
            MAX_ARCHIVE_BYTES,
            &record.archive_sha256,
        )?;
        append(&mut tar, &archive, &bytes)?;
        drop(bytes);
        if let (Some(files), Some(expected)) = (record.source_files, &record.source_tree_sha256) {
            let relative = Path::new("patched-sources").join(&package);
            let directory = stage_dir.join(&relative);
            if !fs::symlink_metadata(&directory)?.file_type().is_dir()
                || !fs::symlink_metadata(stage_dir.join("patched-sources"))?
                    .file_type()
                    .is_dir()
            {
                return Err("Servo patched source package directory is aliased".into());
            }
            let read_tree = ConfinedDirectory::open(&directory)?;
            let mut entries = BTreeMap::new();
            append_tree(
                &read_tree,
                &directory,
                &mut entries,
                Path::new(""),
                files,
                &mut tar,
            )?;
            if entries.len() != files || sha256_hex(&serde_json::to_vec(&entries)?) != *expected {
                return Err(
                    format!("Servo patched source tree differs from audit: {package}").into(),
                );
            }
        }
        notices.extend(record.notice_sha256.as_deref());
        if let Some(notice) = &record.upstream_notice {
            notices.insert(&notice.sha256);
            notices.extend(notice.pointer_sha256.as_deref());
            notices.extend(notice.provenance_sha256.as_deref());
        }
        if let Some(notice) = &record.embedded_mpl_notice {
            notices.insert(&notice.license_text_sha256);
        }
    }
    tar.into_inner()?.finish()?.sync_all()?;
    let notice_dir = destination.join("notices");
    fs::create_dir(&notice_dir)?;
    for expected in &notices {
        if !valid_digest(expected) {
            return Err("invalid upstream notice digest in Servo source evidence".into());
        }
        let relative = Path::new("notices").join(*expected);
        let bytes = read_pinned(stage, &relative, MAX_METADATA_BYTES, expected)?;
        write_file(&destination.join(relative), &bytes)?;
    }
    File::open(notice_dir)?.sync_all()?;
    Ok((seen.len(), notices.len()))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

pub(super) fn stage(
    input: &Path,
    expected_receipt: &str,
    build: &str,
    target: &str,
    macos: &Path,
    resources: &Path,
) -> Result<Staged> {
    stage_with_mode(
        input,
        expected_receipt,
        build,
        target,
        macos,
        resources,
        false,
    )
}

fn stage_with_mode(
    input: &Path,
    expected_receipt: &str,
    build: &str,
    target: &str,
    macos: &Path,
    resources: &Path,
    development: bool,
) -> Result<Staged> {
    if !input.is_absolute()
        || input.components().any(|part| part == Component::ParentDir)
        || !fs::symlink_metadata(input)?.file_type().is_dir()
    {
        return Err("Servo stage must be an explicit absolute directory".into());
    }
    let stage_dir = input.canonicalize()?;
    let source = ConfinedDirectory::open(&stage_dir)?;
    let receipt = read_pinned(
        &source,
        Path::new("release.json"),
        MAX_METADATA_BYTES,
        expected_receipt,
    )?;
    let receipt_data: Receipt = serde_json::from_slice(&receipt)?;
    let candidate = HostCandidate::from_receipt(&receipt_data)?;
    let evidence_digest = candidate.source_evidence_sha256();
    if receipt_data.schema != 1
        || receipt_data.build != build
        || receipt_data.target != target
        || build != candidate.build()
        || target != HOST_TARGET
    {
        return Err("Servo receipt differs from the reviewed sources or the desktop build".into());
    }
    let pdf_assets = receipt_data.verify_pdf_pair(candidate, development)?;
    let evidence = read_pinned(
        &source,
        Path::new("source-evidence.json"),
        MAX_METADATA_BYTES,
        evidence_digest,
    )?;
    let evidence_data: SourceEvidence = serde_json::from_slice(&evidence)?;
    if evidence_data.lock_sha256 != SOURCE_EVIDENCE_LOCK_SHA256 {
        return Err("Servo source evidence does not match the reviewed source lock".into());
    }
    let lock = read_pinned(
        &source,
        Path::new("Cargo.lock"),
        MAX_METADATA_BYTES,
        &receipt_data.candidate_lock_sha256,
    )?;
    let audit = read_pinned(
        &source,
        Path::new("audit.json"),
        MAX_METADATA_BYTES,
        &receipt_data.audit_sha256,
    )?;
    verify_audit(&audit, &receipt_data.candidate_lock_sha256)?;
    let frame = read_pinned(
        &source,
        Path::new("frame-proof.json"),
        MAX_METADATA_BYTES,
        &receipt_data.frame_proof_sha256,
    )?;
    if verify_frame(&frame, &receipt_data.host_sha256, candidate)?
        != receipt_data.browser_protocol_version
    {
        return Err("Servo receipt and frame proof disagree on the Browser control version".into());
    }
    let browser_notices = read_pinned(
        &source,
        Path::new("browser-host-notices.txt"),
        MAX_BROWSER_NOTICES_BYTES,
        &receipt_data.browser_host_notices_sha256,
    )?;
    let observed_packages = verify_browser_notices(
        &browser_notices,
        target,
        build,
        &lock,
        &receipt_data.host_sha256,
    )?;

    let browser = Path::new("cate-browser-host");
    let mut binary = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(macos.join(browser))?;
    let copied = io::copy(
        &mut native_result(regular(&stage_dir.join(browser)))?.take(MAX_ENGINE_BINARY_BYTES + 1),
        &mut binary,
    )?;
    if !(32..=MAX_ENGINE_BINARY_BYTES).contains(&copied) {
        return Err("Servo browser host is truncated or exceeds its size limit".into());
    }
    binary.rewind()?;
    let (actual, _) = native_result(mach_o(&mut binary))?;
    binary.rewind()?;
    let (_, digest) = sha256_reader(&mut binary)?;
    if actual != target || sha256_hex_digest(digest) != receipt_data.host_sha256 {
        return Err("Servo browser host differs from the audited native application target".into());
    }
    binary.set_permissions(fs::Permissions::from_mode(0o755))?;
    binary.sync_all()?;

    let destination = resources.join("servo");
    fs::create_dir(&destination)?;
    let cargo_lock = toml::from_str(std::str::from_utf8(&lock)?)?;
    let (packages, upstream_notices) = write_sources(
        &source,
        &stage_dir,
        &evidence_data,
        &cargo_lock,
        &destination,
    )?;
    let (_, covered_sources_digest) = sha256_reader(File::open(
        destination.join("Corresponding-Sources.tar.gz"),
    )?)?;
    let terms = b"Servo 0.8.0 and its reviewed dependencies\n\nCorresponding-Sources.tar.gz contains the exact upstream .crate archives and applied patched source trees. Packaged notices remain in those sources. See source-evidence.json for each package's notice files, license identity, provenance, and the standalone notice digests in notices/. The browser-host-notices.txt file records the notices of the packages observed in the browser host build. The current release policy results are recorded in audit.json.\n";
    for (name, bytes) in [
        ("SOURCE.txt", terms.as_slice()),
        ("source-evidence.json", evidence.as_slice()),
        ("Cargo.lock", lock.as_slice()),
        ("release.json", receipt.as_slice()),
        ("audit.json", audit.as_slice()),
        ("frame-proof.json", frame.as_slice()),
        ("browser-host-notices.txt", browser_notices.as_slice()),
    ] {
        write_file(&destination.join(name), bytes)?;
    }
    File::open(destination)?.sync_all()?;
    let receipt = json!({
        "preSignBrowserHostSha256": receipt_data.host_sha256,
        "candidateLockSha256": receipt_data.candidate_lock_sha256,
        "correspondingSourcesSha256": sha256_hex_digest(covered_sources_digest),
        "sourcePackages": packages,
        "observedNoticePackages": observed_packages,
        "browserHostNoticesSha256": receipt_data.browser_host_notices_sha256,
        "upstreamNotices": upstream_notices,
    });
    Ok(Staged {
        receipt,
        pdf_assets,
    })
}

pub(crate) fn stage_development(
    input: &Path,
    macos: &Path,
    resources: &Path,
) -> Result<PdfAssetBundle> {
    let source = ConfinedDirectory::open(input)?;
    let receipt = source.read_unaliased(Path::new("release.json"), MAX_METADATA_BYTES)?;
    let parsed: Receipt = serde_json::from_slice(&receipt)?;
    if parsed.browser_protocol_version != Some(cate_protocol::browser_host::BOOTSTRAP_VERSION) {
        return Err(
            "the native development host uses a different private Browser control version".into(),
        );
    }
    let candidate = HostCandidate::from_receipt(&parsed)?;
    if !matches!(
        candidate,
        HostCandidate::RoutedFrames
            | HostCandidate::HistoryFrames
            | HostCandidate::TitleFrames
            | HostCandidate::NativePull
            | HostCandidate::ScopedFavicon
            | HostCandidate::ExpandedFavicon
            | HostCandidate::CurrentSources
            | HostCandidate::PublicSites
    ) {
        return Err("native development requires an audited routed Servo host".into());
    }
    let staged = stage_with_mode(
        input,
        &sha256_hex(&receipt),
        candidate.build(),
        HOST_TARGET,
        macos,
        resources,
        true,
    )?;
    Ok(staged.pdf_assets)
}

pub(crate) fn installed_pdf_assets(input: &Path, development: bool) -> Result<PdfAssetBundle> {
    let source = ConfinedDirectory::open(input)?;
    let receipt = source.read_unaliased(Path::new("release.json"), MAX_METADATA_BYTES)?;
    let receipt: Receipt = serde_json::from_slice(&receipt)?;
    let candidate = HostCandidate::from_receipt(&receipt)?;
    receipt.verify_pdf_pair(candidate, development)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use flate2::read::GzDecoder;

    #[test]
    fn release_accepts_only_exact_bounded_pdf_pairs_at_their_recorded_workspace_versions() {
        let pins = BOUNDED_PDF_HOSTS.map(|(bundle, pin)| {
            (
                bundle,
                serde_json::from_str::<BoundedPdfHostPin>(pin).unwrap(),
            )
        });
        for (bundle, pin) in &pins {
            let mut receipt = pdf_receipt(pin);
            let candidate = HostCandidate::from_receipt(&receipt).unwrap();
            for development in [false, true] {
                assert_eq!(
                    receipt.verify_pdf_pair(candidate, development).unwrap(),
                    *bundle
                );
            }
            assert!(
                receipt
                    .verify_pdf_pair(HostCandidate::TitleFrames, false)
                    .is_err()
            );
            receipt.compatibility = pin.workspace_compatibility - 1;
            assert!(receipt.verify_pdf_pair(candidate, false).is_err());
            receipt.compatibility = pin.workspace_compatibility;
            for (other_bundle, other) in &pins {
                if other_bundle != bundle {
                    receipt.bounded_pdf_manifest_sha256 = Some(other.asset_manifest_sha256.clone());
                    assert!(receipt.verify_pdf_pair(candidate, false).is_err());
                }
            }
            receipt.bounded_pdf_manifest_sha256 = None;
            assert!(receipt.verify_pdf_pair(candidate, true).is_err());
            receipt.bounded_pdf_manifest_sha256 = Some(pin.asset_manifest_sha256.clone());
            receipt.source_evidence_sha256 = "0".repeat(64);
            assert!(receipt.verify_pdf_pair(candidate, false).is_err());
            receipt.source_evidence_sha256 = pin.source_evidence_sha256.clone();
            receipt.host_sha256 = "0".repeat(64);
            assert!(receipt.verify_pdf_pair(candidate, false).is_err());
        }
    }

    fn pdf_receipt(pin: &BoundedPdfHostPin) -> Receipt {
        Receipt {
            schema: 1,
            build: HostCandidate::NativePull.build().into(),
            target: HOST_TARGET.into(),
            compatibility: pin.workspace_compatibility,
            browser_protocol_version: None,
            candidate_lock_sha256: HISTORY_HOST_LOCK_SHA256.into(),
            host_sha256: pin.host_sha256.clone(),
            source_evidence_sha256: pin.source_evidence_sha256.clone(),
            audit_sha256: String::new(),
            frame_proof_sha256: String::new(),
            browser_host_notices_sha256: String::new(),
            bounded_pdf_manifest_sha256: Some(pin.asset_manifest_sha256.clone()),
        }
    }

    #[test]
    fn fresh_native_pull_host_accepts_the_exact_attachment_bundle_in_development() {
        let pin = serde_json::from_str(BOUNDED_PDF_HOSTS[2].1).unwrap();
        let mut receipt = pdf_receipt(&pin);
        receipt.host_sha256 = "0".repeat(64);
        receipt.compatibility = cate_protocol::COMPATIBILITY_VERSION;
        let candidate = HostCandidate::from_receipt(&receipt).unwrap();
        assert_eq!(
            receipt.verify_pdf_pair(candidate, true).unwrap(),
            PdfAssetBundle::AttachmentRestricted
        );
        assert!(receipt.verify_pdf_pair(candidate, false).is_err());
        assert!(
            receipt
                .verify_pdf_pair(HostCandidate::TitleFrames, true)
                .is_err()
        );

        receipt.compatibility -= 1;
        assert!(receipt.verify_pdf_pair(candidate, true).is_err());
        receipt.browser_protocol_version = Some(cate_protocol::browser_host::BOOTSTRAP_VERSION);
        assert_eq!(
            receipt.verify_pdf_pair(candidate, true).unwrap(),
            PdfAssetBundle::AttachmentRestricted
        );
        assert!(receipt.verify_pdf_pair(candidate, false).is_err());
        receipt.compatibility += 2;
        assert_eq!(
            receipt.verify_pdf_pair(candidate, true).unwrap(),
            PdfAssetBundle::AttachmentRestricted
        );
        receipt.compatibility = cate_protocol::COMPATIBILITY_VERSION;
        receipt.browser_protocol_version = Some(cate_protocol::browser_host::BOOTSTRAP_VERSION + 1);
        assert!(receipt.verify_pdf_pair(candidate, true).is_err());
        receipt.browser_protocol_version = Some(cate_protocol::browser_host::BOOTSTRAP_VERSION);
        receipt.bounded_pdf_manifest_sha256 = Some("0".repeat(64));
        assert!(receipt.verify_pdf_pair(candidate, true).is_err());
    }

    #[test]
    fn stock_pdf_preserves_the_routed_host_workspace_version_gate() {
        let pin = serde_json::from_str(BOUNDED_PDF_HOSTS[0].1).unwrap();
        let mut receipt = pdf_receipt(&pin);
        receipt.host_sha256 = "0".repeat(64);
        receipt.bounded_pdf_manifest_sha256 = None;
        let candidate = HostCandidate::from_receipt(&receipt).unwrap();
        receipt.compatibility =
            cate_protocol::browser_host::PRE_PDF_CAPTURE_WORKSPACE_COMPATIBILITY;
        assert_eq!(
            receipt.verify_pdf_pair(candidate, true).unwrap(),
            PdfAssetBundle::Stock
        );
        assert!(receipt.verify_pdf_pair(candidate, false).is_err());
        receipt.compatibility = cate_protocol::COMPATIBILITY_VERSION;
        assert_eq!(
            receipt.verify_pdf_pair(candidate, false).unwrap(),
            PdfAssetBundle::Stock
        );
    }

    #[test]
    fn servo_frame_must_be_the_exact_native_loopback_render() {
        let mut frame = json!({
            "schema": 1, "hostSha256": "reviewed host",
            "width": 64, "height": 64, "loopback": true,
            "left": [29, 103, 187, 255], "right": [241, 169, 43, 255],
        });
        let encode = |frame: &Value| serde_json::to_vec(frame).unwrap();
        assert!(verify_frame(&encode(&frame), "reviewed host", HostCandidate::FrameProbe).is_ok());
        assert!(
            verify_frame(&encode(&frame), "different host", HostCandidate::FrameProbe).is_err()
        );
        assert!(
            verify_frame(
                &encode(&frame),
                "reviewed host",
                HostCandidate::NumberedFrames
            )
            .is_err()
        );
        frame["right"][2] = json!(42);
        assert!(verify_frame(&encode(&frame), "reviewed host", HostCandidate::FrameProbe).is_err());
    }

    #[test]
    fn numbered_servo_frames_require_backpressure_and_retained_pixels() {
        let mut frame = json!({
            "schema": 2, "hostSha256": "reviewed host",
            "width": 64, "height": 64, "loopback": true,
            "left": [29, 103, 187, 255], "right": [241, 169, 43, 255],
            "numbered": {
                "sequences": [1, 2], "secondLeft": [241, 169, 43, 255],
                "secondRight": [29, 103, 187, 255], "retainedFirst": true,
                "busyRejected": true, "staleReleaseRejected": true, "cleanExit": true,
            }
        });
        let check = |frame: &Value| {
            verify_frame(
                &serde_json::to_vec(frame).unwrap(),
                "reviewed host",
                HostCandidate::NumberedFrames,
            )
        };
        assert!(check(&frame).is_ok());
        frame["numbered"]["retainedFirst"] = json!(false);
        assert!(check(&frame).is_err());
    }

    #[test]
    fn routed_servo_frames_require_original_authority_and_stylesheet_witness() {
        let mut frame = json!({
            "schema": 3, "hostSha256": "routed host", "width": 64, "height": 64,
            "left": [29, 103, 187, 255], "right": [241, 169, 43, 255], "loopback": true,
            "routed": {
                "sequences": [1, 2], "secondLeft": [241, 169, 43, 255],
                "secondRight": [29, 103, 187, 255], "retainedFirst": true,
                "busyRejected": true, "staleReleaseRejected": true, "cleanExit": true,
                "originalAuthority": true, "routedStylesheets": true,
            },
        });
        let host = "routed host";
        let bytes = serde_json::to_vec(&frame).unwrap();
        verify_frame(&bytes, host, HostCandidate::RoutedFrames).unwrap();
        assert!(verify_frame(&bytes, host, HostCandidate::NumberedFrames).is_err());
        assert!(verify_frame(&bytes, host, HostCandidate::HistoryFrames).is_err());
        let mut history = frame.clone();
        history["schema"] = json!(4);
        history["mainResourceOutcome"] = json!(true);
        let bytes = serde_json::to_vec(&history).unwrap();
        assert!(verify_frame(&bytes, host, HostCandidate::HistoryFrames).is_ok());
        assert!(verify_frame(&bytes, host, HostCandidate::RoutedFrames).is_err());
        assert!(verify_frame(&bytes, host, HostCandidate::TitleFrames).is_err());
        history["schema"] = json!(5);
        assert!(
            verify_frame(
                &serde_json::to_vec(&history).unwrap(),
                host,
                HostCandidate::TitleFrames
            )
            .is_err()
        );
        history["pageTitles"] = json!(true);
        let bytes = serde_json::to_vec(&history).unwrap();
        assert!(verify_frame(&bytes, host, HostCandidate::TitleFrames).is_ok());
        assert_eq!(
            verify_frame(&bytes, host, HostCandidate::NativePull).unwrap(),
            None
        );
        assert!(verify_frame(&bytes, host, HostCandidate::HistoryFrames).is_err());
        let version = cate_protocol::browser_host::BOOTSTRAP_VERSION;
        history["browserProtocolVersion"] = json!(version);
        assert_eq!(
            verify_frame(
                &serde_json::to_vec(&history).unwrap(),
                host,
                HostCandidate::NativePull
            )
            .unwrap(),
            Some(version)
        );
        frame["routed"]["routedStylesheets"] = json!(false);
        assert!(
            verify_frame(
                &serde_json::to_vec(&frame).unwrap(),
                host,
                HostCandidate::RoutedFrames
            )
            .is_err()
        );
    }

    #[test]
    fn native_pull_requires_its_reviewed_source_digest_and_exact_lock() {
        let mut receipt: Receipt = serde_json::from_value(json!({
            "schema": 1, "build": "servo-main-resource-outcome", "target": HOST_TARGET,
            "compatibility": cate_protocol::COMPATIBILITY_VERSION,
            "candidateLockSha256": HISTORY_HOST_LOCK_SHA256,
            "sourceEvidenceSha256": NATIVE_PULL_SOURCE_EVIDENCE_SHA256,
            "hostSha256": "", "auditSha256": "", "frameProofSha256": "",
            "browserHostNoticesSha256": "",
        }))
        .unwrap();
        assert!(matches!(
            HostCandidate::from_receipt(&receipt).unwrap(),
            HostCandidate::NativePull
        ));
        receipt.candidate_lock_sha256 = ROUTED_HOST_LOCK_SHA256.into();
        assert!(HostCandidate::from_receipt(&receipt).is_err());
        receipt.candidate_lock_sha256 = HISTORY_HOST_LOCK_SHA256.into();
        receipt.source_evidence_sha256 = TITLE_SOURCE_EVIDENCE_SHA256.into();
        assert!(matches!(
            HostCandidate::from_receipt(&receipt).unwrap(),
            HostCandidate::TitleFrames
        ));
        receipt.source_evidence_sha256 = "0".repeat(64);
        assert!(HostCandidate::from_receipt(&receipt).is_err());
    }

    #[test]
    #[ignore = "requires CATE_SERVO_STAGE_UNDER_TEST naming a staged current-source host"]
    fn native_development_admits_a_staged_current_source_host() {
        let stage =
            std::path::PathBuf::from(std::env::var_os("CATE_SERVO_STAGE_UNDER_TEST").unwrap());
        let run = TestRun::new().unwrap();
        let (macos, resources) = (run.root().join("MacOS"), run.root().join("Resources"));
        fs::create_dir(&macos).unwrap();
        fs::create_dir(&resources).unwrap();
        let receipt: Receipt =
            serde_json::from_slice(&fs::read(stage.join("release.json")).unwrap()).unwrap();
        assert!(matches!(
            HostCandidate::from_receipt(&receipt).unwrap(),
            HostCandidate::CurrentSources
        ));
        assert_eq!(
            stage_development(&stage, &macos, &resources).unwrap(),
            PdfAssetBundle::AttachmentRestricted
        );
        assert!(macos.join("cate-browser-host").is_file());
        assert!(
            resources
                .join("servo/Corresponding-Sources.tar.gz")
                .is_file()
        );
    }

    #[test]
    fn repinned_lock_admits_only_the_current_source_expanded_favicon_host() {
        let mut receipt: Receipt = serde_json::from_value(json!({
            "schema": 1, "build": "servo-main-resource-outcome", "target": HOST_TARGET,
            "compatibility": cate_protocol::COMPATIBILITY_VERSION,
            "candidateLockSha256": CURRENT_SOURCES_HOST_LOCK_SHA256,
            "sourceEvidenceSha256": EXPANDED_FAVICON_SOURCE_EVIDENCE_SHA256,
            "hostSha256": "", "auditSha256": "", "frameProofSha256": "",
            "browserHostNoticesSha256": "",
        }))
        .unwrap();
        for lock in [
            CURRENT_SOURCES_HOST_LOCK_SHA256,
            HISTORICAL_CURRENT_SOURCES_HOST_LOCK_SHA256,
        ] {
            receipt.candidate_lock_sha256 = lock.into();
            let candidate = HostCandidate::from_receipt(&receipt).unwrap();
            assert!(matches!(candidate, HostCandidate::CurrentSources));
            assert_eq!(candidate.build(), "servo-main-resource-outcome");
        }
        for evidence in [
            NATIVE_PULL_SOURCE_EVIDENCE_SHA256,
            SCOPED_FAVICON_SOURCE_EVIDENCE_SHA256,
            TITLE_SOURCE_EVIDENCE_SHA256,
        ] {
            receipt.source_evidence_sha256 = evidence.into();
            assert!(HostCandidate::from_receipt(&receipt).is_err());
        }
    }

    #[test]
    fn servo_audit_requires_all_targets_and_zero_findings_against_the_pinned_policy() {
        let tools = crate::json_file("config/tools.json").unwrap();
        let release = crate::json_file("config/release.json").unwrap();
        let targets: BTreeMap<_, _> = ["desktop_targets", "engine_targets", "mobile_targets"]
            .into_iter()
            .flat_map(|group| release[group].as_array().unwrap())
            .map(|target| {
                (
                    target.as_str().unwrap(),
                    json!({"advisories":0,"bans":0,"licenses":0,"sources":0}),
                )
            })
            .collect();
        let mut audit = json!({
            "schema": 1, "candidateLockSha256": "reviewed lock",
            "policySha256": sha256_hex(&fs::read(crate::root().join("deny.toml")).unwrap()),
            "cargoDenyVersion": tools["cargo_deny"], "rustVersion": tools["rust"],
            "advisoryRevision": tools["advisory_db"]["revision"], "targets": targets,
        });
        let encode = |audit: &Value| serde_json::to_vec(audit).unwrap();
        assert!(verify_audit(&encode(&audit), "reviewed lock").is_ok());
        assert!(verify_audit(&encode(&audit), "different lock").is_err());
        audit["targets"]["aarch64-apple-darwin"]["licenses"] = json!(1);
        assert!(verify_audit(&encode(&audit), "reviewed lock").is_err());
        audit["targets"]
            .as_object_mut()
            .unwrap()
            .remove("aarch64-apple-darwin");
        assert!(verify_audit(&encode(&audit), "reviewed lock").is_err());
    }

    #[test]
    fn browser_notices_bind_executable_and_require_exact_locked_sections() {
        let packages = [
            ("cate-browser", env!("CARGO_PKG_VERSION")),
            ("dpi", "0.1.2"),
            ("rustls", "0.23.46"),
            ("servo", "0.8.0"),
            ("servo-script", "0.8.0"),
            ("mozjs_sys", "153.6.0-1"),
        ];
        let mut lock = String::new();
        for (name, version) in packages {
            lock.push_str(&format!(
                "[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n"
            ));
        }
        let lock = lock.as_bytes();
        let header = browser_notices_header(HOST_TARGET, HOST_BUILD, &sha256_hex(lock), "host");
        let mut notices = header.clone();
        for (name, version) in packages {
            notices.push_str(&format!(
                "===== {name} {version} =====\nSource: registry\n\n--- LICENSE ---\nTerms\n\n"
            ));
        }
        let verify = |text: &str, host| {
            verify_browser_notices(text.as_bytes(), HOST_TARGET, HOST_BUILD, lock, host)
        };
        assert_eq!(verify(&notices, "host").unwrap(), packages.len());
        assert!(verify(&notices, "wrong host").is_err());
        assert!(verify(&notices.replacen("servo 0.8.0", "servo 0.7.0", 1), "host").is_err());
        assert!(verify(notices.split("===== mozjs_sys").next().unwrap(), "host").is_err());
    }

    #[test]
    fn servo_sources_include_exact_archives_patch_and_notice_and_reject_missing_or_changed_bytes() {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        fs::create_dir(root.join("registry")).unwrap();
        fs::create_dir(root.join("notices")).unwrap();
        fs::create_dir_all(root.join("patched-sources/example-1.0.0/src")).unwrap();
        let direct = b"pinned Servo archive";
        let original = b"pinned original example archive";
        let amended = b"reviewed patched example source";
        let terms = b"pinned upstream MPL terms";
        let license = sha256_hex(terms);
        let archive_path = root.join("registry/example-1.0.0.crate");
        let patched_path = root.join("patched-sources/example-1.0.0/src/lib.rs");
        let notice_path = root.join("notices").join(&license);
        fs::write(root.join("registry/servo-0.8.0.crate"), direct).unwrap();
        fs::write(&archive_path, original).unwrap();
        fs::write(&patched_path, amended).unwrap();
        fs::write(&notice_path, terms).unwrap();
        let lock: CargoLock = serde_json::from_value(json!({"package": [
            {"name":"servo","version":"0.8.0","source":REGISTRY,"checksum":sha256_hex(direct)},
            {"name":"example","version":"1.0.0"}
        ]}))
        .unwrap();
        let source_tree = BTreeMap::from([("src/lib.rs", sha256_hex(amended))]);
        let report: SourceEvidence = serde_json::from_value(json!({
            "schema":4, "lock_sha256":"reviewed lock", "missing_source_notice_evidence":[],
            "selected_source_verified":{
                "name":"servo","version":"0.8.0","archive_sha256":sha256_hex(direct),
                "notice_sha256":license,
            },
            "verified_registry_archives":[],
            "verified_patched_sources":[{
                "name":"example","version":"1.0.0","archive_sha256":sha256_hex(original),
                "source_files":1,"source_tree_sha256":sha256_hex(&serde_json::to_vec(&source_tree).unwrap()),
            }]
        })).unwrap();
        let confined = ConfinedDirectory::open(&root).unwrap();
        let copy = |name: &str| {
            let destination = root.join(name);
            fs::create_dir(&destination).unwrap();
            write_sources(&confined, &root, &report, &lock, &destination)
        };
        assert_eq!(copy("success").unwrap(), (2, 1));
        assert_eq!(
            fs::read(root.join("success/notices").join(&license)).unwrap(),
            terms
        );
        let archive = File::open(root.join("success/Corresponding-Sources.tar.gz")).unwrap();
        let mut tar = tar::Archive::new(GzDecoder::new(archive));
        let mut members = BTreeMap::new();
        for entry in tar.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            members.insert(path, bytes);
        }
        assert_eq!(
            members,
            BTreeMap::from([
                ("registry/servo-0.8.0.crate".into(), direct.to_vec()),
                ("registry/example-1.0.0.crate".into(), original.to_vec()),
                (
                    "patched-sources/example-1.0.0/src/lib.rs".into(),
                    amended.to_vec()
                ),
            ])
        );
        fs::write(&archive_path, b"changed archive").unwrap();
        assert!(
            copy("changed-archive")
                .unwrap_err()
                .to_string()
                .contains("digest mismatch")
        );
        fs::write(&archive_path, original).unwrap();
        fs::write(&patched_path, b"changed patch").unwrap();
        assert!(
            copy("changed-patch")
                .unwrap_err()
                .to_string()
                .contains("tree differs from audit")
        );
        fs::write(&patched_path, amended).unwrap();
        fs::remove_file(notice_path).unwrap();
        assert!(copy("missing-notice").is_err());
    }
}
