#!/bin/bash
set -euo pipefail

usage() {
    printf 'Usage: %s [--store-only|--host-only|--policy|--candidate-policy|--candidate-host-probe|--candidate-simulator-probe|--candidate-xcframework-probe|--candidate-app-probe|--candidate-source-review]\n' "$0" >&2
    printf '       %s --verify-candidate-source-review <bundle>\n' "$0" >&2
}

fixture=$(cd "$(dirname "$0")" && pwd -P)
if [[ "${1:-}" == --verify-candidate-source-review ]]; then
    if [[ $# -ne 2 ]]; then
        usage
        exit 2
    fi
    exec python3 "$fixture/candidate/source-review.py" --verify "$2"
fi
case "${1:-}" in
    ''|--store-only|--host-only|--policy|--candidate-policy|--candidate-host-probe|--candidate-simulator-probe|--candidate-xcframework-probe|--candidate-app-probe|--candidate-source-review) ;;
    *) usage; exit 2 ;;
esac
if [[ $# -gt 1 || $(uname -m) != arm64 || $(uname -s) != Darwin ]]; then
    usage
    exit 2
fi

root=$(cd "$fixture/../../.." && pwd -P)
mkdir -p "$root/target"
if [[ "${1:-}" == --policy || "${1:-}" == --candidate-policy || "${1:-}" == --candidate-host-probe ||
      "${1:-}" == --candidate-simulator-probe || "${1:-}" == --candidate-xcframework-probe ||
      "${1:-}" == --candidate-app-probe ]]; then
    exec /bin/bash "$fixture/policy.sh" "$root" "$1"
fi
if [[ "${1:-}" == --candidate-source-review ]]; then
    exec python3 "$fixture/candidate/source-review.py"
fi
scratch=$(mktemp -d "$root/target/mobile-uniffi.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT

if [[ "${1:-}" == --store-only ]]; then
    xcrun --sdk macosx swiftc -swift-version 6 -parse-as-library -warnings-as-errors \
        -module-cache-path "$scratch/modules-macosx" \
        "$root/ios/App/PairedWorkspaceStore.swift" "$root/ios/App/DeviceIdentityStore.swift" \
        "$root/ios/App/DirectEnrollmentOwner.swift" "$fixture/PairedWorkspaceStoreFixture.swift" \
        -o "$scratch/store-fixture"
    "$scratch/store-fixture"
    exit
fi

clone="$scratch/workspace"
mkdir "$clone"
cp -cR "$root"/{Cargo.toml,Cargo.lock,rust-toolchain.toml,crates,third_party,xtask} "$clone/"
cp "$clone/Cargo.lock" "$scratch/base.lock"
python3 "$fixture/setup-bridge.py" "$clone/crates/cate-mobile"
mkdir -p "$clone/crates/cate-mobile/src/bin"
cat > "$clone/crates/cate-mobile/src/bin/mobile_bindgen.rs" <<'RS'
fn main() {
    uniffi::uniffi_bindgen_swift();
}
RS

python3 - "$clone" "$fixture/crate-sha256.txt" <<'PY'
from pathlib import Path
import sys

workspace = Path(sys.argv[1])
pins = dict((name, version) for name, version, digest in
            (line.split() for line in Path(sys.argv[2]).read_text().splitlines()))
manifest = workspace / "Cargo.toml"
original = manifest.read_text()
index = original.index("\n[patch.crates-io]\n")
dependency = f'uniffi = {{ version = "={pins["uniffi"]}", default-features = false }}\n'
manifest.write_text(original[:index] + dependency + original[index:])

mobile = workspace / "crates/cate-mobile"
manifest = mobile / "Cargo.toml"
original = manifest.read_text()
index = original.index("\n[lib]\n")
manifest.write_text(original[:index] + """uniffi.workspace = true

[features]
binding-probe = ["uniffi/cli"]

[[bin]]
name = "cate-mobile-bindgen"
path = "src/bin/mobile_bindgen.rs"
required-features = ["binding-probe"]
""" + original[index:])
PY

cd "$clone"
export CARGO_HOME="${CATE_MOBILE_PROBE_CARGO_HOME:-$scratch/cargo}"
export CARGO_TARGET_DIR="${CATE_MOBILE_PROBE_BUILD_DIR:-$scratch/build}"
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cargo fetch
python3 - "$fixture/crate-sha256.txt" "$scratch/base.lock" "$clone/Cargo.lock" <<'PY'
from pathlib import Path
import re
import sys

def registry_packages(file):
    packages = {}
    for block in Path(file).read_text().split("[[package]]")[1:]:
        fields = dict(re.findall(r'^(\w+) = "([^"]+)"$', block, re.M))
        if "checksum" in fields:
            packages[(fields["name"], fields["version"])] = (
                fields["source"], fields["checksum"])
    return packages

expected_source = "registry+https://github.com/rust-lang/crates.io-index"
expected = {(name, version): (expected_source, digest) for name, version, digest in
            (line.split() for line in Path(sys.argv[1]).read_text().splitlines())}
base, found = (registry_packages(file) for file in sys.argv[2:])
changed = {key: value for key, value in found.items() if base.get(key) != value}
for key in expected:
    if found.get(key) != expected[key]:
        raise SystemExit(f"unexpected iOS probe package source or digest: {key}")
if not changed.keys() <= expected.keys():
    raise SystemExit(f"unpinned iOS probe packages: {sorted(changed.keys() - expected.keys())}")
PY

cargo build --locked -p cate-mobile --features binding-probe
generated="$scratch/generated"
mkdir "$generated"
"$CARGO_TARGET_DIR/debug/cate-mobile-bindgen" "$CARGO_TARGET_DIR/debug/libcate_mobile.dylib" \
    "$generated" --swift-sources --headers --modulemap --module-name cate_mobileFFI \
    --modulemap-filename module.modulemap

source "$fixture/simulator.sh"

if [[ "${1:-}" == --host-only ]]; then
    compile_swift "$fixture" "$scratch" "$generated" macosx NavigationFixture.swift "$CARGO_TARGET_DIR/debug/libcate_mobile.dylib" \
        -Xlinker -rpath -Xlinker "$CARGO_TARGET_DIR/debug" -o "$scratch/host-fixture"
    run_host_fixture "$scratch" "$scratch/host-fixture"
    exit
fi

prepare_ios_targets "$scratch" aarch64-apple-ios-sim
IPHONEOS_DEPLOYMENT_TARGET=26.0 cargo rustc --locked -p cate-mobile \
    --target aarch64-apple-ios-sim --lib --crate-type staticlib
run_navigation_simulator "$root" "$fixture" "$scratch" \
    "$CARGO_TARGET_DIR/aarch64-apple-ios-sim/debug/libcate_mobile.a" mobile-navigation
