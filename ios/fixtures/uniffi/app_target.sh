#!/bin/bash

probe_app_target() (
    local root=$1 scratch=$2
    local bindings="$scratch/app-bindings"
    # These handles belong to the subshell so its EXIT trap can use them after return.
    devices="$scratch/app-devices"
    device=
    local bundle=dev.cate.mobile-app-probe
    local simulator_entitlements="$scratch/app-simulator.plist"
    local host_entitlements="$scratch/app-host.plist"
    mkdir "$bindings" "$devices"
    cp "$scratch/generated/cate_mobile.swift" "$bindings/"
    mv "$scratch/CateMobile.xcframework" "$bindings/"
    local product
    product=$(python3 - "$root/Cargo.toml" <<'PY'
import sys
import tomllib

with open(sys.argv[1], "rb") as manifest:
    print(tomllib.load(manifest)["workspace"]["package"]["version"])
PY
    )
    cat > "$simulator_entitlements" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
    <key>application-identifier</key><string>CATEFIXT00.dev.cate.mobile-app-probe</string>
    <key>keychain-access-groups</key><array><string>CATEFIXT00.dev.cate.mobile-app-probe</string></array>
</dict></plist>
PLIST
    cat > "$host_entitlements" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
    <key>com.apple.security.get-task-allow</key><true/>
</dict></plist>
PLIST

    mkdir -p "$root/reports"
    local report
    report=$(mktemp -d "$root/reports/mobile-app-target.XXXXXXXX")
    printf 'iOS app target evidence: %s\n' "$report"
    local common=(
        -project "$root/ios/Cate.xcodeproj" -target Cate -configuration Debug -jobs 1
        "CATE_BINDINGS_DIR=$bindings" "MARKETING_VERSION=$product" "ARCHS=arm64"
        "SYMROOT=$scratch/app-products" "OBJROOT=$scratch/app-objects"
        "CLANG_MODULE_CACHE_PATH=$scratch/app-module-cache" "OTHER_SWIFT_FLAGS=-j1" "CODE_SIGNING_ALLOWED=NO"
    )
    xcodebuild "${common[@]}" -sdk iphoneos > "$report/device-build.log" 2>&1
    local device_app="$scratch/app-products/Debug-iphoneos/Cate.app"
    xcrun vtool -show-build "$device_app/Cate" | tee "$report/device-platform.log"
    grep -Eq '^[[:space:]]*platform[[:space:]]+IOS[[:space:]]*$' "$report/device-platform.log"
    [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$device_app/Info.plist") == "$product" ]]

    xcodebuild "${common[@]}" -sdk iphonesimulator "PRODUCT_BUNDLE_IDENTIFIER=$bundle" \
        "OTHER_LDFLAGS=-Wl,-sectcreate,__TEXT,__entitlements,$simulator_entitlements" \
        > "$report/simulator-build.log" 2>&1
    local app="$scratch/app-products/Debug-iphonesimulator/Cate.app"
    xcrun vtool -show-build "$app/Cate" | tee "$report/simulator-platform.log"
    grep -Eq '^[[:space:]]*platform[[:space:]]+IOSSIMULATOR[[:space:]]*$' "$report/simulator-platform.log"
    codesign --force --sign - --timestamp=none --entitlements "$host_entitlements" "$app"
    codesign --verify --strict "$app"

    cleanup() {
        if [[ -n "$device" ]]; then
            xcrun simctl --set "$devices" shutdown "$device" >/dev/null 2>&1 || true
            xcrun simctl --set "$devices" delete "$device"
        fi
    }
    trap cleanup EXIT
    device=$(xcrun simctl --set "$devices" create "Cate app target probe" \
        "${CATE_MOBILE_PROBE_DEVICE_TYPE:-com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro}" \
        "${CATE_MOBILE_PROBE_RUNTIME:-com.apple.CoreSimulator.SimRuntime.iOS-26-5}")
    xcrun simctl --set "$devices" boot "$device"
    xcrun simctl --set "$devices" bootstatus "$device" -b
    xcrun simctl --set "$devices" install "$device" "$app"
    xcrun simctl --set "$devices" launch "$device" "$bundle" | tee "$report/launch.log"
    local predicate="subsystem == \"$bundle\" AND category == \"startup\""
    local deadline=$((SECONDS + 35))
    while (( SECONDS < deadline )); do
        xcrun simctl --set "$devices" spawn "$device" log show --last 1m \
            --style compact --predicate "$predicate" > "$report/startup.log"
        if grep -Fq 'Direct workspace services initialized' "$report/startup.log"; then
            xcrun simctl --set "$devices" io "$device" screenshot "$report/welcome.png"
            printf 'The installed Cate app target initialized its device identity and captured Welcome.\n'
            if [[ -n "${CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN:-}" ]]; then
                local fixture="$root/ios/fixtures/uniffi"
                local slice="$bindings/CateMobile.xcframework/ios-arm64-simulator"
                source "$fixture/direct_app.sh"
                build_and_run_direct_app "$root" "$fixture" "$scratch" "$slice/Headers" \
                    "$slice/libcate_mobile.a" "$devices" "$device" "$report"
            fi
            return
        fi
        sleep 0.25
    done
    printf 'Cate did not initialize its device identity. Evidence: %s\n' "$report" >&2
    exit 1
)
