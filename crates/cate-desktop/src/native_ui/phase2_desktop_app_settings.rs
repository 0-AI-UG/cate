use super::{NavRow, Scope, SettingsPage, navigation_rows};

#[test]
fn settings_search_finds_workspace_runtime_and_omits_every_device_page() {
    assert!(navigation_rows(SettingsPage::Appearance, "runtime", Scope::Device).is_empty());
    assert_eq!(
        navigation_rows(SettingsPage::Appearance, "runtime", Scope::Workspace),
        [
            NavRow::Group {
                first: SettingsPage::Availability,
                active: false
            },
            NavRow::Page(SettingsPage::Availability),
        ]
    );
}

#[test]
fn settings_search_filters_unmatched_device_pages_and_groups() {
    assert_eq!(
        navigation_rows(SettingsPage::Appearance, "notif", Scope::Device),
        [
            NavRow::Group {
                first: SettingsPage::Notifications,
                active: true
            },
            NavRow::Page(SettingsPage::Notifications),
        ]
    );
    assert!(navigation_rows(SettingsPage::Appearance, "notif", Scope::Workspace).is_empty());
}
