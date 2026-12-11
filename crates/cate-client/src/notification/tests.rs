use super::*;
use cate_protocol::PersistenceProblem;

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

fn panel(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn input(id: &str, body: &str) -> NotificationEvent {
    NotificationEvent::AgentNeedsInput {
        panel: panel(id),
        title: "Input needed".into(),
        body: body.into(),
    }
}

#[test]
fn delivers_once_at_the_deadline() {
    let mut gate = NotificationGate::default();
    let event = input("p1", "What should I do?");
    gate.schedule("workspace", event.clone(), ms(500));

    assert_eq!(gate.next_deadline(), Some(ms(2000)));
    let settings = NotificationSettings::default();
    assert!(gate.take_due(ms(1995), settings, false).is_empty());
    assert_eq!(
        gate.take_due(ms(2000), settings, false),
        [("workspace", event)]
    );
    assert_eq!(gate.next_deadline(), None);
    assert!(gate.take_due(ms(4500), settings, false).is_empty());
}

#[test]
fn replaces_a_panel_request_and_restarts_its_delay() {
    let mut gate = NotificationGate::default();
    let settings = NotificationSettings::default();
    gate.schedule("workspace", input("p1", "First"), ms(0));
    let permission = NotificationEvent::AgentNeedsPermission {
        panel: panel("p1"),
        title: "Permission needed".into(),
        body: "Second".into(),
    };
    gate.schedule("workspace", permission.clone(), ms(1000));

    assert_eq!(gate.next_deadline(), Some(ms(2500)));
    assert!(gate.take_due(ms(2495), settings, false).is_empty());
    assert_eq!(
        gate.take_due(ms(2500), settings, false),
        [("workspace", permission)]
    );
}

#[test]
fn agent_resume_cancels_only_its_own_panel_in_its_workspace() {
    let mut gate = NotificationGate::default();
    let other_panel = input("p2", "Different panel");
    let other_workspace = input("p1", "Different workspace");
    gate.schedule("first", input("p1", "Will resume"), ms(0));
    gate.schedule("first", other_panel.clone(), ms(50));
    gate.schedule("second", other_workspace.clone(), ms(200));
    gate.cancel_panel(&"first", &panel("p1"));

    let settings = NotificationSettings::default();
    assert_eq!(gate.next_deadline(), Some(ms(1550)));
    assert!(gate.take_due(ms(1500), settings, false).is_empty());
    assert_eq!(
        gate.take_due(ms(1550), settings, false),
        [("first", other_panel)]
    );
    assert_eq!(
        gate.take_due(ms(1700), settings, false),
        [("second", other_workspace)]
    );
}

#[test]
fn disabled_settings_at_delivery_discard_due_events() {
    let mut gate = NotificationGate::default();
    gate.schedule("workspace", input("p1", "First"), ms(0));
    assert!(
        gate.take_due(ms(1000), NotificationSettings::default(), false)
            .is_empty()
    );
    for (now, only_when_unfocused) in [(1000, true), (2500, false)] {
        let settings = NotificationSettings {
            enabled: false,
            only_when_unfocused,
        };
        gate.schedule("workspace", input("p2", "Second"), ms(now));
        assert!(gate.take_due(ms(now + 1_500), settings, false).is_empty());
    }
    assert!(
        gate.take_due(ms(4500), NotificationSettings::default(), false)
            .is_empty()
    );
    assert_eq!(gate.next_deadline(), None);
}

#[test]
fn unfocused_only_policy_uses_focus_at_delivery() {
    let mut gate = NotificationGate::default();
    let settings = NotificationSettings::default();
    gate.schedule("workspace", input("p1", "Focus arrives later"), ms(0));
    assert!(gate.take_due(ms(1000), settings, false).is_empty());
    assert!(gate.take_due(ms(1500), settings, true).is_empty());
    assert!(gate.take_due(ms(2000), settings, false).is_empty());

    let event = input("p1", "Focus leaves later");
    gate.schedule("workspace", event.clone(), ms(2000));
    assert!(gate.take_due(ms(3000), settings, true).is_empty());
    assert_eq!(
        gate.take_due(ms(3500), settings, false),
        [("workspace", event)]
    );
}

#[test]
fn settings_allow_delivering_with_or_without_focus() {
    let mut gate = NotificationGate::default();
    let settings = NotificationSettings {
        enabled: true,
        only_when_unfocused: false,
    };
    for (now, focused) in [(0, true), (1500, false)] {
        let event = input("p1", "Visible regardless of focus");
        gate.schedule("workspace", event.clone(), ms(now));
        assert_eq!(
            gate.take_due(ms(now + 1_500), settings, focused),
            [("workspace", event)]
        );
    }
}

#[test]
fn workspace_warnings_collapse_by_kind_and_survive_panel_cancellation() {
    let mut gate = NotificationGate::default();
    let quarantined = NotificationEvent::WorkspaceWarning(WorkspaceWarning::DocumentQuarantined);
    let persistence =
        NotificationEvent::WorkspaceWarning(WorkspaceWarning::DocumentPersistenceBlocked {
            problem: PersistenceProblem::UncertainDurability,
        });
    gate.schedule("workspace", quarantined.clone(), ms(0));
    gate.schedule("workspace", persistence.clone(), ms(100));
    gate.schedule("workspace", quarantined.clone(), ms(200));
    gate.schedule("workspace", input("p1", "Agent resumed"), ms(200));
    gate.cancel_panel(&"workspace", &panel("p1"));

    let settings = NotificationSettings::default();
    assert_eq!(
        gate.take_due(ms(500), settings, false),
        [("workspace", persistence), ("workspace", quarantined)]
    );
}

#[test]
fn workspace_detachment_and_disposal_clear_pending_deliveries() {
    let mut gate = NotificationGate::default();
    let settings = NotificationSettings::default();
    let own_event = input("p1", "Still attached");
    gate.schedule("first", input("p1", "Detached"), ms(0));
    gate.schedule("second", own_event.clone(), ms(50));
    gate.clear_workspace(&"first");
    assert_eq!(
        gate.take_due(ms(1550), settings, false),
        [("second", own_event)]
    );

    gate.schedule("second", input("p1", "Closing"), ms(2000));
    gate.schedule("second", input("p2", "Also closing"), ms(2000));
    gate.dispose();
    gate.schedule("second", input("p1", "Late callback"), ms(2500));
    assert_eq!(gate.next_deadline(), None);
    assert!(gate.take_due(ms(4500), settings, false).is_empty());
}
