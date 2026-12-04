use crate::Result;
use std::ffi::OsString;

#[cfg(not(target_os = "macos"))]
pub(crate) fn assemble(_: &[OsString]) -> Result {
    Err("desktop app assembly requires macOS".into())
}

#[cfg(target_os = "macos")]
pub(crate) use macos::assemble;

#[cfg(target_os = "macos")]
pub(crate) mod bonjour;
#[cfg(target_os = "macos")]
pub(crate) mod browser_broker;
#[cfg(target_os = "macos")]
pub(crate) mod engine;

#[cfg(target_os = "macos")]
pub(crate) mod servo;
#[cfg(target_os = "macos")]
mod update;
#[cfg(target_os = "macos")]
pub(crate) use update::{app_update, archive_app, test_app_update, test_welcome_restart};

#[cfg(target_os = "macos")]
fn native_result<T>(result: cate_foundation::macos_app_update::Result<T>) -> Result<T> {
    result.map_err(|error| -> Box<dyn std::error::Error> { error })
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn app_update(_: &[OsString]) -> Result {
    Err("desktop app replacement requires macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn test_app_update() -> Result {
    Err("packaged desktop recovery requires macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn test_welcome_restart(_: &std::path::Path, _: &std::path::Path) -> Result {
    Err("Welcome update restart requires macOS".into())
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{OsString, Result, bonjour, browser_broker};
    use crate::assets::{PdfAssetBundle, copy_pdf_for_host};
    use cate_foundation::{
        EngineArchiveStage, MAX_ENGINE_ARCHIVE_NOTICE_BYTES, MAX_ENGINE_BINARY_BYTES,
        macos_app_update::{bounded_read, mach_o, regular},
        open_archive_directory, sha256_hex, sha256_hex_digest, sha256_reader,
    };
    use flate2::{Compression, GzBuilder};
    use rustix::fs::{AtFlags, CWD, RenameFlags, renameat_with, statat};
    use serde::Deserialize;
    use std::{
        collections::{BTreeMap, BTreeSet},
        ffi::OsStr,
        fs::{self, File, OpenOptions},
        io::{self, Read, Seek, Write},
        os::unix::{
            ffi::OsStrExt,
            fs::{OpenOptionsExt, PermissionsExt},
        },
        path::{Component, Path, PathBuf},
    };

    const PRODUCT: &str = env!("CARGO_PKG_VERSION");
    const SOURCES: &str = "third_party/gpui-sources";
    const CBINDGEN: &str = "cbindgen-0.29.4";
    const OPTION_EXT: &str = "option-ext-0.2.0.crate";
    const OPTION_EXT_SHA256: &str =
        "04744f49eae99ab78e0d5c0b603ab218f515ea8cfe5a456d7629ad883a3b6e7d";

    struct Inputs<'a> {
        binary: &'a Path,
        notices: &'a Path,
        output: &'a Path,
        build: &'a str,
        pdf_stage: Option<&'a Path>,
        servo: Option<(&'a Path, &'a str)>,
        engine: Option<(&'a Path, &'a Path)>,
    }

    impl<'a> Inputs<'a> {
        fn parse(args: &'a [OsString]) -> Result<Self> {
            let mut values = BTreeMap::new();
            let mut arguments = args.iter();
            while let Some(flag) = arguments.next() {
                let flag = flag.to_str().ok_or("invalid desktop assembly flag")?;
                if !matches!(
                    flag,
                    "--binary"
                        | "--notices"
                        | "--build-id"
                        | "--output"
                        | "--pdf-stage"
                        | "--servo-stage"
                        | "--servo-receipt-sha256"
                        | "--engine-archive"
                        | "--engine-public-key"
                ) {
                    return Err(format!("unknown desktop assembly flag: {flag}").into());
                }
                let value = arguments
                    .next()
                    .ok_or("desktop assembly flag requires a value")?;
                if values.insert(flag, value).is_some() {
                    return Err(format!("duplicate desktop assembly flag: {flag}").into());
                }
            }
            let get = |flag: &str| {
                values
                    .get(flag)
                    .copied()
                    .ok_or_else(|| format!("missing desktop assembly flag: {flag}"))
            };
            let build = get("--build-id")?
                .to_str()
                .ok_or("invalid desktop build identifier")?;
            if build.is_empty()
                || build.len() > 80
                || !build.as_bytes()[0].is_ascii_alphanumeric()
                || !build
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
            {
                return Err("invalid desktop build identifier".into());
            }
            let servo = match (
                values.get("--servo-stage").copied(),
                values.get("--servo-receipt-sha256").copied(),
            ) {
                (None, None) => None,
                (Some(stage), Some(digest)) => Some((
                    Path::new(stage),
                    digest
                        .to_str()
                        .filter(|digest| super::servo::valid_digest(digest))
                        .ok_or("invalid Servo release receipt SHA-256")?,
                )),
                _ => {
                    return Err(
                        "Servo assembly requires its stage and trusted receipt SHA-256".into(),
                    );
                }
            };
            let engine = match (
                values.get("--engine-archive").copied(),
                values.get("--engine-public-key").copied(),
            ) {
                (None, None) => None,
                (Some(archive), Some(key)) => Some((Path::new(archive), Path::new(key))),
                _ => {
                    return Err(
                        "a bundled engine requires its signed archive and public key".into(),
                    );
                }
            };
            Ok(Self {
                binary: Path::new(get("--binary")?),
                notices: Path::new(get("--notices")?),
                output: Path::new(get("--output")?),
                build,
                pdf_stage: values.get("--pdf-stage").copied().map(Path::new),
                servo,
                engine,
            })
        }
    }

    pub(crate) fn assemble(args: &[OsString]) -> Result {
        let inputs = Inputs::parse(args)?;
        let output_name = inputs
            .output
            .file_name()
            .ok_or("expected a new .app path")?;
        if inputs.output.extension().and_then(|s| s.to_str()) != Some("app") {
            return Err("desktop output must have an .app extension".into());
        }
        let output_dir = inputs
            .output
            .parent()
            .ok_or("desktop output requires a parent")?;
        let parent = open_archive_directory(output_dir)
            .map_err(|error| format!("desktop output parent: {error}"))?;
        match statat(&parent, output_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err("desktop app already exists".into()),
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }

        let notices = super::native_result(bounded_read(
            inputs.notices,
            MAX_ENGINE_ARCHIVE_NOTICE_BYTES,
        ))?;
        let workspace = crate::root();
        let lock = fs::read(workspace.join("Cargo.lock"))?;
        let lock_digest = sha256_hex(&lock);
        let stage = EngineArchiveStage::new(output_dir).map_err(|error| error.to_string())?;
        let app = stage.directory().join("Cate.app");
        let contents = app.join("Contents");
        let macos = contents.join("MacOS");
        let resources = contents.join("Resources");
        fs::create_dir_all(&macos)?;
        fs::create_dir(&resources)?;

        let executable = macos.join("cate-desktop");
        let mut binary = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&executable)?;
        let copied = io::copy(
            &mut super::native_result(regular(inputs.binary))?.take(MAX_ENGINE_BINARY_BYTES + 1),
            &mut binary,
        )?;
        if !(32..=MAX_ENGINE_BINARY_BYTES).contains(&copied) {
            return Err("desktop executable is truncated or exceeds its size limit".into());
        }
        binary.rewind()?;
        let (target, minimum) = super::native_result(mach_o(&mut binary))?;
        let pinned = format!("{}.0", crate::building::macos_minimum()?);
        if minimum != pinned {
            return Err(format!(
                "desktop executable requires macOS {minimum}, not the pinned {pinned}; build it with cargo xtask build-desktop --release"
            )
            .into());
        }
        binary.rewind()?;
        let (_, digest) = sha256_reader(&mut binary)?;
        let digest = sha256_hex_digest(digest);
        verify_notices(&notices, inputs.build, target, &lock_digest, &digest)?;
        binary.set_permissions(fs::Permissions::from_mode(0o755))?;
        binary.sync_all()?;

        let helper = bonjour::stage_helper(&contents, stage.directory(), &executable)?;
        let (_, helper_digest) = sha256_reader(&mut super::native_result(regular(&helper))?)?;
        let mut servo = inputs
            .servo
            .map(|(stage, digest)| {
                super::servo::stage(stage, digest, inputs.build, target, &macos, &resources)
            })
            .transpose()?;
        let pdf_assets = servo
            .as_ref()
            .map_or(PdfAssetBundle::Stock, |host| host.pdf_assets);
        if pdf_assets != PdfAssetBundle::Stock && inputs.pdf_stage.is_none() {
            return Err("the reviewed bounded host requires its paired PDF asset stage".into());
        }
        let pdf = inputs
            .pdf_stage
            .map(|stage| copy_pdf_for_host(stage, &resources.join("pdf"), pdf_assets))
            .transpose()?;
        if let Some(host) = &mut servo {
            host.receipt["browserBroker"] = browser_broker::stage(&contents, target)?;
        }
        let engine = inputs
            .engine
            .map(|(archive, key)| {
                super::engine::stage(&resources, archive, key, inputs.build, target)
            })
            .transpose()?;
        write_file(
            &resources.join("AppIcon.icns"),
            &crate::assets::icon::app_icon()?,
        )?;
        crate::vendor::check()?;
        let option_ext = option_ext_archive(target)?;
        write_covered_sources(
            &workspace,
            &option_ext,
            &resources.join("Covered-Sources.tar.gz"),
        )?;
        write_file(
            &contents.join("Info.plist"),
            info_plist(inputs.build, &minimum).as_bytes(),
        )?;
        write_file(&resources.join("THIRD-PARTY-NOTICES.txt"), &notices)?;
        if fs::read(workspace.join("Cargo.lock"))? != lock {
            return Err("Cargo.lock changed during desktop app assembly".into());
        }
        let helpers = contents.join("Helpers");
        for directory in [&macos, &helpers, &resources, &contents, &app] {
            File::open(directory)?.sync_all()?;
        }
        publish(&app, &parent, output_name)?;
        let mut receipt = serde_json::json!({
            "scope": "unsignedDesktopApp",
            "path": inputs.output.to_str(),
            "pathNative": {"encoding": "unixBytes", "bytes": inputs.output.as_os_str().as_bytes()},
            "build": inputs.build,
            "target": target,
            "preSignExecutableSha256": digest,
            "minimumSystemVersion": minimum,
            "bonjour": {
                "path": format!("Contents/{}", bonjour::HELPER_RELATIVE_PATH),
                "preSignExecutableSha256": sha256_hex_digest(helper_digest),
            },
        });
        if let Some((asset_count, overlay_sha256)) = pdf {
            receipt["pdf"] =
                serde_json::json!({"assetCount": asset_count, "overlaySha256": overlay_sha256});
        }
        if let Some(servo) = servo {
            receipt["servo"] = servo.receipt;
        }
        if let Some(engine) = engine {
            receipt["engineArchive"] = engine;
        }
        println!("{receipt}");
        Ok(())
    }

    fn publish(app: &Path, parent: &File, name: &OsStr) -> Result {
        renameat_with(CWD, app, parent, name, RenameFlags::NOREPLACE)?;
        parent.sync_all().map_err(|error| {
            io::Error::other(format!("app publication durability is unknown: {error}"))
        })?;
        Ok(())
    }

    pub(super) fn write_file(path: &Path, data: &[u8]) -> Result {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }

    fn verify_notices(
        bytes: &[u8],
        build: &str,
        target: &str,
        lock_digest: &str,
        executable_digest: &str,
    ) -> Result {
        let expected = format!(
            "Cate dependency notices\nScope: desktop\nTarget: {target}\nProfile: release\nBuild: {build}\nCargo.lock SHA-256: {lock_digest}\nDesktop SHA-256: {executable_digest}\n\n"
        );
        let content = std::str::from_utf8(bytes)?.strip_prefix(&expected).ok_or(
            "desktop notices do not match the selected release, target, lockfile and executable",
        )?;
        let mut packages = BTreeSet::new();
        for section in content.split("\n===== ") {
            let section = section.strip_prefix("===== ").unwrap_or(section);
            let (heading, terms) = section
                .split_once(" =====\n")
                .ok_or("invalid desktop dependency notice section")?;
            if !packages.insert(heading) || !terms.contains("\n--- ") {
                return Err("duplicate package or missing license text in desktop notices".into());
            }
        }
        let desktop = format!("cate-desktop {PRODUCT}");
        for name in [
            desktop.as_str(),
            "gpui-kit 0.10.0",
            "cbindgen 0.29.4",
            "option-ext 0.2.0",
        ] {
            if !packages.contains(name) {
                return Err(format!("desktop notices omit required package: {name}").into());
            }
        }
        Ok(())
    }

    #[derive(Deserialize)]
    struct CargoPackages {
        packages: Vec<CargoPackage>,
    }

    #[derive(Deserialize)]
    struct CargoPackage {
        name: String,
        version: String,
        source: Option<String>,
        manifest_path: PathBuf,
    }

    fn option_ext_archive(target: &str) -> Result<PathBuf> {
        let metadata: CargoPackages =
            serde_json::from_str(&crate::output(crate::cargo().args([
                "metadata",
                "--offline",
                "--locked",
                "--format-version",
                "1",
                "--filter-platform",
                target,
                "--features",
                crate::building::NATIVE_UI,
            ]))?)?;
        let package = metadata
            .packages
            .into_iter()
            .find(|package| {
                package.name == "option-ext"
                    && package.version == "0.2.0"
                    && package.source.as_deref()
                        == Some("registry+https://github.com/rust-lang/crates.io-index")
            })
            .ok_or("required Option-Ext registry source is absent from the Cargo graph")?;
        let mut parents = package.manifest_path.ancestors();
        let index = parents
            .nth(2)
            .ok_or("invalid Option-Ext registry source path")?;
        let registry = parents.nth(1).ok_or("invalid Cargo registry layout")?;
        let index_name = index
            .file_name()
            .ok_or("missing Cargo registry index name")?;
        Ok(registry.join("cache").join(index_name).join(OPTION_EXT))
    }

    #[derive(Deserialize)]
    struct SourceInventory {
        files: BTreeMap<String, String>,
    }

    fn write_covered_sources(workspace: &Path, option_ext: &Path, path: &Path) -> Result {
        let option_ext = super::native_result(bounded_read(option_ext, 1024 * 1024))?;
        if sha256_hex(&option_ext) != OPTION_EXT_SHA256 {
            return Err("Option-Ext registry archive differs from its pinned digest".into());
        }
        let sources = workspace.join(SOURCES);
        let inventory: SourceInventory =
            serde_json::from_slice(&fs::read(sources.join("provenance.json"))?)?;
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(path)?;
        let mut tar = tar::Builder::new(
            GzBuilder::new()
                .mtime(0)
                .operating_system(255)
                .write(file, Compression::fast()),
        );
        let terms = format!(
            "Corresponding source under MPL-2.0\n\n{CBINDGEN}/ contains the patched build dependency with its license.\nUpstream archive: https://static.crates.io/crates/cbindgen/{CBINDGEN}.crate\nThe published archive SHA-256 is 2ecb53484c9c167ba674026b656d8a27d7657a58e6066aa902bfb1a4aa00ae20.\n\n{OPTION_EXT} is the unmodified upstream release and includes its license.\nUpstream archive: https://static.crates.io/crates/option-ext/{OPTION_EXT}\nSHA-256: {OPTION_EXT_SHA256}\n"
        );
        append(&mut tar, "SOURCE.txt", terms.as_bytes())?;
        append(&mut tar, OPTION_EXT, &option_ext)?;
        let mut license = false;
        let mut manifest = false;
        for (relative, expected) in inventory.files {
            if !relative.starts_with("cbindgen-0.29.4/") {
                continue;
            }
            if Path::new(&relative)
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err("invalid vendored Cbindgen source path".into());
            }
            license |= relative == "cbindgen-0.29.4/LICENSE";
            manifest |= relative == "cbindgen-0.29.4/Cargo.toml";
            let data = super::native_result(bounded_read(&sources.join(&relative), 1024 * 1024))?;
            if sha256_hex(&data) != expected {
                return Err(format!(
                    "vendored Cbindgen source changed during packaging: {relative}"
                )
                .into());
            }
            append(&mut tar, &relative, &data)?;
        }
        if !license || !manifest {
            return Err("Cbindgen manifest or license missing from covered source".into());
        }
        tar.into_inner()?.finish()?.sync_all()?;
        Ok(())
    }

    pub(super) fn append(tar: &mut tar::Builder<impl Write>, path: &str, data: &[u8]) -> Result {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, path, data)?;
        Ok(())
    }

    fn info_plist(build: &str, minimum: &str) -> String {
        let bonjour = bonjour::PLIST_KEYS;
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>cate-desktop</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleIdentifier</key><string>com.cate.app</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Cate</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{PRODUCT}</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>CFBundleURLName</key><string>Web URLs</string>
      <key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array>
    </dict>
    <dict>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>CFBundleURLName</key><string>Cate links</string>
      <key>CFBundleURLSchemes</key><array><string>cate</string></array>
    </dict>
  </array>
  <key>CFBundleVersion</key><string>{PRODUCT}</string>
  <key>CateBuildID</key><string>{build}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>{minimum}</string>
  <key>NSHighResolutionCapable</key><true/>
{bonjour}
</dict>
</plist>
"#
        )
    }

    #[cfg(test)]
    #[path = "phase2_desktop_app_navigation.rs"]
    mod phase2_desktop_app;

    #[cfg(test)]
    mod tests {
        use super::*;
        use cate_test_support::TestRun;

        #[test]
        fn the_bundle_opens_web_urls_like_legacy() {
            let plist = info_plist("fixture", "14.0");
            assert!(plist.contains(
                "<key>CFBundleURLName</key><string>Web URLs</string>\n      <key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array>"
            ));
        }

        #[test]
        fn desktop_assembly_requires_complete_unique_flags_and_a_safe_build_id() {
            let arguments = |build: &str| {
                [
                    "--output",
                    "/private/tmp/Cate.app",
                    "--binary",
                    "cate-desktop",
                    "--build-id",
                    build,
                    "--notices",
                    "notices.txt",
                ]
                .map(OsString::from)
            };
            let valid = arguments("a1.2_fixture+test-build");
            let parsed = Inputs::parse(&valid).unwrap();
            assert_eq!(parsed.build, "a1.2_fixture+test-build");
            assert_eq!(parsed.output, Path::new("/private/tmp/Cate.app"));
            assert_eq!(parsed.binary, Path::new("cate-desktop"));
            assert_eq!(parsed.notices, Path::new("notices.txt"));
            assert_eq!(parsed.pdf_stage, None);
            assert_eq!(parsed.servo, None);
            assert_eq!(parsed.engine, None);
            let mut with_engine = valid.to_vec();
            with_engine.extend(["--engine-archive", "target/archive"].map(OsString::from));
            assert!(Inputs::parse(&with_engine).is_err());
            with_engine.extend(["--engine-public-key", "target/key.spki"].map(OsString::from));
            assert_eq!(
                Inputs::parse(&with_engine).unwrap().engine,
                Some((Path::new("target/archive"), Path::new("target/key.spki")))
            );
            let mut with_pdf = valid.to_vec();
            with_pdf.extend(["--pdf-stage", "target/staged-pdf"].map(OsString::from));
            assert_eq!(
                Inputs::parse(&with_pdf).unwrap().pdf_stage,
                Some(Path::new("target/staged-pdf"))
            );
            let mut with_servo = valid.to_vec();
            with_servo.extend(["--servo-stage", "target/staged-servo"].map(OsString::from));
            assert!(Inputs::parse(&with_servo).is_err());
            with_servo.extend([
                "--servo-receipt-sha256".into(),
                OsString::from("a".repeat(64)),
            ]);
            assert_eq!(
                Inputs::parse(&with_servo).unwrap().servo,
                Some((Path::new("target/staged-servo"), "a".repeat(64).as_str()))
            );
            assert!(Inputs::parse(&with_pdf[..with_pdf.len() - 1]).is_err());
            with_pdf.extend(["--pdf-stage", "target/another-pdf"].map(OsString::from));
            assert!(Inputs::parse(&with_pdf).is_err());
            assert!(Inputs::parse(&arguments(&"a".repeat(80))).is_ok());
            for invalid in ["", "+first", "root/child", "line\nbreak", "x<&", "β"] {
                assert!(Inputs::parse(&arguments(invalid)).is_err(), "{invalid}");
            }
            assert!(Inputs::parse(&arguments(&"a".repeat(81))).is_err());
            assert!(Inputs::parse(&valid[..6]).is_err());
            assert!(Inputs::parse(&valid[..7]).is_err());
            let mut duplicate = valid.clone().to_vec();
            duplicate.extend(["--notices", "replacement.txt"].map(OsString::from));
            assert!(Inputs::parse(&duplicate).is_err());
            let mut unknown = valid;
            unknown[6] = "--manifest".into();
            assert!(Inputs::parse(&unknown).is_err());
        }

        #[test]
        fn desktop_notice_header_and_native_packages_must_match() {
            let notices = format!(
                "Cate dependency notices\nScope: desktop\nTarget: aarch64-apple-darwin\nProfile: release\nBuild: example\nCargo.lock SHA-256: lock\nDesktop SHA-256: binary\n\n===== cate-desktop {PRODUCT} =====\n\n--- LICENSE ---\nTerms\n\n===== gpui-kit 0.10.0 =====\n\n--- LICENSE ---\nTerms\n\n===== cbindgen 0.29.4 =====\n\n--- LICENSE ---\nTerms\n\n===== option-ext 0.2.0 =====\n\n--- LICENSE ---\nTerms\n"
            );
            let check = |report: &str| {
                verify_notices(
                    report.as_bytes(),
                    "example",
                    "aarch64-apple-darwin",
                    "lock",
                    "binary",
                )
            };
            check(&notices).unwrap();
            for (old, invalid) in [
                ("Scope: desktop", "Scope: workspace"),
                ("aarch64", "x86_64"),
                ("Profile: release", "Profile: dev"),
                ("Build: example", "Build: stale"),
                ("256: lock", "256: stale-lock"),
                ("256: binary", "256: stale-binary"),
                ("gpui-kit 0.10.0", "gpui-kit 0.10.1"),
                ("option-ext 0.2.0", "cbindgen 0.29.4"),
                ("--- LICENSE ---", "licenses omitted"),
            ] {
                assert!(check(&notices.replace(old, invalid)).is_err(), "{invalid}");
            }
        }

        #[test]
        fn recognizes_only_a_thin_executable_with_macos_commands() {
            fn executable(cpu: u32, platform: u32) -> Vec<u8> {
                [
                    0xfeed_facf_u32,
                    cpu,
                    0,
                    2,
                    2,
                    48,
                    0,
                    0,
                    0x32,
                    24,
                    platform,
                    0x000e_0201,
                    0,
                    0,
                    0x8000_0028,
                    24,
                    80,
                    0,
                    0,
                    0,
                ]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect()
            }
            for (cpu, target) in [
                (0x0100_000c, "aarch64-apple-darwin"),
                (0x0100_0007, "x86_64-apple-darwin"),
            ] {
                let bytes = executable(cpu, 1);
                assert_eq!(
                    mach_o(&mut bytes.as_slice()).unwrap(),
                    (target, "14.2.1".into())
                );
                assert!(mach_o(&mut &bytes[..bytes.len() - 1]).is_err());
                assert!(mach_o(&mut executable(cpu, 2).as_slice()).is_err());
            }
        }

        #[test]
        fn bundle_publication_never_replaces_an_existing_name() {
            let fixture = TestRun::new().unwrap();
            let root = fixture.root().canonicalize().unwrap();
            let parent = open_archive_directory(&root).unwrap();
            let stage = root.join("staged");
            let output = root.join("Cate.app");
            fs::create_dir(&stage).unwrap();
            fs::create_dir(&output).unwrap();
            let name = output.file_name().unwrap();
            assert!(publish(&stage, &parent, name).is_err());
            assert!(stage.is_dir());
            fs::remove_dir(&output).unwrap();
            publish(&stage, &parent, name).unwrap();
            assert!(output.is_dir());
            assert!(!stage.exists());
        }
    }
}
