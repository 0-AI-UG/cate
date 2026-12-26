use super::super::settings_window::{Section, SettingsPage, listed};

#[test]
#[ignore = "gap: settings-device-before-workspace"]
fn the_settings_registry_orders_device_pages_before_workspace_pages() {
    let order = SettingsPage::ALL.map(SettingsPage::section);
    let last_device = order
        .iter()
        .rposition(|section| *section == Section::Personal)
        .expect("the registry has device pages");
    let first_workspace = order
        .iter()
        .position(|section| *section == Section::Workspaces)
        .expect("the registry has workspace pages");
    assert!(
        last_device < first_workspace,
        "device pages should precede workspace pages; actual order: {order:?}"
    );
}

#[test]
fn device_settings_are_still_available_after_leaving_a_workspace() {
    use super::super::palette::{Entry, ShellCommand, Views, sections, welcome_sections};
    use super::DesktopWorkspace;
    use cate_protocol::repository_rpc::Checkouts;

    let workspace = DesktopWorkspace::Local("/settings-fixture".into());
    let settings = |sections: Vec<(&str, Vec<Entry>)>| {
        sections
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .any(|entry| entry == Entry::Command(ShellCommand::Settings))
    };
    assert!(settings(sections(
        Views::default(),
        &workspace,
        &[],
        None,
        &Checkouts::default()
    )));
    assert!(
        settings(welcome_sections(&[], &[workspace])),
        "Welcome should retain the Settings command"
    );
    assert!(!listed("", false).is_empty());
}

#[test]
fn opening_settings_without_a_section_shows_the_first_page() {
    assert_eq!(listed("", true)[0], SettingsPage::Agents);
    assert_eq!(listed("", false)[0], SettingsPage::General);
}

#[test]
fn settings_search_filters_unmatched_device_pages_and_groups() {
    assert_eq!(listed("notif", true), [SettingsPage::General]);
    assert_eq!(listed("proxy", true), [SettingsPage::Advanced]);
}

#[test]
fn settings_search_leads_from_another_page_to_a_matching_shortcut() {
    assert_eq!(listed("rename panel", false), [SettingsPage::Input]);
    assert!(listed("rename panels", false).is_empty());
}

#[test]
fn providers_setup_navigation_is_available_only_to_workspace_settings() {
    assert!(listed("providers", false).is_empty());
    assert_eq!(
        listed("providers", true),
        // "source control providers", as in Electron.
        [SettingsPage::Agents, SettingsPage::SourceControl]
    );
}

#[test]
fn the_skills_page_shows_open_skill_sources() {
    assert_eq!(listed("skill sources", true), [SettingsPage::Skills]);
}
