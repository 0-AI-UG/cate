#!/bin/bash
set -euo pipefail

root=$1
mode=${2:---policy}
fixture="$root/ios/fixtures/uniffi"
cd "$root"

verify_policy_environment() (
    read -r deny_version advisory_revision < <(python3 - "$root/config/tools.json" <<'PY'
import json
import sys

with open(sys.argv[1]) as file:
    tools = json.load(file)
print(tools["cargo_deny"], tools["advisory_db"]["revision"])
PY
)
    [[ $(cargo deny --version) == "cargo-deny $deny_version" ]] || {
        printf 'Cargo-deny does not match the pinned version. Run cargo xtask setup.\n' >&2
        exit 1
    }
    snapshot=
    for checkout in "$root"/target/advisory-db/*; do
        if [[ -d "$checkout/.git" ]]; then
            snapshot=$checkout
            break
        fi
    done
    if [[ -z "$snapshot" ]] ||
        [[ $(git -C "$snapshot" rev-parse HEAD) != "$advisory_revision" ]] ||
        [[ -n $(git -C "$snapshot" status --porcelain) ]]; then
        printf 'The pinned advisory snapshot is missing or modified. Run cargo xtask setup.\n' >&2
        exit 1
    fi
    printf 'Using cargo-deny %s and advisory snapshot %s\n' "$deny_version" "$advisory_revision"
)

case "$mode" in
    --policy|--candidate-policy) verify_policy_environment ;;
    --candidate-host-probe|--candidate-simulator-probe|--candidate-xcframework-probe|--candidate-app-probe) ;;
    *) printf 'Unknown mobile binding probe: %s\n' "$mode" >&2; exit 2 ;;
esac

scratch=$(mktemp -d "$root/target/mobile-uniffi-policy.XXXXXXXX")
# Bash 3.2 reports success when a sourced fixture script has a syntax error
# and an EXIT trap runs. Only an explicit finish may exit with success.
finished=
finish() {
    local status=$?
    rm -rf -- "$scratch"
    if [[ $status == 0 && -z "$finished" ]]; then
        printf 'The mobile binding probe stopped before it finished.\n' >&2
        status=1
    fi
    exit "$status"
}
trap finish EXIT
mkdir -p "$scratch/runtime/crates" "$scratch/generator/src"
cp -R "$root"/crates/cate-{mobile,client,model,protocol,transport} "$scratch/runtime/crates/"
if [[ "$mode" == --candidate-app-probe && -n "${CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN:-}" ]]; then
    source "$fixture/direct_engine.sh"
    if [[ -z "${CATE_MOBILE_PROBE_SHARED_SOURCES:-}" ]]; then
        printf 'Build the Direct fixture runtime with ios/fixtures/uniffi/direct_engine.sh.\n' >&2
        exit 2
    fi
    if [[ $(shared_sources_digest "$scratch/runtime") != "$CATE_MOBILE_PROBE_SHARED_SOURCES" ]]; then
        printf 'The shared crates changed after the Direct fixture runtime built. Build both again.\n' >&2
        exit 1
    fi
fi
for partition in runtime generator; do
    cp "$root"/{Cargo.lock,rust-toolchain.toml} "$scratch/$partition/"
done
python3 - "$root" "$scratch" "$fixture/crate-sha256.txt" <<'PY'
from pathlib import Path
import sys

root, scratch, pins = map(Path, sys.argv[1:])
version = next(version for name, version, _ in map(str.split, pins.read_text().splitlines())
               if name == "uniffi")
dependency = f'uniffi = {{ version = "={version}", default-features = false }}'
manifest = (root / "Cargo.toml").read_text()
inherited = manifest[manifest.index("[workspace.package]"):manifest.index("[patch.crates-io]")]
lints = manifest[manifest.index("[workspace.lints.rust]"):manifest.index("[profile.release]")]
(scratch / "runtime/Cargo.toml").write_text(
    '[workspace]\nresolver = "3"\nmembers = ["crates/*"]\ndefault-members = ["crates/cate-mobile"]\n\n'
    + inherited + lints)
mobile = scratch / "runtime/crates/cate-mobile/Cargo.toml"
mobile.write_text(mobile.read_text().replace("\n[lib]", f"\n{dependency}\n\n[lib]"))
transport = scratch / "runtime/crates/cate-transport/Cargo.toml"
transport.write_text(transport.read_text().split("\n[dev-dependencies]\n", 1)[0])
(scratch / "generator/Cargo.toml").write_text(
    '[workspace]\nresolver = "3"\n\n'
    '[package]\nname = "cate-mobile-bindgen-policy"\nversion = "0.0.0"\n'
    'edition = "2024"\nrust-version = "1.100"\nlicense = "MIT"\npublish = false\n\n'
    '[dependencies]\n' + dependency.replace(" }", ', features = ["cli"] }') + "\n")
(scratch / "generator/src/main.rs").write_text("fn main() { uniffi::uniffi_bindgen_swift(); }\n")
PY

export CARGO_HOME="$scratch/cargo" CARGO_TARGET_DIR="$scratch/build"
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0

validate_pins() {
    python3 - "$root/Cargo.lock" "$1" "$fixture/crate-sha256.txt" <<'PY'
from pathlib import Path
import re
import sys

def packages(path):
    for block in re.split(r"(?m)^\[\[", Path(path).read_text()):
        if not block.startswith("package]]\n"):
            continue
        fields = dict(re.findall(r'^([\w-]+) = "([^"]+)"$', block, re.M))
        if "source" in fields:
            yield (fields["name"], fields["version"]), (fields["source"], fields.get("checksum"))

base, resolved = (dict(packages(path)) for path in sys.argv[1:3])
registry = "registry+https://github.com/rust-lang/crates.io-index"
pins = {(name, version): (registry, digest)
        for name, version, digest in map(str.split, Path(sys.argv[3]).read_text().splitlines())}
for key, source in resolved.items():
    if source != pins.get(key, base.get(key)):
        raise SystemExit(f"Unpinned mobile policy package {key[0]} {key[1]}")
PY
}

prepare_candidate() {
    # Resolve the published generator first to obtain the original archives and
    # establish their registry checksums before compiling or applying patches.
    (
        cd "$scratch/generator"
        cargo metadata --format-version 1 --filter-platform aarch64-apple-darwin >/dev/null
        validate_pins "$PWD/Cargo.lock"
    )
    local patches="$scratch/patches"
    local partition name version digest
    local archives
    mkdir "$patches"
    for name in askama_derive scroll_derive uniffi_internal_macros uniffi_macros; do
        read -r version digest < <(awk -v name="$name" '$1 == name { print $2, $3 }' "$fixture/crate-sha256.txt")
        archives=("$CARGO_HOME"/registry/cache/*/"$name-$version.crate")
        if [[ ${#archives[@]} -ne 1 || ! -f "${archives[0]}" ]]; then
            printf 'Expected one cached archive for %s %s\n' "$name" "$version" >&2
            return 1
        fi
        printf '%s  %s\n' "$digest" "${archives[0]}" | shasum -a 256 -c
        tar -xzf "${archives[0]}" -C "$patches"
    done
    patch -d "$patches" -F 0 -f -p1 < "$fixture/candidate/syn3.patch"
    patch -d "$patches" -F 0 -f -p1 < "$fixture/candidate/askama-toml.patch"
    for partition in runtime generator; do
        printf '\n[patch.crates-io]\n' >> "$scratch/$partition/Cargo.toml"
        for name in uniffi_internal_macros uniffi_macros; do
            version=$(awk -v name="$name" '$1 == name {print $2}' "$fixture/crate-sha256.txt")
            printf '%s = { path = "../patches/%s-%s" }\n' "$name" "$name" "$version" >> "$scratch/$partition/Cargo.toml"
        done
    done
    for name in askama_derive scroll_derive; do
        version=$(awk -v name="$name" '$1 == name {print $2}' "$fixture/crate-sha256.txt")
        printf '%s = { path = "../patches/%s-%s" }\n' "$name" "$name" "$version" >> "$scratch/generator/Cargo.toml"
    done
}

check_partition() (
    local partition=$1
    local target=$2
    printf '\n=== Mobile %s (%s) ===\n' "$partition" "$target"
    cd "$scratch/$partition" || return
    local metadata="$scratch/$partition-$target.json"
    cargo metadata --format-version 1 --filter-platform "$target" > "$metadata" || return
    validate_pins "$PWD/Cargo.lock" || return
    cd "$root" || return
    cargo deny --manifest-path "$scratch/$partition/Cargo.toml" --metadata-path "$metadata" \
        --target "$target" --exclude-dev --frozen --config "$root/deny.toml" \
        check advisories sources bans licenses
)

build_host_partition() (
    local partition=$1
    cd "$scratch/$partition"
    cargo metadata --format-version 1 --filter-platform aarch64-apple-darwin >/dev/null
    validate_pins "$PWD/Cargo.lock"
    cargo build --locked
)

build_candidate_ios_archive() (
    local target=$1
    cd "$scratch/runtime"
    cargo metadata --format-version 1 --filter-platform "$target" >/dev/null
    validate_pins "$PWD/Cargo.lock"
    IPHONEOS_DEPLOYMENT_TARGET=26.0 cargo rustc --locked -p cate-mobile \
        --target "$target" --lib --crate-type staticlib
)

probe_candidate() {
    if [[ "$mode" == --candidate-app-probe ]]; then
        python3 "$fixture/setup-bridge.py" "$scratch/runtime/crates/cate-mobile" --app
    else
        python3 "$fixture/setup-bridge.py" "$scratch/runtime/crates/cate-mobile"
    fi
    export CARGO_PROFILE_DEV_DEBUG=0
    build_host_partition runtime
    build_host_partition generator

    local build="$CARGO_TARGET_DIR/debug"
    local generated="$scratch/generated"
    local library="$build/libcate_mobile.dylib"
    mkdir "$generated"
    "$build/cate-mobile-bindgen-policy" "$library" "$generated" \
        --swift-sources --headers --modulemap --module-name cate_mobileFFI \
        --modulemap-filename module.modulemap
    (
        cd "$generated"
        shasum -a 256 cate_mobile.swift ./*.h module.modulemap
    )

    if [[ "$mode" == --candidate-app-probe ]]; then
        source "$fixture/simulator.sh"
        source "$fixture/xcframework.sh"
        source "$fixture/app_target.sh"
        prepare_ios_targets "$scratch" aarch64-apple-ios aarch64-apple-ios-sim
        build_candidate_ios_archive aarch64-apple-ios
        build_candidate_ios_archive aarch64-apple-ios-sim
        package_xcframework "$scratch" "$CARGO_TARGET_DIR/aarch64-apple-ios/debug/libcate_mobile.a" \
            "$CARGO_TARGET_DIR/aarch64-apple-ios-sim/debug/libcate_mobile.a"
        probe_app_target "$root" "$scratch"
        return
    fi

    local swift_sources=("$generated/cate_mobile.swift" "$fixture/NavigationFixture.swift"
        "$fixture/WorkspaceControlFixture.swift")
    local swift_options=(-parse-as-library -warnings-as-errors -I "$generated"
        -Xcc "-fmodule-map-file=$generated/module.modulemap")
    xcrun --sdk macosx swiftc "${swift_options[@]}" "${swift_sources[@]}" \
        -module-cache-path "$scratch/modules-macosx" \
        "$library" -Xlinker -rpath -Xlinker "$build" -o "$scratch/host-fixture"
    source "$fixture/simulator.sh"
    run_host_fixture "$scratch" "$scratch/host-fixture"
    xcrun --sdk iphoneos swiftc "${swift_options[@]}" "${swift_sources[@]}" \
        -module-cache-path "$scratch/modules-iphoneos" -target arm64-apple-ios26.0 -typecheck
    printf 'Generated Swift and C interface typechecked for iOS device.\n'
    xcrun --sdk iphonesimulator swiftc "${swift_options[@]}" "${swift_sources[@]}" \
        -module-cache-path "$scratch/modules-iphonesimulator" \
        -target arm64-apple-ios26.0-simulator -typecheck
    printf 'Generated Swift and C interface typechecked for iOS Simulator.\n'

    if [[ "$mode" == --candidate-simulator-probe || "$mode" == --candidate-xcframework-probe ]]; then
        local simulator="$CARGO_TARGET_DIR/aarch64-apple-ios-sim/debug/libcate_mobile.a"
        if [[ "$mode" == --candidate-xcframework-probe ]]; then
            source "$fixture/xcframework.sh"
            prepare_ios_targets "$scratch" aarch64-apple-ios aarch64-apple-ios-sim
            build_candidate_ios_archive aarch64-apple-ios
            build_candidate_ios_archive aarch64-apple-ios-sim
            probe_xcframework "$root" "$fixture" "$scratch" \
                "$CARGO_TARGET_DIR/aarch64-apple-ios/debug/libcate_mobile.a" "$simulator"
        else
            prepare_ios_targets "$scratch" aarch64-apple-ios-sim
            build_candidate_ios_archive aarch64-apple-ios-sim
            shasum -a 256 "$simulator"
            run_navigation_simulator "$root" "$fixture" "$scratch" \
                "$simulator" mobile-candidate-navigation
        fi
    fi
}

failed=0
if [[ "$mode" != --policy ]]; then
    prepare_candidate
fi
if [[ "$mode" == --candidate-host-probe || "$mode" == --candidate-simulator-probe ||
      "$mode" == --candidate-xcframework-probe || "$mode" == --candidate-app-probe ]]; then
    probe_candidate
    finished=1
    exit
fi
check_partition runtime aarch64-apple-ios || failed=1
check_partition runtime aarch64-apple-ios-sim || failed=1
check_partition generator aarch64-apple-darwin || failed=1
finished=1
exit "$failed"
