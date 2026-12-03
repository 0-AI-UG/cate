use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
        || env::var_os("CARGO_FEATURE_NATIVE_UI").is_none()
    {
        return;
    }

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("desktop manifest"));
    let source = manifest.join("../../native/browser-broker");
    for name in ["client.h", "client.m", "signing.h"] {
        println!("cargo:rerun-if-changed={}", source.join(name).display());
    }
    for key in ["DEVELOPER_DIR", "SDKROOT"] {
        println!("cargo:rerun-if-env-changed={key}");
    }

    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("unsupported macOS browser broker architecture: {other:?}"),
    };
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("desktop native output directory"));
    let object = output.join("browser_broker_client.o");
    let archive = output.join("libcate_browser_broker_client.a");
    run(Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang",
            "-arch",
            arch,
            "-mmacosx-version-min=12.0",
            "-fobjc-arc",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-c",
        ])
        .arg(source.join("client.m"))
        .arg("-o")
        .arg(&object));
    run(Command::new("xcrun")
        .args(["--sdk", "macosx", "libtool", "-static", "-o"])
        .arg(archive)
        .arg(object));

    println!("cargo:rustc-link-search=native={}", output.display());
    println!("cargo:rustc-link-lib=static=cate_browser_broker_client");
    for framework in [
        "CoreFoundation",
        "CoreVideo",
        "Foundation",
        "IOSurface",
        "Security",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=bsm");
    println!("cargo:rustc-link-lib=objc");
}

fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|error| panic!("could not run {command:?}: {error}"));
    assert!(status.success(), "{command:?} failed: {status}");
}
