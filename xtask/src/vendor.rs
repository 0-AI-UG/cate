use crate::{Result, root};
use serde::{Deserialize, Deserializer, de};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    path::{Component, Path},
};

const GPUI_FAMILY: &str = "third_party/gpui-sources";
const PROVENANCE: &str = "provenance.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provenance {
    upstream: String,
    archive_sha256: String,
    license: String,
    patch: String,
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceFamily {
    schema: u32,
    packages: Vec<SourcePackage>,
    #[serde(deserialize_with = "unique_file_digests")]
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcePackage {
    package: String,
    version: String,
    upstream: String,
    archive_sha256: String,
    license: String,
    path: String,
    notices: Vec<String>,
}

#[derive(Deserialize)]
struct CargoPatches {
    #[serde(default)]
    patch: BTreeMap<String, BTreeMap<String, toml::Value>>,
}

#[derive(Deserialize)]
struct CargoManifest {
    package: CargoPackage,
}

#[derive(Deserialize)]
struct CargoPackage {
    name: String,
    version: String,
    license: String,
}

fn unique_file_digests<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, String>, D::Error> {
    struct UniqueFiles;

    impl<'de> de::Visitor<'de> for UniqueFiles {
        type Value = BTreeMap<String, String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("unique source paths paired with SHA-256 digests")
        }

        fn visit_map<M: de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut files = BTreeMap::new();
            while let Some((path, digest)) = map.next_entry::<String, String>()? {
                if files.insert(path.clone(), digest).is_some() {
                    return Err(de::Error::custom(format!("duplicate source path {path}")));
                }
            }
            Ok(files)
        }
    }

    deserializer.deserialize_map(UniqueFiles)
}

fn path_key(path: &Path) -> Result<String> {
    let parts = path
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_str().ok_or("non-UTF-8 vendored source path"),
            _ => Err("invalid vendored source path"),
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(parts.join("/"))
}

fn files(directory: &Path, prefix: &Path, found: &mut BTreeMap<String, String>) -> Result {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_symlink() {
            return Err(format!("vendored source symlink refused: {}", path.display()).into());
        }
        if kind.is_dir() {
            files(&path, prefix, found)?;
        } else if kind.is_file() {
            let relative = path_key(path.strip_prefix(prefix)?)?;
            if relative != PROVENANCE {
                let (_, digest) = cate_foundation::sha256_reader(fs::File::open(path)?)?;
                found.insert(relative, cate_foundation::sha256_hex_digest(digest));
            }
        } else {
            return Err(format!("vendored source special file refused: {}", path.display()).into());
        }
    }
    Ok(())
}

pub(crate) fn check() -> Result {
    for (package, version, patch, notice, license) in [
        (
            "portable-pty",
            "0.9.0",
            "cate-explicit-command.patch",
            "LICENSE.md",
            "MIT",
        ),
        ("clru", "0.6.3", "cate-hashbrown.patch", "LICENSE", "MIT"),
        (
            "gix-macros",
            "0.2.1",
            "cate-syn.patch",
            "LICENSE-MIT",
            "MIT",
        ),
        (
            "gix-tempfile",
            "26.0.1",
            "cate-default-registry.patch",
            "LICENSE-MIT",
            "MIT",
        ),
        (
            "vte",
            "0.15.0",
            "cate-osc-limit.patch",
            "LICENSE-MIT",
            "MIT",
        ),
        (
            "filedescriptor",
            "0.8.3",
            "cate-error-derive.patch",
            "LICENSE.md",
            "MIT",
        ),
        (
            "alacritty_terminal",
            "0.26.0",
            "cate-terminal-grid.patch",
            "LICENSE-APACHE",
            "Apache-2.0",
        ),
        (
            "automerge",
            "0.12.0",
            "cate-rust-compression.patch",
            "LICENSE",
            "MIT",
        ),
        (
            "cef-dll-sys",
            "158.1.1+158.0.7",
            "cate-no-build-download.patch",
            "LICENSE-APACHE",
            "Apache-2.0 OR MIT",
        ),
    ] {
        check_package(package, version, patch, notice, license)?;
    }
    check_source_family(&root())
}

fn check_package(package: &str, version: &str, patch: &str, notice: &str, license: &str) -> Result {
    let directory = root().join("third_party").join(package);
    let provenance: Provenance = serde_json::from_slice(&fs::read(directory.join(PROVENANCE))?)?;
    if provenance.upstream
        != format!("https://crates.io/api/v1/crates/{package}/{version}/download")
        || provenance.archive_sha256.len() != 64
        || !provenance
            .archive_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
        || provenance.license != license
        || provenance.patch != patch
        || !provenance.files.contains_key(&provenance.patch)
        || !provenance.files.contains_key(notice)
        || provenance.files.keys().any(|name| {
            Path::new(name)
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        })
    {
        return Err("invalid vendored provenance".into());
    }
    let mut actual = BTreeMap::new();
    files(&directory, &directory, &mut actual)?;
    if actual != provenance.files {
        return Err("vendored source or patch digest mismatch".into());
    }
    eprintln!("Verified pinned {package} source, patch and {license} notice");
    Ok(())
}

