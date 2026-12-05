use super::{Launch, on_launch, position, releases};
use cate_desktop::DesktopUiState;

const CHANGELOG: &str = r#"
# Changelog

## [Unreleased]

### Added

- Draft.

## [1.2.0-beta.2] - 2026-07-25

A focused beta release.

### Added

- **Browser controls**: Agents can inspect pages.

#### Profiles

- Credential profiles.

### Fixed

- Browser startup.

## [1.1.1] - 2026-07-21 (withdrawn)

- Pulled.

## [1.1.0] - 2026-07-20

### Changed

- Previous change.
"#;

fn launch(state: &DesktopUiState, version: &str) -> Launch {
    let notes = releases(CHANGELOG);
    on_launch(
        version,
        &state.whats_new_seen_version,
        state.onboarding_completed,
        position(&notes, version).is_some(),
    )
}

#[test]
fn a_new_release_has_unread_notes_until_its_version_is_acknowledged() {
    let mut state = DesktopUiState {
        whats_new_seen_version: "1.1.1".into(),
        onboarding_completed: true,
        ..Default::default()
    };
    assert_eq!(launch(&state, "1.2.0-beta.2"), Launch::Pending);
    state.whats_new_seen_version = "1.2.0-beta.2".into();
    let restored = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    assert_eq!(launch(&restored, "1.2.0-beta.2"), Launch::None);
}

#[tokio::test]
async fn acknowledging_a_release_retires_its_unread_state_across_device_reopen() {
    use cate_desktop::{DesktopDevice, DesktopDeviceConfig};
    use cate_foundation::{SigningKey, prepare_private_directory};
    use cate_test_support::TestRun;
    use std::time::Duration;

    let fixture = TestRun::new().unwrap();
    let data_root = fixture.root().join("data");
    let engine_root = fixture.root().join("engines");
    prepare_private_directory(&engine_root).unwrap();
    let (release_signer, _) = SigningKey::generate().unwrap();
    let config = || DesktopDeviceConfig {
        data_root: data_root.clone(),
        engine_root: engine_root.clone(),
        release_key: *release_signer.public_key(),
        client_name: "Release notes fixture".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(5),
        feed: None,
        bundled_engine: None,
    };
    let launch_version = super::VERSION;
    let notes = releases(super::CHANGELOG);
    let current = &notes[position(&notes, launch_version).expect("bundled notes for this build")];
    assert!(current.sections.iter().any(|(_, items)| !items.is_empty()));
    let launch = |state: &DesktopUiState| {
        on_launch(
            launch_version,
            &state.whats_new_seen_version,
            state.onboarding_completed,
            position(&notes, launch_version).is_some(),
        )
    };
    let mut device = DesktopDevice::open(config()).await.unwrap();
    let previous = DesktopUiState {
        whats_new_seen_version: "0.0.1".into(),
        onboarding_completed: true,
        ..Default::default()
    };
    device.workspaces().save_ui_state(previous).await.unwrap();
    let mut state = device.workspaces().ui_state().await.unwrap();
    assert_eq!(launch(&state), Launch::Pending);
    state.whats_new_seen_version = launch_version.into();
    device
        .workspaces()
        .save_ui_state(state.clone())
        .await
        .unwrap();
    assert!(device.finish_exit().await.unwrap().is_empty());
    drop(device);

    let mut reopened = DesktopDevice::open(config()).await.unwrap();
    let restored = reopened.workspaces().ui_state().await.unwrap();
    assert_eq!(restored, state);
    assert_eq!(launch(&restored), Launch::None);
    assert!(reopened.finish_exit().await.unwrap().is_empty());
}

#[test]
fn an_existing_profile_without_a_seen_version_has_unread_notes() {
    let state: DesktopUiState = serde_json::from_str(r#"{"onboardingCompleted":true}"#).unwrap();
    assert_eq!(launch(&state, "1.2.0-beta.2"), Launch::Pending);
}

#[test]
fn a_first_install_records_the_version_for_its_welcome_tour() {
    let state: DesktopUiState = serde_json::from_str("{}").unwrap();
    assert!(!state.onboarding_completed);
    assert_eq!(launch(&state, "1.2.0-beta.2"), Launch::Record);
}

#[test]
fn an_active_replayed_tour_defers_the_unread_notes() {
    let state = DesktopUiState {
        whats_new_seen_version: "1.1.1".into(),
        onboarding_completed: false,
        ..Default::default()
    };
    assert_eq!(launch(&state, "1.3.0"), Launch::None);
    assert_eq!(launch(&state, "1.2.0-beta.2"), Launch::None);
}

#[test]
fn a_changelog_release_preserves_nested_headings_and_withdrawal_notes() {
    let all = releases(CHANGELOG);
    assert_eq!(
        all.iter()
            .map(|release| release.version)
            .collect::<Vec<_>>(),
        ["1.2.0-beta.2", "1.1.1", "1.1.0"]
    );
    assert_eq!(all[0].title, "[1.2.0-beta.2] - 2026-07-25");
    assert_eq!(all[1].title, "[1.1.1] - 2026-07-21 (withdrawn)");
    assert_eq!(
        all[0].sections,
        [
            (
                "Added",
                vec!["**Browser controls**: Agents can inspect pages."]
            ),
            ("Profiles", vec!["Credential profiles."]),
            ("Fixed", vec!["Browser startup."]),
        ],
        "the Profiles heading and its item must be preserved in the parsed notes"
    );
    assert_eq!(all[1].sections, [("Highlights", vec!["Pulled."])]);
}

#[test]
fn finding_a_release_requires_the_exact_version_after_an_optional_v() {
    let all = releases(CHANGELOG);
    let at = position(&all, "v1.2.0-beta.2").unwrap();
    assert_eq!(all[at].version, "1.2.0-beta.2");
    assert_eq!(position(&all, "1.2.1"), None);
    assert_eq!(position(&all, "1.2.0"), None);
}

#[test]
#[ignore = "gap: legacy-changelog-release-summary"]
fn the_exact_changelog_release_supplies_its_summary_to_whats_new() {
    let all = releases(CHANGELOG);
    let exact = position(&all, "v1.2.0-beta.2").expect("the exact beta release");
    let release = &all[exact];
    let header_detail = release
        .title
        .split_once(" - ")
        .map(|(_, detail)| detail.trim());
    let mut rendered_text = header_detail.into_iter().chain(
        release
            .sections
            .iter()
            .flat_map(|(heading, items)| std::iter::once(*heading).chain(items.iter().copied())),
    );
    assert!(
        rendered_text.any(|text| text == "A focused beta release."),
        "the parser dropped the beta synopsis from the release passed to What's New: {release:?}"
    );
}

#[test]
fn the_release_notes_range_keeps_prerelease_and_patch_entries_in_changelog_order() {
    let source = format!("{CHANGELOG}\n## [1.0.0] - 2026-07-01\n\n### Added\n\n- Seen release.\n");
    let all = releases(&source);
    let shown = super::since(&all, "1.2.0-beta.2", "1.0.0");
    assert_eq!(
        shown
            .iter()
            .map(|release| release.version)
            .collect::<Vec<_>>(),
        ["1.2.0-beta.2", "1.1.1", "1.1.0"]
    );
    assert_eq!(shown[1].title, "[1.1.1] - 2026-07-21 (withdrawn)");
    assert_eq!(shown[2].sections, [("Changed", vec!["Previous change."])]);
}
