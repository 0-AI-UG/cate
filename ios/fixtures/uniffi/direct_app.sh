#!/bin/bash

wait_for_direct_app_result() {
    local devices=$1 device=$2 result=$3 report=$4 evidence=$5 attempt limit=220
    local transport_fixture=${6:-} cache=${result%/*} signal
    local fixture_bundle=${7:-} phase original_pid resumed_pid started=$SECONDS
    if [[ -n "$transport_fixture" ]]; then
        limit=520
    fi
    for ((attempt = 0; attempt < limit; attempt++)); do
        [[ -f "$result" ]] && break
        if [[ -n "$transport_fixture" ]]; then
            for signal in direct-app-panel-add direct-app-revoke direct-app-reapprove \
                direct-app-power-timed-check direct-app-power-off-check \
                direct-app-terminal-start direct-app-relation-create-check direct-app-relation-relabel \
                direct-app-relation-edit-check direct-app-relation-removal-check \
                direct-app-terminal-next direct-app-terminal-fill-history \
                direct-app-terminal-exit-command direct-app-terminal-remove direct-app-terminal-reset \
                direct-app-conversation-start direct-app-conversation-launch \
                direct-app-conversation-append-{1,2,3,4} \
                direct-app-conversation-queue-check direct-app-conversation-edit-check \
                direct-app-conversation-withdraw-check \
                direct-app-conversation-interrupt-check \
                direct-app-conversation-remove direct-app-resume-start direct-app-resume-exit direct-app-resume-check \
                direct-app-foreground-backgrounded direct-app-foreground-retired-backgrounded \
                direct-app-panel-viewers direct-app-panel-viewers-done; do
                if [[ -f "$cache/$signal" && ! -f "$transport_fixture/$signal" ]]; then
                    touch "$transport_fixture/$signal"
                    case "$signal" in
                        direct-app-panel-add|direct-app-revoke|direct-app-reapprove|direct-app-power-*-check|direct-app-conversation-*)
                            printf '%ss app to runtime %s\n' "$((SECONDS - started))" "$signal" >> "$report/direct-app-handshake.log"
                            ;;
                    esac
                fi
            done
            for signal in direct-app-peer-presence-published direct-app-reapproved direct-app-conversation-ready direct-app-conversation-queue-checked \
                direct-app-conversation-edit-checked direct-app-conversation-withdraw-checked direct-app-conversation-interrupt-checked direct-app-resume-checked \
                direct-app-power-timed-checked direct-app-power-off-checked \
                direct-app-relation-create-checked direct-app-relation-edit-checked direct-app-relation-removal-checked \
                direct-app-panel-viewers-ready direct-app-panel-viewers-removed; do
                if [[ -f "$transport_fixture/$signal" && ! -f "$cache/$signal" ]]; then
                    touch "$cache/$signal"
                    case "$signal" in
                        direct-app-peer-presence-published|direct-app-reapproved|direct-app-power-*-checked|direct-app-conversation-*)
                            printf '%ss runtime to app %s\n' "$((SECONDS - started))" "$signal" >> "$report/direct-app-handshake.log"
                            ;;
                    esac
                fi
            done
            if [[ -n "$fixture_bundle" ]]; then
                for phase in direct-app-foreground direct-app-foreground-retired; do
                    if [[ -f "$cache/$phase-ready" && ! -f "$report/$phase-background.log" ]]; then
                        xcrun simctl --set "$devices" launch "$device" com.apple.Preferences \
                            | tee "$report/$phase-background.log"
                    fi
                    if [[ -f "$transport_fixture/$phase-return" && ! -f "$report/$phase-return.log" ]]; then
                        xcrun simctl --set "$devices" launch "$device" "$fixture_bundle" \
                            | tee "$report/$phase-return.log"
                        original_pid=$(awk -v bundle="$fixture_bundle:" '$1 == bundle { print $2 }' "$report/direct-app-launch.log")
                        resumed_pid=$(awk -v bundle="$fixture_bundle:" '$1 == bundle { print $2 }' "$report/$phase-return.log")
                        if [[ -z "$original_pid" || "$original_pid" != "$resumed_pid" ]]; then
                            printf 'Simulator foreground activation did not retain the installed app process. Evidence: %s\n' "$report" >&2
                            return 1
                        fi
                    fi
                done
            fi
        fi
        sleep 0.2
    done
    if [[ -n "$transport_fixture" && -f "$transport_fixture/direct-app-terminal-pty.log" ]]; then
        cp "$transport_fixture/direct-app-terminal-pty.log" "$report/direct-app-terminal-pty.log"
    fi
    if [[ ! -f "$result" ]]; then
        printf 'The installed Direct app did not finish. Evidence: %s\n' "$report" >&2
        xcrun simctl --set "$devices" io "$device" screenshot "$report/direct-app.png" || true
        return 1
    fi
    cp "$result" "$report/$evidence"
    cat "$report/$evidence"
}

run_installed_direct_app() {
    local devices=$1 device=$2 bundle=$3 report=$4 service=$5 data=$6
    local input result worktree_result=
    if [[ "${CATE_MOBILE_PROBE_WORKTREES:-}" == 1 ]]; then
        worktree_result=' filtered panels by an admitted Git worktree and retired stale worktree selections,'
    fi
    input="$data/Library/Caches/direct-fixture.json"
    result="$data/Library/Caches/direct-app-result.txt"
    rm -- "$CATE_MOBILE_PROBE_DEVICE_PIN_FILE"
    install -m 600 "$CATE_MOBILE_SWIFT_DIRECT_CONFIG" "$input"
    SIMCTL_CHILD_CATE_MOBILE_TEST_BROWSER_ENTRYPOINT="${CATE_MOBILE_TEST_BROWSER_ENTRYPOINT:-}" \
        SIMCTL_CHILD_CATE_MOBILE_TEST_CHAT_SCROLLING="${CATE_MOBILE_TEST_CHAT_SCROLLING:-}" \
        xcrun simctl --set "$devices" launch "$device" "$bundle" \
        --direct-config "$input" --fixture-keychain "$service" | tee "$report/direct-app-launch.log"
    wait_for_direct_app_result "$devices" "$device" "$result" "$report" direct-app-result.txt \
        "${CATE_MOBILE_SWIFT_DIRECT_CONFIG%/*}" "$bundle"
    if [[ "${CATE_MOBILE_TEST_BROWSER_ENTRYPOINT:-}" == 1 ]]; then
        grep -q '^BROWSER_ENTRYPOINT ' "$report/direct-app-result.txt"
        return
    fi
    if [[ -n "${CATE_MOBILE_TEST_CHAT_SCROLLING:-}" ]]; then
        grep -Fxq "CHAT_SCROLLING $CATE_MOBILE_TEST_CHAT_SCROLLING" "$report/direct-app-result.txt"
        return
    fi
    grep -qx "UIKit restored Direct, set and canceled a runtime keep-awake request,${worktree_result} created, followed, edited and removed the confirmed shared terminal relation, preserved the displayed Terminal and its draft when following again, verified terminal input including Tab, Escape, and navigation keys, panned wide PTY rows, canceled Find, continued an exited command in a shell, paged a Claude conversation, queued, edited and withdrew exact prompts, requested the exact interrupt and sent the next queued prompt, resumed the authenticated Codex terminal, reconnected after a scoped network change, reconnected on scene activation without reviving a retired scene, registered a fixture push target with the runtime, read an Editor file read only, and opened agent edit Review" "$report/direct-app-result.txt"
    xcrun simctl --set "$devices" terminate "$device" "$bundle"
    rm -- "$input"
    rm -- "$result"
    xcrun simctl --set "$devices" launch "$device" "$bundle" \
        --restore-direct --fixture-keychain "$service" | tee "$report/direct-app-relaunch.log"
    wait_for_direct_app_result "$devices" "$device" "$result" "$report" direct-app-restore-result.txt
    xcrun simctl --set "$devices" io "$device" screenshot "$report/direct-app.png"
    grep -qx 'UIKit restored the pairing after relaunch and forgot the exact current pairing from Welcome' "$report/direct-app-restore-result.txt"
}

# The local push stand-in replaces Cate Connect and APNs. The app creates its
# push key, the runtime push service seals events for it, and the app opens
# the resulting APNs payloads through the notification service extension class.
run_push_stand_in() {
    local devices=$1 device=$2 bundle=$3 report=$4 service=$5 data=$6 push=$7
    local cache="$data/Library/Caches" result="$data/Library/Caches/direct-app-result.txt" kind
    xcrun simctl --set "$devices" launch "$device" "$bundle" \
        --push-key --fixture-keychain "$service" | tee "$report/direct-app-push-key.log"
    wait_for_direct_app_result "$devices" "$device" "$result" "$report" direct-app-push-key-result.txt
    grep -qx 'UIKit created the device push key in simulator Keychain' "$report/direct-app-push-key-result.txt"
    xcrun simctl --set "$devices" terminate "$device" "$bundle"
    rm -- "$result"
    mkdir -m 700 "$push"
    install -m 600 "$cache/direct-app-push-key.b64" "$push/device-push-key.b64"
    rm -- "$cache/direct-app-push-key.b64"
    CATE_TEST_MOBILE_PUSH_FIXTURE_ROOT="$push" "$CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN" \
        --ignored --exact mobile_push::serve_mobile_push_fixture | tee "$report/push-stand-in.log"
    rm -- "$push/device-push-key.b64"
    cp "$push/collapse-ids.txt" "$report/push-collapse-ids.txt"
    for kind in agent notice foreign; do
        install -m 600 "$push/$kind.apns" "$cache/direct-app-push-$kind.apns"
        cp "$push/$kind.apns" "$report/push-$kind.apns"
    done
    xcrun simctl --set "$devices" launch "$device" "$bundle" \
        --push-deliver --fixture-keychain "$service" | tee "$report/direct-app-push-deliver.log"
    wait_for_direct_app_result "$devices" "$device" "$result" "$report" direct-app-push-result.txt
    grep -qx "UIKit opened sealed agent and notice pushes in the notification service extension and kept the generic alert for another device's key and a removed key" \
        "$report/direct-app-push-result.txt"
    xcrun simctl --set "$devices" terminate "$device" "$bundle"
    rm -- "$result" "$cache"/direct-app-push-*.apns
    rm -r -- "$push"
}

build_and_run_direct_app() {
    local root=$1 fixture=$2 scratch=$3 headers=$4 library=$5 devices=$6 device=$7 report=$8
    local bundle=dev.cate.mobile-direct-fixture app="$scratch/CateMobileDirect.app"
    mkdir "$app"
    local entitlements="$scratch/direct-app-simulator-entitlements.plist"
    cat > "$entitlements" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>application-identifier</key><string>CATEFIXT00.dev.cate.mobile-direct-fixture</string>
    <key>keychain-access-groups</key><array><string>CATEFIXT00.dev.cate.mobile-direct-fixture</string></array>
</dict></plist>
PLIST
    # The simulator loads iOS entitlements from this Mach-O section.
    xcrun --sdk iphonesimulator swiftc -parse-as-library -warnings-as-errors \
        -module-cache-path "$scratch/modules-iphonesimulator" -I "$headers" \
        -Xcc "-fmodule-map-file=$headers/module.modulemap" -target arm64-apple-ios26.0-simulator \
        -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __entitlements -Xlinker "$entitlements" \
        "$scratch/generated/cate_mobile.swift" "$root/ios/App/DirectWorkspaceController.swift" \
        "$root/ios/App/PairedWorkspaceStore.swift" "$root/ios/App/KeychainPairedWorkspaceStore.swift" \
        "$root/ios/App/DeviceIdentityStore.swift" "$root/ios/App/DirectEnrollmentOwner.swift" \
        "$root/ios/App/DirectEnrollmentController.swift" "$root/ios/App/DirectAppComposition.swift" \
        "$root/ios/App/DirectWelcomeController.swift" "$root/ios/Shared/PushKey.swift" \
        "$root/ios/App/WorkspacePanelViewers.swift" "$root/ios/App/PushRegistration.swift" \
        "$root/ios/Notifications/NotificationService.swift" \
        "$fixture/ChatScrollingFixture.swift" "$fixture/DirectAppFixture.swift" "$library" -o "$app/CateMobileDirect"
    cat > "$app/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleExecutable</key><string>CateMobileDirect</string>
    <key>CFBundleIdentifier</key><string>dev.cate.mobile-direct-fixture</string>
    <key>CFBundleName</key><string>Cate</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>
    <key>MinimumOSVersion</key><string>26.0</string>
    <key>UIDeviceFamily</key><array><integer>1</integer></array>
    <key>UILaunchScreen</key><dict/>
    <key>UIApplicationSceneManifest</key><dict>
        <key>UIApplicationSupportsMultipleScenes</key><false/>
    </dict>
</dict></plist>
PLIST
    local host_entitlements="$scratch/direct-app-host-entitlements.plist"
    cat > "$host_entitlements" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>com.apple.security.get-task-allow</key><true/>
</dict></plist>
PLIST
    codesign --force --sign - --timestamp=none --entitlements "$host_entitlements" "$app"
    xcrun simctl --set "$devices" install "$device" "$app"
    local service data result pin
    service="dev.cate.mobile-direct-fixture.$(/usr/bin/uuidgen)"
    data=$(xcrun simctl --set "$devices" get_app_container "$device" "$bundle" data)
    mkdir -p "$data/Library/Caches"
    result="$data/Library/Caches/direct-app-result.txt"
    pin="$data/Library/Caches/direct-app-device.spki"
    xcrun simctl --set "$devices" launch "$device" "$bundle" \
        --interrupt-device-setup --fixture-keychain "$service" | tee "$report/direct-app-reservation.log"
    wait_for_direct_app_result "$devices" "$device" "$result" "$report" direct-app-reservation-result.txt
    grep -qx 'UIKit preserved the prepared device identity in simulator Keychain' "$report/direct-app-reservation-result.txt"
    xcrun simctl --set "$devices" terminate "$device" "$bundle"
    rm -- "$result"
    xcrun simctl --set "$devices" launch "$device" "$bundle" \
        --recover-device-setup --fixture-keychain "$service" | tee "$report/direct-app-bootstrap.log"
    wait_for_direct_app_result "$devices" "$device" "$result" "$report" direct-app-bootstrap-result.txt
    grep -qx 'UIKit recovered the exact prepared device identity after app relaunch' "$report/direct-app-bootstrap-result.txt"
    xcrun simctl --set "$devices" terminate "$device" "$bundle"
    rm -- "$result"
    run_push_stand_in "$devices" "$device" "$bundle" "$report" "$service" "$data" "$scratch/push-stand-in"
    CATE_MOBILE_PROBE_DEVICE_PIN_FILE="$pin" with_direct_fixture "$scratch/direct-app" \
        run_installed_direct_app "$devices" "$device" "$bundle" "$report" "$service" "$data"
}