fn check_source_family(workspace: &Path) -> Result {
    let directory = workspace.join(GPUI_FAMILY);
    let provenance = directory.join(PROVENANCE);
    if !fs::symlink_metadata(workspace.join("third_party"))?.is_dir()
        || !fs::symlink_metadata(&directory)?.is_dir()
        || !fs::symlink_metadata(&provenance)?.is_file()
    {
        return Err("GPUI source family and provenance must be regular, direct entries".into());
    }

    let family: SourceFamily = serde_json::from_slice(&fs::read(&provenance)?)?;
    if family.schema != 1 || family.packages.is_empty() {
        return Err("invalid GPUI source family provenance schema or empty package list".into());
    }

    let mut actual = BTreeMap::new();
    files(&directory, &directory, &mut actual)?;
    if let Some((path, _)) = family
        .files
        .iter()
        .find(|(path, digest)| actual.get(*path) != Some(*digest))
        .or_else(|| {
            actual
                .iter()
                .find(|(path, _)| !family.files.contains_key(*path))
        })
    {
        return Err(format!("GPUI source digest or inventory mismatch: {path}").into());
    }

    let mut packages = BTreeMap::new();
    for package in &family.packages {
        check_source_package(&directory, &family.files, package)?;
        if packages
            .insert(package.path.as_str(), package.package.as_str())
            .is_some()
        {
            return Err(format!("duplicate GPUI package path: {}", package.path).into());
        }
    }
    for path in actual.keys() {
        if let Some((package, "Cargo.toml")) = path.split_once('/')
            && !packages.contains_key(package)
        {
            return Err(format!("GPUI package is missing from provenance: {package}").into());
        }
    }
    check_patch_coverage(workspace, &directory, packages)?;
    eprintln!(
        "Verified {} pinned GPUI packages and {} source files",
        family.packages.len(),
        actual.len()
    );
    Ok(())
}

fn check_source_package(
    family: &Path,
    files: &BTreeMap<String, String>,
    package: &SourcePackage,
) -> Result {
    let SourcePackage {
        package: name,
        version,
        upstream,
        archive_sha256,
        license,
        path,
        notices,
    } = package;
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || !version.starts_with(|character: char| character.is_ascii_digit())
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
        || path != &format!("{name}-{version}")
        || upstream != &format!("https://static.crates.io/crates/{name}/{name}-{version}.crate")
        || archive_sha256.len() != 64
        || !archive_sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || license.trim().is_empty()
    {
        return Err(format!("invalid GPUI archive or package pin: {path}").into());
    }
    let manifest = format!("{path}/Cargo.toml");
    let empty_digest = cate_foundation::sha256_hex(b"");
    let mut seen = BTreeSet::new();
    if !files.contains_key(&manifest)
        || notices.is_empty()
        || notices.iter().any(|notice| {
            notice == &manifest
                || !Path::new(notice).starts_with(path)
                || !seen.insert(notice)
                || files
                    .get(notice)
                    .is_none_or(|digest| *digest == empty_digest)
        })
    {
        return Err(format!("missing or invalid pinned GPUI manifest or notice: {path}").into());
    }
    let cargo: CargoManifest = toml::from_str(&fs::read_to_string(family.join(manifest))?)?;
    if cargo.package.name != *name
        || cargo.package.version != *version
        || cargo.package.license != *license
    {
        return Err(
            format!("GPUI manifest identity or license differs from provenance: {path}").into(),
        );
    }
    Ok(())
}

