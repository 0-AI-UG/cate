use super::{DependencyInventory, Package, sha256_hex};
use crate::Result;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs::{self, File},
    io::Read as _,
    path::{Path, PathBuf},
};

const MAX_NOTICE_BYTES: u64 = 512 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetainedNotice {
    path: String,
    sha256: String,
    source: String,
    packages: Vec<(String, String)>,
}

pub(super) fn collect(root: &Path, inventory: &DependencyInventory<'_>) -> Result<String> {
    let mut output = String::new();
    writeln!(output, "Cate dependency notices")?;
    writeln!(output, "Scope: {}", inventory.scope)?;
    writeln!(output, "Target: {}", inventory.target)?;
    writeln!(output, "Profile: {}", inventory.profile)?;
    if let Some(build) = inventory.build_id {
        writeln!(output, "Build: {build}")?;
    }
    writeln!(
        output,
        "Cargo.lock SHA-256: {}",
        inventory.cargo_lock_sha256
    )?;
    if let Some([engine, cli]) = &inventory.engine_artifacts {
        writeln!(output, "Engine SHA-256: {engine}")?;
        writeln!(output, "CLI SHA-256: {cli}")?;
    }
    if let Some(desktop) = &inventory.desktop_artifact {
        writeln!(output, "Desktop SHA-256: {desktop}")?;
    }

    let root = root.canonicalize()?;
    append_packages(&mut output, &root, &root, &inventory.packages, None)?;
    Ok(output)
}

#[cfg(target_os = "macos")]
pub(super) fn collect_browser(
    root: &Path,
    candidate: &Path,
    packages: &[Package],
    reviewed: &BTreeSet<(String, String)>,
    mut output: String,
) -> Result<String> {
    append_packages(&mut output, root, candidate, packages, Some(reviewed))?;
    Ok(output)
}

fn append_packages(
    output: &mut String,
    root: &Path,
    candidate: &Path,
    packages: &[Package],
    reviewed: Option<&BTreeSet<(String, String)>>,
) -> Result {
    let mut retained_notices: Vec<RetainedNotice> = serde_json::from_str(include_str!(
        "../../../docs/licenses/gpui-package-notices.json"
    ))?;
    if reviewed.is_some() {
        let path = root.join("fixtures/servo-svg-alignment/host-notices.json");
        let browser_notices: Vec<RetainedNotice> = serde_json::from_slice(&fs::read(path)?)?;
        retained_notices.extend(browser_notices);
    }
    for package in packages {
        let name = &package.name;
        let version = &package.version;
        writeln!(output, "\n===== {name} {version} =====")?;
        if let Some(license) = &package.license {
            writeln!(output, "Cargo license: {license}")?;
        }
        let manifest = package.manifest_path.canonicalize()?;
        let directory = manifest.parent().ok_or("package manifest has no parent")?;
        if let Some(source) = &package.source {
            writeln!(output, "Source: {source}")?;
        } else {
            let relative = match reviewed {
                Some(_) => {
                    directory.strip_prefix(candidate.parent().ok_or("missing candidate parent")?)?
                }
                None => directory.strip_prefix(candidate)?,
            };
            writeln!(output, "Source: {}", relative.display())?;
        }
        let workspace = package.source.is_none()
            && (directory.starts_with(candidate.join("crates"))
                || directory == candidate.join("xtask"));
        if reviewed.is_some_and(|known| known.contains(&(name.clone(), version.clone()))) {
            writeln!(
                output,
                "\n--- Corresponding-Sources.tar.gz ---\nThe exact package and its notices are included in the accompanying Servo source archive and source-evidence.json."
            )?;
            continue;
        }
        let mut retained = retained_notices
            .iter()
            .filter(|notice| {
                notice
                    .packages
                    .iter()
                    .any(|(package, release)| package == name && release == version)
            })
            .peekable();
        let paths = package_notices(directory, package.license_file.as_deref())?;
        if paths.is_empty() && retained.peek().is_none() && !workspace {
            let (relative, digest) = retained_primary_notice(package).ok_or_else(|| {
                format!("no distributed license or notice files found for {name} {version}")
            })?;
            append(output, root, Path::new(relative), Some(digest))?;
        }
        let mut emitted = BTreeSet::new();
        for relative in paths {
            let text = read_notice(directory, &relative, None)?;
            emitted.insert(sha256_hex(text.as_bytes()));
            write_notice(output, &relative, &text)?;
        }
        if workspace {
            append(output, root, Path::new("LICENSE"), None)?;
        }
        for notice in retained {
            let relative = Path::new(&notice.path);
            let text = read_notice(root, relative, Some(&notice.sha256))?;
            if emitted.insert(notice.sha256.clone()) {
                writeln!(output, "\nRetained notice source: {}", notice.source)?;
                write_notice(output, relative, &text)?;
            }
        }
        for (relative, digest) in supplemental_notices(package) {
            append(output, root, Path::new(relative), Some(digest))?;
        }
        if (name.as_str(), version.as_str()) == ("two-face", "0.4.5") {
            append_embedded_acknowledgements(output, directory)?;
        }
    }
    Ok(())
}

