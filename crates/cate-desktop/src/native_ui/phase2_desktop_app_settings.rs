use super::{NavRow, Scope, SettingsPage, navigation_rows};

#[test]
fn opening_settings_without_a_section_defaults_to_appearance() {
    use super::{OpenPages, settings_shortcut_page};

    let closed = OpenPages::default();
    assert_eq!(
        settings_shortcut_page(None, closed),
        SettingsPage::Appearance
    );
    assert_eq!(
        settings_shortcut_page(Some(SettingsPage::Canvas), closed),
        SettingsPage::Canvas
    );
    let runtime = OpenPages {
        availability: true,
        ..closed
    };
    assert_eq!(
        settings_shortcut_page(None, runtime),
        SettingsPage::Availability
    );
}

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

#[test]
fn settings_search_leads_from_another_page_to_a_matching_shortcut() {
    let rows = |query| navigation_rows(SettingsPage::Canvas, query, Scope::Device);
    assert_eq!(
        rows("rename panel"),
        [
            NavRow::Group {
                first: SettingsPage::Shortcuts,
                active: false
            },
            NavRow::Page(SettingsPage::Shortcuts),
        ]
    );
    assert!(rows("rename panels").is_empty());
}

#[test]
fn providers_setup_navigation_is_available_only_to_workspace_settings() {
    assert!(navigation_rows(SettingsPage::Providers, "providers", Scope::Device).is_empty());
    assert_eq!(
        navigation_rows(SettingsPage::Providers, "providers", Scope::Workspace),
        [
            NavRow::Group {
                first: SettingsPage::Providers,
                active: true,
            },
            NavRow::Page(SettingsPage::Providers),
            // "source control providers", as in Electron.
            NavRow::Group {
                first: SettingsPage::GitHub,
                active: false,
            },
            NavRow::Page(SettingsPage::GitHub),
        ]
    );
}

#[test]
#[ignore = "gap: settings-device-before-workspace"]
fn the_settings_registry_orders_device_pages_before_workspace_pages() {
    let order = SettingsPage::ALL.map(SettingsPage::scope);
    let last_device = order
        .iter()
        .rposition(|scope| *scope == Scope::Device)
        .expect("the registry has device pages");
    let first_workspace = order
        .iter()
        .position(|scope| *scope == Scope::Workspace)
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
}

#[test]
fn the_requested_runtime_page_activates_workspace_navigation() {
    use super::{OpenPages, page_toggles, shown_page};

    let selected = Some(SettingsPage::Availability);
    let initial = OpenPages::default();
    assert_eq!(
        shown_page(Some(SettingsPage::Appearance), initial),
        Some(SettingsPage::Appearance)
    );
    assert_eq!(
        page_toggles(initial, selected),
        [SettingsPage::Availability]
    );
    let open = OpenPages {
        availability: true,
        ..initial
    };
    let page = shown_page(selected, open).expect("the requested page is shown");
    assert_eq!(page.scope(), Scope::Workspace);
    assert!(
        navigation_rows(page, "", Scope::Workspace).contains(&NavRow::Group {
            first: SettingsPage::Availability,
            active: true,
        })
    );
    assert!(
        navigation_rows(page, "", Scope::Device)
            .iter()
            .all(|row| matches!(row, NavRow::Group { active: false, .. }))
    );
}

#[test]
fn the_native_settings_rail_expands_only_the_requested_scope_group() {
    use super::{OpenPages, page_toggles, shown_page};

    let closed = OpenPages::default();
    let appearance = shown_page(Some(SettingsPage::Appearance), closed).unwrap();
    let device_rows = navigation_rows(appearance, "", Scope::Device);
    assert!(device_rows.contains(&NavRow::Page(SettingsPage::Appearance)));
    assert!(device_rows.contains(&NavRow::Page(SettingsPage::Notifications)));
    let workspace_rows = navigation_rows(appearance, "", Scope::Workspace);
    assert!(workspace_rows.contains(&NavRow::Group {
        first: SettingsPage::Availability,
        active: false,
    }));
    assert!(
        workspace_rows
            .iter()
            .all(|row| matches!(row, NavRow::Group { .. }))
    );

    assert_eq!(
        page_toggles(closed, Some(SettingsPage::Availability)),
        [SettingsPage::Availability]
    );
    let opened = OpenPages {
        availability: true,
        ..closed
    };
    let availability = shown_page(None, opened).unwrap();
    assert_eq!(availability, SettingsPage::Availability);
    assert!(
        navigation_rows(availability, "", Scope::Device)
            .iter()
            .all(|row| matches!(row, NavRow::Group { active: false, .. }))
    );
    assert!(
        navigation_rows(availability, "", Scope::Workspace)
            .contains(&NavRow::Page(SettingsPage::Availability))
    );
    assert_eq!(
        page_toggles(opened, Some(SettingsPage::Appearance)),
        [SettingsPage::Availability]
    );
}
