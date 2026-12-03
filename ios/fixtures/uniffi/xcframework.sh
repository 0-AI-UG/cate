#!/bin/bash

package_xcframework() {
    local scratch=$1 device=$2 simulator=$3
    local headers="$scratch/headers" bundle="$scratch/CateMobile.xcframework"
    mkdir "$headers"
    cp "$scratch/generated"/*.h "$scratch/generated/module.modulemap" "$headers/"
    xcodebuild -create-xcframework -library "$device" -headers "$headers" \
        -library "$simulator" -headers "$headers" -output "$bundle"

    python3 - "$bundle" <<'PY'
from pathlib import Path
import plistlib
import sys

bundle = Path(sys.argv[1])
libraries = plistlib.loads((bundle / "Info.plist").read_bytes())["AvailableLibraries"]
expected = {"ios-arm64": None, "ios-arm64-simulator": "simulator"}
if len(libraries) != len(expected):
    raise SystemExit("Expected exactly two iOS XCFramework slices")
for library in libraries:
    identifier = library["LibraryIdentifier"]
    if (
        identifier not in expected
        or library["SupportedPlatform"] != "ios"
        or library.get("SupportedPlatformVariant") != expected.pop(identifier)
        or library["SupportedArchitectures"] != ["arm64"]
        or library["LibraryPath"] != "libcate_mobile.a"
        or library["HeadersPath"] != "Headers"
    ):
        raise SystemExit(f"Unexpected XCFramework slice: {library}")
    print(f"Verified XCFramework metadata for {identifier}")
PY

    local slice
    for slice in ios-arm64 ios-arm64-simulator; do
        diff -qr "$headers" "$bundle/$slice/Headers"
        [[ $(xcrun lipo -archs "$bundle/$slice/libcate_mobile.a") == arm64 ]]
    done
    cmp "$device" "$bundle/ios-arm64/libcate_mobile.a"
    cmp "$simulator" "$bundle/ios-arm64-simulator/libcate_mobile.a"
    shasum -a 256 "$bundle"/ios-*/libcate_mobile.a "$bundle"/ios-*/Headers/*
}

probe_xcframework() {
    local root=$1 fixture=$2 scratch=$3 device=$4 simulator=$5
    local bundle="$scratch/CateMobile.xcframework"
    package_xcframework "$scratch" "$device" "$simulator"

    # Link consumers with the packaged headers and libraries for their own SDK.
    compile_swift "$fixture" "$scratch" "$bundle/ios-arm64/Headers" iphoneos \
        WorkspaceListFixture.swift -target arm64-apple-ios26.0 \
        "$bundle/ios-arm64/libcate_mobile.a" -o "$scratch/ios-device-fixture"
    local metadata
    metadata=$(xcrun vtool -show-build "$scratch/ios-device-fixture")
    printf '%s\n' "$metadata"
    grep -Eq '^[[:space:]]*platform[[:space:]]+IOS[[:space:]]*$' <<< "$metadata"

    run_navigation_simulator "$root" "$fixture" "$scratch" \
        "$bundle/ios-arm64-simulator/libcate_mobile.a" mobile-xcframework-navigation \
        "$bundle/ios-arm64-simulator/Headers"
}
