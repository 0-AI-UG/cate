#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

/// The reference app mounts its Browser page only once the core has browser
/// sessions, which no probe drives yet.
#[test]
#[ignore = "gap: mobile-native-browser-credential-entrypoint"]
fn the_installed_ios_browser_panel_can_mount_its_page_for_form_actions() {
    panic!("not built: the phone's Browser has no core yet");
}
