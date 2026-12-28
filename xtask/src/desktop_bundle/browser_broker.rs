use super::{Result, macos::write_file, native_result};
use cate_foundation::{
    macos_app_update::{mach_o, regular},
    sha256_hex_digest, sha256_reader,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Seek,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
};

const BUNDLE_PATH: &str = "XPCServices/CateBrowserBroker.xpc";
const EXECUTABLE: &str = "cate-browser-broker";
const IDENTIFIER: &str = "com.cate.app.beta.browser-broker";
const MINIMUM: &str = "12.0.0";

pub(crate) fn stage(contents: &Path, target: &str) -> Result<Value> {
    let deployment = deployment_target(target)?;
    let contents = contents.canonicalize()?;
    let services = contents.join("XPCServices");
    let bundle = contents.join(BUNDLE_PATH);
    let nested_contents = bundle.join("Contents");
    let macos = nested_contents.join("MacOS");
    for directory in [&services, &bundle, &nested_contents, &macos] {
        fs::create_dir(directory)?;
    }
    let executable = macos.join(EXECUTABLE);
    crate::run(
        Command::new("/usr/bin/xcrun")
            .args([
                "--sdk",
                "macosx",
                "clang",
                "-fobjc-arc",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-target",
                &deployment,
                "native/browser-broker/main.m",
                "-framework",
                "Foundation",
                "-framework",
                "Security",
                "-o",
            ])
            .arg(&executable),
    )?;

    let mut binary = native_result(regular(&executable))?;
    verify_executable(&mut binary, target)?;
    binary.rewind()?;
    let (_, digest) = sha256_reader(&mut binary)?;
    binary.set_permissions(fs::Permissions::from_mode(0o755))?;
    binary.sync_all()?;
    write_file(&nested_contents.join("Info.plist"), info_plist().as_bytes())?;
    for directory in [&macos, &nested_contents, &bundle, &services] {
        File::open(directory)?.sync_all()?;
    }
    Ok(json!({
        "path": format!("Contents/{BUNDLE_PATH}/Contents/MacOS/{EXECUTABLE}"),
        "preSignExecutableSha256": sha256_hex_digest(digest),
    }))
}

fn deployment_target(target: &str) -> Result<String> {
    let arch = match target {
        "aarch64-apple-darwin" => "arm64",
        "x86_64-apple-darwin" => "x86_64",
        _ => return Err("unsupported macOS target for the browser broker".into()),
    };
    Ok(format!("{arch}-apple-macosx{MINIMUM}"))
}

fn verify_executable(reader: &mut impl std::io::Read, target: &str) -> Result {
    let (actual, minimum) = native_result(mach_o(reader))?;
    if actual != target || minimum != MINIMUM {
        return Err(
            "browser broker Mach-O target or deployment version differs from its stage".into(),
        );
    }
    Ok(())
}

fn info_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>{EXECUTABLE}</string>
  <key>CFBundleIdentifier</key><string>{IDENTIFIER}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundlePackageType</key><string>XPC!</string>
  <key>CFBundleVersion</key><string>{}</string>
  <key>LSMinimumSystemVersion</key><string>{MINIMUM}</string>
  <key>XPCService</key>
  <dict>
    <key>ServiceType</key><string>Application</string>
  </dict>
</dict>
</plist>
"#,
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::sha256_hex;
    use cate_test_support::TestRun;

    #[test]
    fn browser_broker_stage_matches_both_desktop_targets() {
        let fixture = TestRun::new().unwrap();
        for target in ["aarch64-apple-darwin", "x86_64-apple-darwin"] {
            let app = fixture.root().join(target);
            let contents = app.join("Contents");
            fs::create_dir_all(&contents).unwrap();
            let receipt = stage(&contents, target).unwrap();
            let path =
                "Contents/XPCServices/CateBrowserBroker.xpc/Contents/MacOS/cate-browser-broker";
            let executable = app.join(path);
            assert_eq!(receipt["path"], path);
            assert_eq!(
                receipt["preSignExecutableSha256"],
                sha256_hex(&fs::read(&executable).unwrap())
            );
            let mut binary = File::open(executable).unwrap();
            assert_eq!(
                native_result(mach_o(&mut binary)).unwrap(),
                (target, "12.0.0".into())
            );
            let plist = contents.join("XPCServices/CateBrowserBroker.xpc/Contents/Info.plist");
            for (key, expected) in [
                ("CFBundleExecutable", "cate-browser-broker"),
                ("CFBundleIdentifier", "com.cate.app.beta.browser-broker"),
                ("CFBundlePackageType", "XPC!"),
                ("LSMinimumSystemVersion", "12.0.0"),
                ("XPCService.ServiceType", "Application"),
            ] {
                let actual = crate::output(
                    Command::new("/usr/bin/plutil")
                        .args(["-extract", key, "raw", "-o", "-"])
                        .arg(&plist),
                )
                .unwrap();
                assert_eq!(actual.trim(), expected, "{key}");
            }
        }
    }
}
