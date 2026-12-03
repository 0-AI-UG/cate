use super::{Manifest, Result, check_manifest, json_file, safe_path_at};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const MANIFEST: &str = "assets/manifest.json";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
#[cfg(target_os = "macos")]
const MAX_MEMBER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct PdfBundleDescriptor {
    schema: u32,
    asset_count: usize,
    overlay_sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PdfAssetBundle {
    Stock,
    #[cfg(target_os = "macos")]
    Bounded,
    #[cfg(target_os = "macos")]
    Outline,
    #[cfg(target_os = "macos")]
    AttachmentRestricted,
}

impl PdfAssetBundle {
    fn descriptor(self) -> Result<PdfBundleDescriptor> {
        let descriptor: PdfBundleDescriptor = match self {
            Self::Stock => serde_json::from_value(json_file("assets/browser/pdf/bundle.json")?)?,
            #[cfg(target_os = "macos")]
            Self::Bounded => serde_json::from_str(include_str!(
                "../../../assets/browser/pdf/bounded-bundle.json"
            ))?,
            #[cfg(target_os = "macos")]
            Self::Outline => serde_json::from_str(include_str!(
                "../../../assets/browser/pdf/outline-bundle.json"
            ))?,
            #[cfg(target_os = "macos")]
            Self::AttachmentRestricted => serde_json::from_str(include_str!(
                "../../../assets/browser/pdf/attachment-bundle.json"
            ))?,
        };
        if descriptor.schema != 1 || descriptor.asset_count == 0 {
            return Err("invalid pinned PDF.js bundle descriptor".into());
        }
        Ok(descriptor)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn matches_manifest(self, digest: &str) -> Result<bool> {
        Ok(self.descriptor()?.overlay_sha256 == digest)
    }
}

pub(crate) fn check_pdf(base: &Path) -> Result {
    check_pdf_for_host(base, PdfAssetBundle::Stock)
}

pub(crate) fn check_pdf_for_host(base: &Path, bundle: PdfAssetBundle) -> Result {
    let mut bytes = Vec::new();
    File::open(safe_path_at(base, MANIFEST)?)?
        .take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let manifest = pinned_manifest(&bytes, bundle)?;
    verify_tree(base, &manifest)?;
    check_manifest(base, &manifest, true)
}

fn pinned_manifest(bytes: &[u8], bundle: PdfAssetBundle) -> Result<Manifest> {
    let bundle = bundle.descriptor()?;
    if bytes.len() > MAX_MANIFEST_BYTES
        || cate_foundation::sha256_hex(bytes) != bundle.overlay_sha256
    {
        return Err("PDF.js stage manifest differs from the pinned bundle".into());
    }
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    if manifest.schema != 2
        || !manifest.pending.is_empty()
        || manifest.assets.len() != bundle.asset_count
    {
        return Err("PDF.js stage is incomplete or has the wrong asset count".into());
    }
    Ok(manifest)
}

/// Copy into an unpublished app staging directory from the pinned PDF.js release input.
#[cfg(target_os = "macos")]
pub(crate) fn copy_pdf_for_host(
    base: &Path,
    destination: &Path,
    bundle: PdfAssetBundle,
) -> Result<(usize, String)> {
    use cate_foundation::{ConfinedDirectory, sha256_hex};
    use std::{
        collections::{BTreeMap, BTreeSet},
        io::Write,
    };

    let base = fs::canonicalize(base)?;
    let source = ConfinedDirectory::open(&base)?;
    let read = |path: &Path, limit| {
        let file = source.read_canonical(path, limit)?;
        if file.path != path {
            return Err(format!("PDF.js stage member is aliased: {}", path.display()).into());
        }
        Ok::<_, Box<dyn std::error::Error>>(file.bytes)
    };
    let bytes = read(Path::new(MANIFEST), MAX_MANIFEST_BYTES)?;
    let manifest = pinned_manifest(&bytes, bundle)?;
    verify_tree(&base, &manifest)?;

    let mut members = BTreeMap::new();
    for asset in &manifest.assets {
        members.insert(Path::new(&asset.path), &asset.sha256);
        members.insert(Path::new(&asset.license_file), &asset.license_sha256);
    }
    let write = |path: &Path, contents: &[u8]| -> Result {
        let file = destination.join(path);
        fs::create_dir_all(file.parent().expect("staged file parent"))?;
        let mut file = File::create_new(file)?;
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(())
    };
    fs::create_dir(destination)?;
    write(Path::new(MANIFEST), &bytes)?;
    for (path, digest) in &members {
        let asset = read(path, MAX_MEMBER_BYTES)?;
        if &sha256_hex(&asset) != *digest {
            return Err(format!("PDF.js stage member digest mismatch: {}", path.display()).into());
        }
        write(path, &asset)?;
    }
    verify_tree(destination, &manifest)?;
    let directories: BTreeSet<_> = members
        .keys()
        .copied()
        .chain([Path::new(MANIFEST)])
        .flat_map(|path| path.ancestors().skip(1))
        .collect();
    for directory in directories.into_iter().rev() {
        File::open(destination.join(directory))?.sync_all()?;
    }
    Ok((manifest.assets.len(), sha256_hex(&bytes)))
}

fn verify_tree(base: &Path, manifest: &Manifest) -> Result {
    let mut files = HashSet::from([Path::new(MANIFEST)]);
    for asset in &manifest.assets {
        files.extend([Path::new(&asset.path), Path::new(&asset.license_file)]);
    }
    let directories: HashSet<_> = files
        .iter()
        .flat_map(|path| path.ancestors().skip(1))
        .collect();
    let mut pending = vec![PathBuf::new()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(base.join(&folder))? {
            let entry = entry?;
            let relative = folder.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() && directories.contains(relative.as_path()) {
                pending.push(relative);
            } else if !kind.is_file() || !files.contains(relative.as_path()) {
                return Err(format!("unexpected PDF.js stage path {}", relative.display()).into());
            }
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    #[ignore = "requires the three pinned bounded, outline, and attachment PDF stages"]
    fn bounded_pdf_copy_uses_only_the_receipt_selected_asset_bundle() {
        let fixture = TestRun::new().unwrap();
        let stages = [
            (PdfAssetBundle::Bounded, "CATE_TEST_BOUNDED_PDF_STAGE"),
            (PdfAssetBundle::Outline, "CATE_TEST_OUTLINE_PDF_STAGE"),
            (
                PdfAssetBundle::AttachmentRestricted,
                "CATE_TEST_ATTACHMENT_PDF_STAGE",
            ),
        ];
        for (bundle, input) in stages {
            let input = PathBuf::from(std::env::var_os(input).expect("pinned PDF asset stage"));
            let copy = fixture.root().join(format!("{bundle:?}"));
            let (_, digest) = copy_pdf_for_host(&input, &copy, bundle).unwrap();
            assert!(bundle.matches_manifest(&digest).unwrap());
            check_pdf_for_host(&copy, bundle).unwrap();
            assert!(check_pdf(&copy).is_err());

            let denied = fixture.root().join(format!("denied-{bundle:?}"));
            for (other, _) in stages {
                if other != bundle {
                    assert!(check_pdf_for_host(&copy, other).is_err());
                    assert!(copy_pdf_for_host(&input, &denied, other).is_err());
                    assert!(!denied.exists());
                }
            }
        }
    }

    #[test]
    #[ignore = "requires CATE_TEST_PDF_STAGE with the exact offline PDF.js release input"]
    fn app_pdf_stage_copies_exact_members_and_rejects_changed_assets_and_notices() {
        let input =
            PathBuf::from(std::env::var_os("CATE_TEST_PDF_STAGE").expect("pinned PDF stage"));
        let fixture = TestRun::new().unwrap();
        let copy = fixture.root().join("Resources/pdf");
        fs::create_dir(copy.parent().unwrap()).unwrap();
        let (count, digest) = copy_pdf_for_host(&input, &copy, PdfAssetBundle::Stock).unwrap();
        assert_eq!(
            fs::read(copy.join(MANIFEST)).unwrap(),
            fs::read(input.join(MANIFEST)).unwrap()
        );
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(copy.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(count, manifest.assets.len());
        assert_eq!(
            digest,
            cate_foundation::sha256_hex(&fs::read(copy.join(MANIFEST)).unwrap())
        );
        check_pdf(&copy).unwrap();

        let member = manifest
            .assets
            .iter()
            .find(|asset| asset.path == "assets/browser/pdf/build/pdf.worker.mjs")
            .unwrap();
        let debian = manifest
            .assets
            .iter()
            .find(|asset| {
                asset.path
                    == "assets/browser/pdf/font-source/fonts-liberation_1.07.4-11.debian.tar.xz"
            })
            .unwrap();
        assert_eq!(
            debian.license_file,
            "assets/browser/pdf/font-source/DEBIAN-COPYRIGHT"
        );
        for (index, name) in [
            &member.path,
            &member.license_file,
            &debian.path,
            &debian.license_file,
        ]
        .into_iter()
        .enumerate()
        {
            let path = copy.join(name);
            let original = fs::read(&path).unwrap();
            assert_eq!(original, fs::read(input.join(name)).unwrap());
            let mut altered = original.clone();
            altered[0] ^= 1;
            fs::write(&path, altered).unwrap();
            let denied = fixture.root().join(format!("denied-{index}"));
            let error = copy_pdf_for_host(&copy, &denied, PdfAssetBundle::Stock).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("PDF.js stage member digest mismatch: {name}")
            );
            fs::write(path, original).unwrap();
        }
        for (index, name) in [&debian.path, &debian.license_file].into_iter().enumerate() {
            let path = copy.join(name);
            let original = fs::read(&path).unwrap();
            fs::remove_file(&path).unwrap();
            assert!(check_pdf(&copy).is_err(), "checker accepted missing {name}");
            let denied = fixture.root().join(format!("missing-{index}"));
            assert!(
                copy_pdf_for_host(&copy, &denied, PdfAssetBundle::Stock).is_err(),
                "bundle copy accepted missing {name}"
            );
            fs::write(path, original).unwrap();
        }
        check_pdf(&copy).unwrap();
    }
}
