//! Ports `src/kernel/settings/client/workspaceSettingsMirror.test.ts` at 4ccb5120.

use cate_client::{InvalidWorkspaceSetting, WorkspaceSettings, WorkspaceSettingsUpdate as Update};
use cate_model::{EpochId, settings::SettingsTable};
use cate_protocol::runtime_rpc::{WorkspaceSettingsCursor, WorkspaceSettingsFeed as Event};
use serde_json::{Map, Value, json};

fn map(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else {
        unreachable!()
    };
    map
}

fn epoch() -> EpochId {
    EpochId::new("settings-epoch").unwrap()
}

fn snapshot(revision: u64, values: Map<String, Value>) -> Event {
    Event::Snapshot {
        epoch: epoch(),
        revision,
        values,
    }
}

fn ready() -> WorkspaceSettings {
    let mut settings = WorkspaceSettings::new(SettingsTable::workspace());
    assert!(!settings.is_ready());
    assert_eq!(settings.get("runtimeNetwork"), Some(json!("off")));
    assert_eq!(
        settings.apply(snapshot(0, SettingsTable::workspace().defaults())),
        Update::Unchanged
    );
    assert!(settings.is_ready());
    settings
}

fn change(revision: u64, patch: Value) -> Event {
    Event::Change {
        epoch: epoch(),
        revision,
        patch: map(patch),
    }
}

#[test]
fn an_edit_shows_at_once_and_survives_a_competing_remote_change_until_confirmed() {
    let mut settings = ready();
    let edit = settings
        .edit("runtimeNetwork", json!("sameNetwork"))
        .unwrap();
    assert_eq!(settings.get("runtimeNetwork"), Some(json!("sameNetwork")));
    // Another client's change to the same key does not override the pending edit.
    assert_eq!(
        settings.apply(change(1, json!({"runtimeNetwork": "cateConnect"}))),
        Update::Unchanged
    );
    assert_eq!(settings.get("runtimeNetwork"), Some(json!("sameNetwork")));
    assert_eq!(
        settings.apply(change(2, json!({"runtimeNetwork": "sameNetwork"}))),
        Update::Unchanged
    );
    assert!(!settings.settle(&edit));
    assert_eq!(settings.get("runtimeNetwork"), Some(json!("sameNetwork")));
}

#[test]
fn a_refused_edit_rolls_back_to_the_runtime_value() {
    let mut settings = ready();
    let edit = settings.edit("cliEnabled", json!(false)).unwrap();
    assert_eq!(settings.get("cliEnabled"), Some(json!(false)));
    assert!(settings.settle(&edit));
    assert_eq!(settings.get("cliEnabled"), Some(json!(true)));
}

#[test]
fn a_later_edit_of_the_same_key_stays_when_an_earlier_one_settles() {
    let mut settings = ready();
    let first = settings
        .edit("browserHomepage", json!("https://a.dev"))
        .unwrap();
    let _second = settings
        .edit("browserHomepage", json!("https://b.dev"))
        .unwrap();
    assert!(!settings.settle(&first));
    assert_eq!(
        settings.get("browserHomepage"),
        Some(json!("https://b.dev"))
    );
}

#[test]
fn invalid_values_are_refused_locally() {
    let mut settings = ready();
    assert_eq!(
        settings.edit("runtimeNetwork", json!("lan")),
        Err(InvalidWorkspaceSetting("runtimeNetwork".into()))
    );
    assert!(settings.edit("nope", json!(1)).is_err());
    assert_eq!(settings.get("runtimeNetwork"), Some(json!("off")));
}

#[test]
fn remote_changes_apply_and_a_skipped_revision_resubscribes() {
    let mut settings = ready();
    assert_eq!(
        settings.apply(change(1, json!({"browserHomepage": "https://a.dev"}))),
        Update::Changed
    );
    assert_eq!(
        settings.get("browserHomepage"),
        Some(json!("https://a.dev"))
    );
    assert_eq!(
        settings.apply(change(3, json!({"browserHomepage": "https://b.dev"}))),
        Update::Resubscribe
    );
    // Changes wait for the fresh snapshot; confirmed values stay shown.
    assert_eq!(
        settings.apply(change(4, json!({"browserHomepage": "https://c.dev"}))),
        Update::Unchanged
    );
    assert_eq!(
        settings.get("browserHomepage"),
        Some(json!("https://a.dev"))
    );
    let mut values = SettingsTable::workspace().defaults();
    values.insert("browserHomepage".into(), json!("https://b.dev"));
    assert_eq!(settings.apply(snapshot(0, values)), Update::Changed);
    assert_eq!(
        settings.get("browserHomepage"),
        Some(json!("https://b.dev"))
    );
    assert_eq!(
        settings.apply(change(1, json!({"panelRelationsEnabled": false}))),
        Update::Changed
    );
}

#[test]
fn a_snapshot_keeps_valid_keys_beside_invalid_ones() {
    let mut settings = WorkspaceSettings::new(SettingsTable::workspace());
    settings.apply(snapshot(
        0,
        map(json!({"terminalScrollback": 5, "browserSearchEngine": "brave", "junk": 1})),
    ));
    assert_eq!(settings.get("terminalScrollback"), Some(json!(2000)));
    assert_eq!(settings.get("browserSearchEngine"), Some(json!("brave")));
    assert_eq!(settings.get("junk"), None);
}

#[test]
fn the_browser_homepage_edit_reply_and_its_echo_apply_once() {
    let mut settings = WorkspaceSettings::new(SettingsTable::workspace_service());
    assert_eq!(settings.cursor(), None);
    settings.apply(snapshot(4, SettingsTable::workspace_service().defaults()));
    assert_eq!(
        settings.cursor(),
        Some(WorkspaceSettingsCursor {
            epoch: epoch(),
            revision: 4
        })
    );
    let edit = settings
        .edit("browserHomepage", json!("https://home.test/"))
        .unwrap();
    // The runtime answers with the change the edit made, then settles it.
    let reply = change(5, json!({"browserHomepage": "https://home.test/"}));
    assert_eq!(settings.apply(reply.clone()), Update::Unchanged);
    assert!(!settings.settle(&edit));
    assert_eq!(
        settings.get("browserHomepage"),
        Some(json!("https://home.test/"))
    );
    // The subscription delivers the same change again: no resubscribe.
    assert_eq!(settings.apply(reply), Update::Unchanged);
    assert_eq!(settings.cursor().unwrap().revision, 5);
    // A change from another runtime epoch asks for a fresh snapshot.
    assert_eq!(
        settings.apply(Event::Change {
            epoch: EpochId::new("restarted").unwrap(),
            revision: 1,
            patch: map(json!({"browserHomepage": "https://other.test/"})),
        }),
        Update::Resubscribe
    );
    assert_eq!(settings.cursor(), None);
    // The service now owns CLI permissions and still validates their type.
    assert_eq!(
        settings.edit("cliEnabled", json!("false")),
        Err(InvalidWorkspaceSetting("cliEnabled".into()))
    );
    let permission = settings.edit("cliEnabled", json!(false)).unwrap();
    assert_eq!(settings.get("cliEnabled"), Some(json!(false)));
    assert!(settings.settle(&permission));
    assert_eq!(settings.get("cliEnabled"), Some(json!(true)));
}
