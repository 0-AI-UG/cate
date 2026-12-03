use super::{Result, native_result};
use cate_foundation::macos_app_update::{mach_o, regular};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const PLIST_KEYS: &str = r#"  <key>NSBonjourServices</key>
  <array><string>_cate-direct._udp</string></array>
  <key>NSLocalNetworkUsageDescription</key>
  <string>Cate uses the local network to find and reconnect to paired workspaces.</string>"#;

pub(crate) const HELPER_RELATIVE_PATH: &str = "Helpers/cate-bonjour";

pub(crate) fn stage_helper(contents: &Path, scratch: &Path, desktop: &Path) -> Result<PathBuf> {
    let mut desktop = native_result(regular(desktop))?;
    let (target, minimum) = native_result(mach_o(&mut desktop))?;
    let contents = contents.canonicalize()?;
    let helper = contents.join(HELPER_RELATIVE_PATH);
    fs::create_dir(helper.parent().expect("helper has a parent"))?;
    let cache = scratch.canonicalize()?.join("swift-cache");
    build_helper(&helper, &cache, Some((target, &minimum)))?;
    let executable = native_result(regular(&helper))?;
    executable.set_permissions(fs::Permissions::from_mode(0o755))?;
    executable.sync_all()?;
    Ok(helper)
}

pub(crate) fn build_helper(
    helper: &Path,
    cache: &Path,
    deployment: Option<(&str, &str)>,
) -> Result {
    let mut command = Command::new("/usr/bin/xcrun");
    command.args([
        "--sdk",
        "macosx",
        "swiftc",
        "-swift-version",
        "6",
        "-warnings-as-errors",
    ]);
    if let Some((target, minimum)) = deployment {
        let arch = match target {
            "aarch64-apple-darwin" => "arm64",
            "x86_64-apple-darwin" => "x86_64",
            _ => return Err("unsupported macOS target for the Bonjour helper".into()),
        };
        command.args(["-target", &format!("{arch}-apple-macosx{minimum}")]);
    }
    crate::run(
        command
            .arg("-module-cache-path")
            .arg(cache)
            .arg("-o")
            .arg(helper)
            .args([
                "native/bonjour/main.swift",
                "native/bonjour/browse.swift",
                "native/bonjour/registration.swift",
            ]),
    )?;
    if let Some((target, minimum)) = deployment {
        let mut executable = native_result(regular(helper))?;
        let (actual_target, actual_minimum) = native_result(mach_o(&mut executable))?;
        if (actual_target, actual_minimum.as_str()) != (target, minimum) {
            return Err(
                "Bonjour helper target or deployment version differs from the desktop".into(),
            );
        }
    }
    Ok(())
}
