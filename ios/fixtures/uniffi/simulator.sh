#!/bin/bash

compile_swift() {
    local fixture=$1 scratch=$2 headers=$3 sdk=$4 source=$5
    local generated="$scratch/generated"
    shift 5
    local sources=("$fixture/$source")
    if [[ "$source" == NavigationFixture.swift ]]; then
        sources+=("$fixture/WorkspaceControlFixture.swift")
    fi
    xcrun --sdk "$sdk" swiftc -parse-as-library -warnings-as-errors \
        -module-cache-path "$scratch/modules-$sdk" -I "$headers" \
        -Xcc "-fmodule-map-file=$headers/module.modulemap" \
        "$generated/cate_mobile.swift" "${sources[@]}" "$@"
}

with_direct_fixture() (
    fixture_exporter_directory=$1
    shift
    local exporter=${CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN:-}
    if [[ -z "$exporter" ]]; then
        "$@"
        exit
    fi
    if [[ "$exporter" != /* || ! -x "$exporter" ]]; then
        printf 'The Direct fixture exporter must be an absolute executable path.\n' >&2
        exit 2
    fi
    # The EXIT trap can run after the function's local variables have gone
    # out of scope. These names belong to this subshell only.
    fixture_exporter_pid=
    mkdir -m 700 "$fixture_exporter_directory"
    if [[ -n "${CATE_MOBILE_PROBE_DEVICE_PIN_FILE:-}" ]]; then
        install -m 600 "$CATE_MOBILE_PROBE_DEVICE_PIN_FILE" "$fixture_exporter_directory/device.spki"
    fi
    finish_direct() {
        local result=$?
        if [[ -n "$fixture_exporter_pid" ]]; then
            touch "$fixture_exporter_directory/stop"
            if ! wait "$fixture_exporter_pid"; then
                result=1
            fi
        fi
        exit "$result"
    }
    trap finish_direct EXIT
    CATE_TEST_MOBILE_DIRECT_FIXTURE_ROOT="$fixture_exporter_directory" "$exporter" \
        --ignored --exact mobile_workspace::serve_mobile_swift_direct_fixture &
    fixture_exporter_pid=$!
    for attempt in {1..100}; do
        [[ -f "$fixture_exporter_directory/direct.json" ]] && break
        kill -0 "$fixture_exporter_pid" 2>/dev/null || exit 1
        sleep 0.1
    done
    if [[ ! -f "$fixture_exporter_directory/direct.json" ]]; then
        printf 'The private Direct fixture did not publish its input.\n' >&2
        exit 1
    fi
    CATE_MOBILE_SWIFT_DIRECT_CONFIG="$fixture_exporter_directory/direct.json" "$@"
)

run_host_fixture() {
    with_direct_fixture "$1/direct-host" "$2"
}

run_simulator_fixture() {
    local devices=$1 device=$2 binary=$3 log=$4
    if [[ -n "${CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN:-}" ]]; then
        xcrun simctl --set "$devices" spawn "$device" "$binary" \
            --direct-config "$CATE_MOBILE_SWIFT_DIRECT_CONFIG" | tee "$log"
        grep -qx 'iOS Simulator authenticated Direct document and trust fixture passed' "$log"
    else
        xcrun simctl --set "$devices" spawn "$device" "$binary" | tee "$log"
    fi
}

prepare_ios_targets() {
    local scratch=$1
    shift
    local sysroot target
    local missing=()
    sysroot=$(rustc --print sysroot)
    for target in "$@"; do
        if [[ ! -d "$sysroot/lib/rustlib/$target/lib" ]]; then
            missing+=("$target")
        fi
    done
    if [[ ${#missing[@]} -gt 0 ]]; then
        # Install targets into a private APFS clone of the pinned toolchain.
        export RUSTUP_HOME="$scratch/rustup"
        mkdir -p "$RUSTUP_HOME/toolchains"
        cp -cR "$sysroot" "$RUSTUP_HOME/toolchains/"
        rustup target add --toolchain "${sysroot##*/}" "${missing[@]}"
    fi
}

run_navigation_simulator() (
    local root=$1 fixture=$2 scratch=$3 ios_library=$4 report_prefix=$5
    local headers=${6:-"$scratch/generated"}
    local device= devices="$scratch/devices"
    cleanup_device() {
        local result=$?
        if [[ -n "$device" ]]; then
            xcrun simctl --set "$devices" shutdown "$device" >/dev/null 2>&1 || true
            xcrun simctl --set "$devices" delete "$device" || exit 1
        fi
        return "$result"
    }
    trap cleanup_device EXIT

    compile_swift "$fixture" "$scratch" "$headers" iphonesimulator NavigationFixture.swift -target arm64-apple-ios26.0-simulator \
        "$ios_library" -o "$scratch/ios-fixture"
    xcrun vtool -show-build "$scratch/ios-fixture"

    app="$scratch/CateNavigationFixture.app"
    bundle=dev.cate.mobile-navigation-fixture
    mkdir "$app"
    compile_swift "$fixture" "$scratch" "$headers" iphonesimulator WorkspaceListFixture.swift -target arm64-apple-ios26.0-simulator \
        "$ios_library" -o "$app/CateNavigationFixture"
    cat > "$app/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleExecutable</key><string>CateNavigationFixture</string>
    <key>CFBundleIdentifier</key><string>dev.cate.mobile-navigation-fixture</string>
    <key>CFBundleName</key><string>Cate Navigation</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>
    <key>MinimumOSVersion</key><string>26.0</string>
    <key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
    <key>UILaunchScreen</key><dict/>
    <key>UIApplicationSceneManifest</key><dict>
        <key>UIApplicationSupportsMultipleScenes</key><false/>
    </dict>
</dict></plist>
PLIST
    codesign --force --sign - --timestamp=none "$app"

    mkdir "$devices"
    runtime=${CATE_MOBILE_PROBE_RUNTIME:-com.apple.CoreSimulator.SimRuntime.iOS-26-5}
    device_type=${CATE_MOBILE_PROBE_DEVICE_TYPE:-com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro}
    device=$(xcrun simctl --set "$devices" create "Cate navigation fixture" "$device_type" "$runtime")
    xcrun simctl --set "$devices" boot "$device"
    xcrun simctl --set "$devices" bootstatus "$device" -b
    mkdir -p "$root/reports"
    report=$(mktemp -d "$root/reports/$report_prefix.XXXXXXXX")
    with_direct_fixture "$scratch/direct-simulator" run_simulator_fixture "$devices" "$device" \
        "$scratch/ios-fixture" "$report/swift-simulator.log"
    xcrun simctl --set "$devices" install "$device" "$app"
    xcrun simctl --set "$devices" launch "$device" "$bundle" | tee "$report/launch.log"
    data=$(xcrun simctl --set "$devices" get_app_container "$device" "$bundle" data)
    result="$data/Library/Caches/navigation-result.txt"
    for attempt in {1..100}; do
        [[ -f "$result" ]] && break
        sleep 0.2
    done
    if [[ ! -f "$result" ]]; then
        printf 'The installed navigation fixture did not finish its UIKit checks. Evidence: %s\n' "$report" >&2
        exit 1
    fi
    cp "$result" "$report/navigation-result.txt"
    cat "$report/navigation-result.txt"
    grep -qx 'UIKit workspace selection, close, restore, and forget passed' "$report/navigation-result.txt"
    xcrun simctl --set "$devices" io "$device" screenshot "$report/workspace-navigation.png"
    printf 'iOS workspace navigation evidence: %s\n' "$report"
    if [[ -n "${CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN:-}" ]]; then
        source "$fixture/direct_app.sh"
        build_and_run_direct_app "$root" "$fixture" "$scratch" "$headers" "$ios_library" \
            "$devices" "$device" "$report"
    fi
)
