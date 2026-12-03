# Platform setup

Install rustup from https://rustup.rs/ and Git. This checkout pins Rust 1.100.0
with rustfmt, clippy and llvm-tools-preview. `cargo xtask setup` installs
cargo-deny 0.21.0 with its own locked dependencies. Review config/tools.json when
updating tools; never make CI use an unpinned latest tool.

## macOS

The headless scaffold needs Command Line Tools (`xcode-select --install`).
GPUI/Servo and iOS work will require full Xcode and its Metal/iOS SDKs. Select the
full developer directory and accept its license through Apple's normal tools.
The default developer selection on this machine is Command Line Tools. Full
Xcode 26.5 and its macOS SDK are also present; select them per command with
`DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer` without changing the
machine-wide selection. The offline Metal Toolchain component is absent: locating
Xcode's `metal` launcher is not proof that the compiler can run. Doctor executes
`xcrun metal --version` and reports that failure explicitly. A candidate GPUI Kit
runtime-shader build compiled without the offline component, but its dependency
audit failed and no native window/permission gate has been certified. See the
native audit in [Rust design](rust-rewrite.md). Run `cargo xtask doctor --native`
or `--mobile` for diagnostics; these native gates remain nonzero.
XcodeGen and iOS target setup will be pinned when the first native project lands.

## Windows

Install Visual Studio Build Tools with Desktop development with C++ and a Windows
SDK. Run from a developer shell so cl.exe/link.exe are discoverable. Use the
x86_64-pc-windows-msvc Rust toolchain. Real focus, IME and accessibility tests need
an interactive desktop session; a service session does not qualify.

## Linux

Install the distribution's C/C++ build tools, linker and pkg-config. GPUI/Servo
will additionally require their reviewed native dependency sets (including EGL,
fontconfig, xkbcommon and display integrations); doctor probes common packages but
cannot certify those integrations yet. X11 and Wayland native tests will run in
separate logged-in graphical sessions. Headless containers cannot certify input.

## Cross targets and engine-only hosts

The advertised triples are recorded in config/release.json. Install a needed
Rust target with `rustup target add <triple>` and the platform linker/SDK before
cross-compiling. `build-engine` never selects GPUI, Servo, desktop, browser or mobile
packages. Minimum OS/ABI versions and native tool pins are pending; the scaffold
makes no claim that a release artifact supports those minimum versions yet.

The iOS bridge requires a macOS host. Run `cargo xtask doctor --mobile`; bridge
binding generation, XCFramework packaging and simulator tests are pending.
