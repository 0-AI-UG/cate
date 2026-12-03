use crate::{Result, cargo, json_file, output};
use std::process::Command;

pub fn check(args: &[String]) -> Result {
    if !args.is_empty() && args != ["--native"] && args != ["--mobile"] {
        return Err("doctor expects no arguments, --native or --mobile".into());
    }
    let mut missing = Vec::new();
    let mut probe = |label: &str, command: &mut Command| match output(command) {
        Ok(value) => println!(
            "OK {label}: {}",
            value.lines().next().unwrap_or("available")
        ),
        Err(error) => {
            eprintln!("MISSING {label}: {error}");
            missing.push(label.to_owned());
        }
    };
    probe("Rust", Command::new("rustc").arg("--version"));
    probe("Cargo", cargo().arg("--version"));
    probe("rustfmt", cargo().args(["fmt", "--version"]));
    probe("clippy", cargo().args(["clippy", "--version"]));
    probe("Git", Command::new("git").arg("--version"));
    probe(
        "cargo-deny (install via cargo xtask setup)",
        cargo().args(["deny", "--version"]),
    );
    if cfg!(windows) {
        probe(
            "MSVC compiler (use a Visual Studio developer shell)",
            Command::new("where.exe").arg("cl.exe"),
        );
    } else {
        probe("native compiler", Command::new("cc").arg("--version"));
    }
    if !args.is_empty() {
        if cfg!(target_os = "macos") {
            probe("Xcode", Command::new("xcodebuild").arg("-version"));
            probe(
                "macOS SDK",
                Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"]),
            );
            if args == ["--mobile"] {
                probe("XcodeGen", Command::new("xcodegen").arg("--version"));
                probe(
                    "iOS simulator SDK",
                    Command::new("xcrun").args(["--sdk", "iphonesimulator", "--show-sdk-version"]),
                );
            }
        } else if cfg!(target_os = "linux") {
            for package in ["egl", "fontconfig", "xkbcommon", "wayland-client", "x11"] {
                probe(
                    package,
                    Command::new("pkg-config").args(["--modversion", package]),
                );
            }
        }
        // Until real surfaces exist, permissions/Servo prerequisites cannot be certified.
        missing.push(
            "pinned GPUI/Servo integrations and graphical permission probes are pending".into(),
        );
        if args == ["--mobile"] {
            missing.push("UniFFI/Xcode target generation is pending".into());
        }
    }
    #[cfg(target_os = "macos")]
    if !args.is_empty() {
        match offline_metal() {
            Ok(()) => {
                println!("OK offline Metal compiler and linker: built a macOS shader library")
            }
            Err(error) => {
                eprintln!("MISSING offline Metal compiler and linker: {error}");
                missing.push("offline Metal compiler and linker".into());
            }
        }
    }
    let expected = json_file("config/tools.json")?;
    let rust = output(Command::new("rustc").arg("--version"))?;
    if !rust.starts_with(&format!(
        "rustc {} ",
        expected["rust"].as_str().ok_or("missing toolchain pin")?
    )) {
        missing.push("active Rust does not match config/tools.json".into());
    }
    let deny = output(cargo().args(["deny", "--version"])).unwrap_or_default();
    if deny.trim()
        != format!(
            "cargo-deny {}",
            expected["cargo_deny"]
                .as_str()
                .ok_or("missing cargo-deny pin")?
        )
    {
        missing.push("cargo-deny does not match config/tools.json; run cargo xtask setup".into());
    }
    if missing.is_empty() {
        println!("Core bootstrap prerequisites passed");
        Ok(())
    } else {
        Err(format!("prerequisites incomplete:\n- {}", missing.join("\n- ")).into())
    }
}

#[cfg(target_os = "macos")]
fn offline_metal() -> Result {
    use std::{ffi::OsString, fs, io::Read};

    let target = crate::root().join("target");
    fs::create_dir_all(&target)?;
    let mut nonce = [0; 16];
    cate_foundation::fill_random(&mut nonce)?;
    let directory = target.join(format!("doctor-metal-{:032x}", u128::from_le_bytes(nonce)));
    fs::create_dir(&directory)?;
    let result = (|| -> Result {
        let source = directory.join("probe.metal");
        let object = directory.join("probe.air");
        let library = directory.join("probe.metallib");
        fs::write(&source, b"#include <metal_stdlib>\nusing namespace metal;\nfragment float4 cate_probe() { return float4(1.0); }\n")?;
        let mut cache = OsString::from("-fmodules-cache-path=");
        cache.push(directory.join("modules"));
        // SDK-qualified lookup can select Xcode's launcher instead of the
        // downloadable Metal toolchain. Use the selected toolchain directly.
        output(
            Command::new("xcrun")
                .env_remove("SDKROOT")
                .arg("metal")
                .arg(cache)
                .arg("-c")
                .arg(source)
                .arg("-o")
                .arg(&object),
        )?;
        output(
            Command::new("xcrun")
                .env_remove("SDKROOT")
                .arg("metallib")
                .arg(object)
                .arg("-o")
                .arg(&library),
        )?;
        let mut magic = [0; 4];
        fs::File::open(library)?.read_exact(&mut magic)?;
        if &magic != b"MTLB" {
            return Err("Metal linker output is missing its library signature".into());
        }
        Ok(())
    })();
    let cleanup = fs::remove_dir_all(directory);
    result?;
    cleanup?;
    Ok(())
}
