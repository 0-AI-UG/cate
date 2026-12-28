//! The app inside the app that shows pages: Cate's browser host, Chromium and
//! the helper apps Chromium starts its processes from.
use super::macos::write_file;
use crate::{Result, building, cargo, run};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const BUNDLE: &str = "Helpers/CateBrowser.app";
pub(crate) const HOST: &str = "Helpers/CateBrowser.app/Contents/MacOS/cate-browser-host";
const NAME: &str = "cate-browser-host";
const IDENTIFIER: &str = "com.cate.app.beta.browser";
const FRAMEWORK: &str = "Chromium Embedded Framework.framework";
/// Chromium picks the helper by the work of the process.
const HELPERS: [&str; 5] = ["", " (Alerts)", " (GPU)", " (Plugin)", " (Renderer)"];

/// The programs of a browser host that shows pages.
pub(crate) struct Built {
    pub(crate) host: PathBuf,
    pub(crate) helper: PathBuf,
}

/// The browser host of a development app, or `None` where Chromium is not
/// pinned for this Mac.
pub(crate) fn build_for_development() -> Result<Option<Built>> {
    if building::browser_engine::pinned(&crate::host()?)? {
        build(false).map(Some)
    } else {
        Ok(None)
    }
}

/// Builds the browser host with the pinned Chromium.
pub(crate) fn build(release: bool) -> Result<Built> {
    building::browser_engine::fetch(&crate::host()?)?;
    let mut command = cargo();
    command.args(["build", "--features", "cate-browser/chromium"]);
    if release {
        command.arg("--release");
    }
    let mut built = building::binaries(
        command,
        None,
        &["cate-browser"],
        &[NAME, "cate-browser-helper"],
    )?;
    let mut take = |name: &str| {
        built
            .remove(name)
            .ok_or("Cargo did not report the browser host")
    };
    Ok(Built {
        host: take(NAME)?,
        helper: take("cate-browser-helper")?,
    })
}

pub(crate) fn stage(contents: &Path, built: &Built) -> Result<PathBuf> {
    let engine = building::browser_engine::directory(&crate::host()?)?
        .ok_or("Chromium is missing. Run cargo xtask browser-engine")?;
    let bundle = contents.join(BUNDLE);
    let nested = bundle.join("Contents");
    let frameworks = nested.join("Frameworks");
    fs::create_dir_all(&frameworks)?;
    app(&bundle, NAME, IDENTIFIER, &built.host)?;
    // A clone takes no room of its own.
    run(Command::new("/bin/cp")
        .args(["-Rc"])
        .arg(engine.join("Release").join(FRAMEWORK))
        .arg(&frameworks))?;
    let resources = nested.join("Resources");
    fs::create_dir_all(&resources)?;
    for notice in ["LICENSE.txt", "CREDITS.html"] {
        fs::copy(
            engine.join(notice),
            resources.join(format!("Chromium-{notice}")),
        )?;
    }
    for kind in HELPERS {
        let name = format!("{NAME} Helper{kind}");
        let suffix = kind.trim_matches([' ', '(', ')']).to_ascii_lowercase();
        let identifier = [IDENTIFIER, "helper", &suffix]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(".");
        app(
            &frameworks.join(format!("{name}.app")),
            &name,
            &identifier,
            &built.helper,
        )?;
    }
    Ok(bundle)
}

/// What to sign, innermost first.
pub(crate) fn signed_parts(contents: &Path) -> Vec<PathBuf> {
    let bundle = contents.join(BUNDLE);
    let frameworks = bundle.join("Contents/Frameworks");
    let framework = frameworks.join(FRAMEWORK);
    let mut parts = ["libcef_sandbox", "libvk_swiftshader", "libvulkan"]
        .map(|library| framework.join(format!("Libraries/{library}.dylib")))
        .into_iter()
        .filter(|library| library.is_file())
        .collect::<Vec<_>>();
    parts.push(framework);
    parts.extend(HELPERS.map(|kind| frameworks.join(format!("{NAME} Helper{kind}.app"))));
    parts.push(bundle);
    parts
}

fn app(bundle: &Path, name: &str, identifier: &str, program: &Path) -> Result {
    let contents = bundle.join("Contents");
    let programs = contents.join("MacOS");
    fs::create_dir_all(&programs)?;
    let executable = programs.join(name);
    fs::copy(program, &executable)?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    write_file(
        &contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>{name}</string>
  <key>CFBundleIdentifier</key><string>{identifier}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>{name}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>{}</string>
  <key>LSBackgroundOnly</key><true/>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
"#,
            env!("CARGO_PKG_VERSION")
        )
        .as_bytes(),
    )
}