/// two-face embeds syntax and theme definitions whose licenses ship only in
/// its compressed acknowledgement dump, not as package license files.
const TWO_FACE_ACKNOWLEDGEMENTS: (&str, &str) = (
    "generated/acknowledgements_full.bin.json",
    "bb9b14398c1711cfcec726dbe31f84c5891411f83acc319214f7d9a66098028e",
);

#[cfg(unix)]
fn append_embedded_acknowledgements(output: &mut String, directory: &Path) -> Result {
    #[derive(Deserialize)]
    struct License {
        text: String,
        rel_path: String,
    }
    #[derive(Deserialize)]
    struct Acknowledgements {
        for_syntaxes: Vec<License>,
        for_themes: Vec<License>,
    }
    let (relative, digest) = TWO_FACE_ACKNOWLEDGEMENTS;
    let compressed = fs::read(directory.join(relative))?;
    if sha256_hex(&compressed) != digest {
        return Err("two-face acknowledgements differ from their pinned digest".into());
    }
    let mut json = Vec::new();
    flate2::read::ZlibDecoder::new(compressed.as_slice())
        .take(MAX_NOTICE_BYTES + 1)
        .read_to_end(&mut json)?;
    let listing: Acknowledgements = serde_json::from_slice(&json)?;
    if listing.for_syntaxes.is_empty() {
        return Err("two-face acknowledgements list no syntax definitions".into());
    }
    for license in listing.for_syntaxes.iter().chain(&listing.for_themes) {
        if license.text.trim().is_empty() || license.rel_path.contains("..") {
            return Err("invalid two-face acknowledgement".into());
        }
        let label = format!("embedded {}", license.rel_path);
        write_notice(output, Path::new(&label), &license.text)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn append_embedded_acknowledgements(_: &mut String, _: &Path) -> Result {
    Err("embedded two-face acknowledgements are collected on Unix hosts".into())
}

fn package_notices(directory: &Path, declared: Option<&str>) -> Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let label = name.to_string_lossy().to_ascii_uppercase();
        if entry.file_type()?.is_file()
            && [
                "LICENSE",
                "LICENCE",
                "COPYING",
                "COPYRIGHT",
                "NOTICE",
                "NOTICES",
            ]
            .iter()
            .any(|prefix| {
                label
                    .strip_prefix(prefix)
                    .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(['.', '-', '_']))
            })
        {
            paths.insert(PathBuf::from(name));
        }
    }
    if let Some(path) = declared.map(Path::new) {
        let path = if path.is_absolute() {
            path.strip_prefix(directory)?
        } else {
            path
        };
        paths.insert(path.to_owned());
    }
    Ok(paths)
}

fn retained_primary_notice(package: &Package) -> Option<(&'static str, &'static str)> {
    match (package.name.as_str(), package.version.as_str()) {
        // This published archive declares MIT and omits the notice. The
        // pinned upstream project notice was retained during source review.
        ("hexane", "1.0.0-alpha.5") => Some((
            "docs/licenses/hexane-1.0.0-alpha.5-LICENSE-project-MIT",
            "7a06f577e39ec132eb8657abc3471f81f668ff3810a160db79b9b18a9568242b",
        )),
        _ => None,
    }
}

