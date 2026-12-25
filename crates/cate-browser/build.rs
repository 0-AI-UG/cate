//! Compiles the loader of the pinned Chromium and the macOS side of the host.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_CHROMIUM").is_none()
        || env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
    {
        return;
    }
    assert_eq!(
        env::var("CARGO_CFG_TARGET_ARCH").as_deref(),
        Ok("aarch64"),
        "the pinned Chromium is for Apple silicon"
    );
    let workspace = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let engine = engine(&workspace);
    let native = workspace.join("native/browser-host");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let loader = engine.join("libcef_dll/wrapper/libcef_dll_dylib.cc");
    for path in [&loader, &native.join("host.h"), &native.join("host.m")] {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let compile = |language: &[&str], source: &Path, name: &str| {
        let object = output.join(name);
        run(Command::new("xcrun")
            .args(["--sdk", "macosx", "clang", "-arch", "arm64"])
            .args(["-mmacosx-version-min=12.0", "-O2", "-Wall", "-Werror"])
            .args(language)
            .arg("-I")
            .arg(&engine)
            .arg("-c")
            .arg(source)
            .arg("-o")
            .arg(&object));
        object
    };
    let version = format!("-DCEF_API_VERSION={}", api_version(&engine));
    let objects = [
        compile(
            &[
                "-std=c++20",
                "-fno-exceptions",
                "-fno-rtti",
                "-DWRAPPING_CEF_SHARED",
                "-Wno-undefined-var-template",
                &version,
            ],
            &loader,
            "loader.o",
        ),
        compile(&["-fobjc-arc", "-Wextra"], &native.join("host.m"), "host.o"),
    ];
    let archive = output.join("libcate_browser_host_native.a");
    let _ = fs::remove_file(&archive);
    run(Command::new("xcrun")
        .args(["--sdk", "macosx", "libtool", "-static", "-o"])
        .arg(&archive)
        .args(&objects));
    println!("cargo:rustc-link-search=native={}", output.display());
    println!("cargo:rustc-link-lib=static=cate_browser_host_native");
    for framework in ["AppKit", "CoreVideo", "IOSurface", "Metal", "Security"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=c++");
}

/// `cargo xtask browser-engine` leaves the checked archive here.
fn engine(workspace: &Path) -> PathBuf {
    let pin = workspace.join("config/browser-engine.json");
    println!("cargo:rerun-if-changed={}", pin.display());
    let pin = fs::read_to_string(pin).expect("read the browser engine pin");
    let name = pin
        .split_once("\"archive\": \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .expect("a pinned browser engine archive")
        .0;
    let engine = workspace.join("target/cef").join(name);
    let checked = engine.join("checked");
    println!("cargo:rerun-if-changed={}", checked.display());
    assert!(
        checked.is_file(),
        "Chromium is missing. Run cargo xtask browser-engine"
    );
    engine.canonicalize().expect("resolve the browser engine")
}

/// The newest stable interface of the archive, which the binding also asks for.
fn api_version(engine: &Path) -> String {
    fs::read_to_string(engine.join("include/cef_api_versions.h"))
        .expect("read the Chromium interface versions")
        .lines()
        .find_map(|line| line.strip_prefix("#define CEF_API_VERSION_LAST CEF_API_VERSION_"))
        .expect("a stable Chromium interface version")
        .trim()
        .to_owned()
}

fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|error| panic!("could not run {command:?}: {error}"));
    assert!(status.success(), "{command:?} failed: {status}");
}