fn check_patch_coverage(
    workspace: &Path,
    family: &Path,
    mut expected: BTreeMap<&str, &str>,
) -> Result {
    let patches: CargoPatches = toml::from_str(&fs::read_to_string(workspace.join("Cargo.toml"))?)?;
    let canonical_family = family.canonicalize()?;
    for (registry, entries) in patches.patch {
        for (key, declaration) in entries {
            let Some(declared_path) = declaration.get("path") else {
                continue;
            };
            let path = declared_path
                .as_str()
                .ok_or("non-string Cargo patch path")?;
            let target = workspace.join(path);
            let resolved = target
                .canonicalize()
                .map_err(|error| format!("cannot resolve Cargo patch path {path}: {error}"))?;
            if !target.starts_with(family) && !resolved.starts_with(&canonical_family) {
                continue;
            }
            let package = match declaration.get("package") {
                Some(value) => value.as_str().ok_or("non-string Cargo patch package")?,
                None => &key,
            };
            let relative = resolved.strip_prefix(&canonical_family)?;
            let relative = path_key(relative)?;
            if registry != "crates-io"
                || path != format!("{GPUI_FAMILY}/{relative}")
                || expected.remove(relative.as_str()) != Some(package)
            {
                return Err(format!("uncovered GPUI Cargo patch: {key} at {path}").into());
            }
        }
    }
    if let Some((path, package)) = expected.first_key_value() {
        return Err(format!("GPUI source package has no Cargo patch: {package} at {path}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use serde_json::{Value, json};

    const PACKAGE: &str = "example-1.2.3";
    const NOTICE: &str = "example-1.2.3/LICENSE-MIT";
    const PATCH: &str = r#"
[patch."crates-io".alias]
package = "example"
path = "third_party/gpui-sources/example-1.2.3"
"#;

    fn family() -> (TestRun, Value) {
        let fixture = TestRun::new().unwrap();
        let directory = fixture.root().join(GPUI_FAMILY);
        fs::create_dir_all(directory.join(PACKAGE)).unwrap();
        fs::create_dir_all(directory.join("patches")).unwrap();
        let source = [
            (
                "example-1.2.3/Cargo.toml",
                "[package]\nname = \"example\"\nversion = \"1.2.3\"\nlicense = \"MIT OR Apache-2.0\"\n",
            ),
            (NOTICE, "Upstream license notice\n"),
            ("example-1.2.3/lib.rs", "pub fn example() {}\n"),
            ("patches/replay.patch", "Retained replay patch\n"),
        ];
        let digests: BTreeMap<_, _> = source
            .into_iter()
            .map(|(path, data)| {
                fs::write(directory.join(path), data).unwrap();
                (path, cate_foundation::sha256_hex(data.as_bytes()))
            })
            .collect();
        fs::write(fixture.root().join("Cargo.toml"), PATCH).unwrap();
        let provenance = json!({
            "schema": 1,
            "packages": [{
                "package": "example",
                "version": "1.2.3",
                "upstream": "https://static.crates.io/crates/example/example-1.2.3.crate",
                "archive_sha256": "ab".repeat(32),
                "license": "MIT OR Apache-2.0",
                "path": PACKAGE,
                "notices": [NOTICE],
            }],
            "files": digests,
        });
        write_provenance(fixture.root(), &provenance);
        (fixture, provenance)
    }

    fn write_provenance(root: &Path, provenance: &Value) {
        fs::write(
            root.join(GPUI_FAMILY).join(PROVENANCE),
            serde_json::to_vec(provenance).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn source_family_covers_aliased_patch_tables_and_replay_files() {
        let (fixture, _) = family();
        check_source_family(fixture.root()).unwrap();
    }

    #[test]
    fn source_family_rejects_extra_files_changed_digests_and_uncovered_patches() {
        let (fixture, _) = family();
        let directory = fixture.root().join(GPUI_FAMILY);
        let extra = directory.join("unlisted.rs");
        fs::write(&extra, []).unwrap();
        assert!(
            check_source_family(fixture.root())
                .unwrap_err()
                .to_string()
                .contains("unlisted.rs")
        );
        fs::remove_file(extra).unwrap();

        let replay = directory.join("patches/replay.patch");
        let original = fs::read(&replay).unwrap();
        fs::write(&replay, "skipped review").unwrap();
        assert!(
            check_source_family(fixture.root())
                .unwrap_err()
                .to_string()
                .contains("patches/replay.patch")
        );
        fs::write(&replay, original).unwrap();

        fs::write(
            fixture.root().join("Cargo.toml"),
            format!(
                r#"{PATCH}
[patch.crates-io.omitted]
path = "third_party/gpui-sources/patches"
"#
            ),
        )
        .unwrap();
        assert!(
            check_source_family(fixture.root())
                .unwrap_err()
                .to_string()
                .contains("uncovered GPUI Cargo patch")
        );
    }

    #[test]
    fn source_family_rejects_mismatched_metadata_and_duplicate_file_entries() {
        let (fixture, mut provenance) = family();
        provenance["packages"][0]["license"] = json!("MIT");
        write_provenance(fixture.root(), &provenance);
        assert!(
            check_source_family(fixture.root())
                .unwrap_err()
                .to_string()
                .contains("license differs")
        );

        provenance["packages"][0]["license"] = json!("MIT OR Apache-2.0");
        provenance["packages"][0]["notices"] = json!([]);
        write_provenance(fixture.root(), &provenance);
        assert!(
            check_source_family(fixture.root())
                .unwrap_err()
                .to_string()
                .contains("manifest or notice")
        );

        assert!(
            serde_json::from_str::<SourceFamily>(
                r#"{"schema":1,"packages":[],"files":{"path":"first","path":"second"}}"#,
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn source_family_rejects_symlinked_source_and_provenance() {
        use std::os::unix::fs::symlink;

        let (fixture, _) = family();
        let directory = fixture.root().join(GPUI_FAMILY);
        let source_path = directory.join(PACKAGE).join("lib.rs");
        let moved = fixture.root().join("lib.rs");
        fs::rename(&source_path, &moved).unwrap();
        symlink(&moved, &source_path).unwrap();
        assert!(
            check_source_family(fixture.root())
                .unwrap_err()
                .to_string()
                .contains("symlink refused")
        );
        fs::remove_file(&source_path).unwrap();
        fs::rename(moved, source_path).unwrap();

        let provenance = directory.join(PROVENANCE);
        let moved = fixture.root().join(PROVENANCE);
        fs::rename(&provenance, &moved).unwrap();
        symlink(moved, provenance).unwrap();
        assert!(
            check_source_family(fixture.root())
                .unwrap_err()
                .to_string()
                .contains("provenance must be regular")
        );
    }
}