fn supplemental_notices(package: &Package) -> &'static [(&'static str, &'static str)] {
    match (package.name.as_str(), package.version.as_str()) {
        ("aws-lc-sys", "0.47.0") => &[(
            "docs/licenses/aws-lc-sys-0.47.0-FIAT-LICENSE",
            "43e358d7b6eb109d0f51f7b3a090fd82607965767c25fadee39e922475de2061",
        )],
        ("libsqlite3-sys", "0.40.0") => &[(
            "docs/licenses/sqlite-3.54.1-PUBLIC-DOMAIN",
            "5d786808d74d558b864c2d26e55c02ebdd4ab7ab3077a34d5fa7520f6ffb8519",
        )],
        _ => &[],
    }
}

fn append(output: &mut String, directory: &Path, relative: &Path, digest: Option<&str>) -> Result {
    write_notice(output, relative, &read_notice(directory, relative, digest)?)
}

fn read_notice(directory: &Path, relative: &Path, digest: Option<&str>) -> Result<String> {
    let input = directory.join(relative);
    let path = input.canonicalize()?;
    if !path.starts_with(directory) || !fs::symlink_metadata(&input)?.is_file() {
        return Err(format!(
            "notice must be a regular file within its source: {}",
            relative.display()
        )
        .into());
    }
    let mut text = String::new();
    File::open(path)?
        .take(MAX_NOTICE_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.trim().is_empty() || text.len() as u64 > MAX_NOTICE_BYTES {
        return Err(format!("invalid notice length: {}", relative.display()).into());
    }
    if digest.is_some_and(|digest| sha256_hex(text.as_bytes()) != digest) {
        return Err(format!(
            "notice digest differs from its pinned source: {}",
            relative.display()
        )
        .into());
    }
    Ok(text)
}

fn write_notice(output: &mut String, relative: &Path, text: &str) -> Result {
    writeln!(output, "\n--- {} ---", relative.display())?;
    output.push_str(text);
    if !text.ends_with('\n') {
        output.push('\n');
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn collects_only_observed_sources_and_rejects_missing_or_escaped_notices() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let used = root.join("registry/dependency");
        let unused = root.join("registry/unused");
        let local = root.join("crates/local");
        for directory in [&used, &unused, &local] {
            fs::create_dir_all(directory).unwrap();
            fs::write(directory.join("Cargo.toml"), "").unwrap();
        }
        fs::write(root.join("LICENSE"), "workspace terms").unwrap();
        fs::write(unused.join("LICENSE"), "unused terms").unwrap();
        let mut inventory = DependencyInventory {
            schema: 1,
            scope: "engine",
            profile: "release",
            build_id: Some("fixture"),
            target: "test-target".into(),
            cargo_lock_sha256: "digest".into(),
            engine_artifacts: None,
            desktop_artifact: None,
            executables: Default::default(),
            packages: vec![
                Package {
                    id: "local".into(),
                    name: "local".into(),
                    version: "1.0.0".into(),
                    source: None,
                    license: Some("MIT".into()),
                    license_file: None,
                    manifest_path: local.join("Cargo.toml"),
                },
                Package {
                    id: "used".into(),
                    name: "dependency".into(),
                    version: "1.0.0".into(),
                    source: Some("registry+fixture".into()),
                    license: Some("MIT".into()),
                    license_file: None,
                    manifest_path: used.join("Cargo.toml"),
                },
            ],
        };
        let error = collect(&root, &inventory).unwrap_err().to_string();
        assert!(
            error.contains("no distributed license or notice files found for dependency 1.0.0")
        );
        fs::write(used.join("NOTICE.txt"), "dependency attribution\n").unwrap();
        fs::write(used.join("LICENSE-MIT"), "dependency terms").unwrap();
        fs::write(used.join("TERMS"), "declared custom terms").unwrap();
        inventory.packages[1].license_file = Some(used.join("TERMS").to_str().unwrap().to_owned());
        let first = collect(&root, &inventory).unwrap();
        assert_eq!(first, collect(&root, &inventory).unwrap());
        assert!(first.contains("workspace terms\n"));
        assert!(first.contains("--- LICENSE-MIT ---\ndependency terms\n\n--- NOTICE.txt ---\ndependency attribution\n\n--- TERMS ---\ndeclared custom terms\n"));
        assert!(!first.contains(root.to_str().unwrap()));
        assert!(!first.contains("unused terms"));
        inventory.packages[1].license_file = Some("../unused/LICENSE".into());
        assert!(
            collect(&root, &inventory)
                .unwrap_err()
                .to_string()
                .contains("within its source")
        );
    }

    #[test]
    fn verifies_retained_desktop_terms_and_suppresses_identical_vendored_copies() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let vendor = root.join("third_party/gpui-kit-assets");
        let retained = root.join("docs/licenses/gpui-kit-0.10.0-LICENSE-APACHE");
        fs::create_dir_all(&vendor).unwrap();
        fs::create_dir_all(retained.parent().unwrap()).unwrap();
        fs::write(vendor.join("Cargo.toml"), "").unwrap();
        fs::write(vendor.join("LICENSE-LUCIDE"), "Bundled icon attribution").unwrap();
        let apache = include_bytes!("../../../docs/licenses/gpui-kit-0.10.0-LICENSE-APACHE");
        fs::write(&retained, apache).unwrap();
        let inventory = DependencyInventory {
            schema: 1,
            scope: "desktop",
            target: "aarch64-apple-darwin".into(),
            profile: "release",
            build_id: None,
            cargo_lock_sha256: "digest".into(),
            engine_artifacts: None,
            desktop_artifact: Some("desktop-digest".into()),
            executables: Default::default(),
            packages: vec![Package {
                id: "gpui-kit-assets".into(),
                name: "gpui-kit-assets".into(),
                version: "0.10.0".into(),
                source: None,
                license: Some("Apache-2.0".into()),
                license_file: None,
                manifest_path: vendor.join("Cargo.toml"),
            }],
        };
        let first = collect(&root, &inventory).unwrap();
        assert!(first.contains("Desktop SHA-256: desktop-digest"));
        assert!(first.contains("Source: third_party/gpui-kit-assets"));
        assert!(first.contains("Bundled icon attribution"));
        assert!(first.contains("Retained notice source: https://raw.githubusercontent.com/"));
        fs::write(vendor.join("LICENSE-APACHE"), apache).unwrap();
        let report = collect(&root, &inventory).unwrap();
        assert_eq!(
            report.matches("Copyright 2024 - 2026 Longbridge").count(),
            1
        );
        fs::write(retained, "tampered retained terms").unwrap();
        let failure = collect(&root, &inventory).unwrap_err().to_string();
        assert!(failure.contains("notice digest differs"));
    }

    #[cfg(unix)]
    #[test]
    fn embeds_the_pinned_two_face_definition_acknowledgements() {
        let directory = crate::root().join("third_party/gpui-sources/two-face-0.4.5");
        let mut output = String::new();
        append_embedded_acknowledgements(&mut output, &directory).unwrap();
        assert_eq!(output.matches("\n--- embedded ").count(), 70);
        assert!(output.contains("\n--- embedded syntaxes/01_Packages/Rust/LICENSE.txt ---\n"));

        let fixture = TestRun::new().unwrap();
        let copy = fixture.root().join("generated");
        fs::create_dir(&copy).unwrap();
        let mut dump = fs::read(directory.join(TWO_FACE_ACKNOWLEDGEMENTS.0)).unwrap();
        dump.push(0);
        fs::write(fixture.root().join(TWO_FACE_ACKNOWLEDGEMENTS.0), dump).unwrap();
        let failure = append_embedded_acknowledgements(&mut String::new(), fixture.root());
        assert!(failure.unwrap_err().to_string().contains("pinned digest"));
    }
}
