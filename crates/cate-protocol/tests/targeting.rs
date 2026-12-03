use cate_model::*;
use cate_protocol::{
    cli_rpc::*, external_api::*, presence_rpc::PresenceCursor, terminal_rpc::SessionId,
};
use std::collections::BTreeMap;
fn id(s: &str) -> PanelId {
    PanelId::new(s).unwrap()
}
fn document(items: &[(&str, PanelKind, &str)]) -> Document {
    let mut document = Document::default();
    let mut counts = BTreeMap::new();
    for (name, kind, group) in items {
        let count = counts.entry(*group).or_insert(0usize);
        let target = if *count == 0 {
            let window = WindowId::new(*group).unwrap();
            PlacementTarget::Window {
                window,
                stack: DockId::new(*group).unwrap(),
            }
        } else {
            PlacementTarget::Tab {
                stack: DockId::new(*group).unwrap(),
                index: *count,
            }
        };
        document
            .apply_batch(
                &Batch {
                    operations: vec![Operation::CreatePanel {
                        id: id(name),
                        panel: cate_model::Panel {
                            kind: *kind,
                            title: name.to_string(),
                            canvas: None,
                            worktree: None,
                            fields: BTreeMap::new(),
                        },
                        target,
                    }],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        *count += 1;
    }
    document
}
fn focus(entries: &[(&str, u64)]) -> FocusSnapshot {
    FocusSnapshot {
        cursor: PresenceCursor {
            epoch: EpochId::new("e").unwrap(),
            revision: 20,
        },
        observed_at_ms: 100,
        entries: entries
            .iter()
            .map(|(p, order)| FocusObservation {
                panel: id(p),
                order: *order,
            })
            .collect(),
    }
}
fn request(target: Option<&str>, kind: Option<PanelKind>) -> PanelRequest {
    PanelRequest {
        target: target.map(str::to_owned),
        kind,
    }
}
fn chosen(result: PanelResolution, expected: &str, source: TargetSource) {
    let PanelResolution::Resolved {
        panel,
        source: actual,
    } = result
    else {
        panic!("not resolved")
    };
    assert_eq!(panel.id, id(expected));
    assert_eq!(actual, source);
}
fn rejected(result: PanelResolution, reason: TargetFailure) {
    let PanelResolution::Rejected { rejection } = result else {
        panic!("unexpected resolution")
    };
    assert!(rejection.valid());
    assert_eq!(rejection.reason, reason);
}
#[test]
fn exact_ids_precede_filtered_prefixes_and_explicit_failures_never_fall_through() {
    let d = document(&[
        ("caller", PanelKind::Terminal, "g"),
        ("web", PanelKind::Editor, "g"),
        ("web-a", PanelKind::Browser, "g"),
        ("web-b", PanelKind::Browser, "g"),
    ]);
    let f = focus(&[("web-a", 1)]);
    chosen(
        resolve_panel(&d, &id("caller"), None, &f, &request(Some("web"), None)).unwrap(),
        "web",
        TargetSource::Exact,
    );
    rejected(
        resolve_panel(
            &d,
            &id("caller"),
            None,
            &f,
            &request(Some("web"), Some(PanelKind::Browser)),
        )
        .unwrap(),
        TargetFailure::Ineligible,
    );
    rejected(
        resolve_panel(&d, &id("caller"), None, &f, &request(Some("web-"), None)).unwrap(),
        TargetFailure::Ambiguous,
    );
    chosen(
        resolve_panel(&d, &id("caller"), None, &f, &request(Some("web-a"), None)).unwrap(),
        "web-a",
        TargetSource::Exact,
    );
    chosen(
        resolve_panel(&d, &id("caller"), None, &f, &request(Some("cal"), None)).unwrap(),
        "caller",
        TargetSource::Prefix,
    );
    rejected(
        resolve_panel(&d, &id("caller"), None, &f, &request(Some("absent"), None)).unwrap(),
        TargetFailure::Missing,
    );
}
#[test]
fn sticky_targets_override_group_and_focus_and_stale_sticky_targets_fail_closed() {
    let d = document(&[
        ("caller", PanelKind::Terminal, "g"),
        ("local", PanelKind::Browser, "g"),
        ("sticky", PanelKind::Editor, "h"),
    ]);
    let f = focus(&[("local", 1)]);
    chosen(
        resolve_panel(
            &d,
            &id("caller"),
            Some(&id("sticky")),
            &f,
            &request(None, None),
        )
        .unwrap(),
        "sticky",
        TargetSource::Sticky,
    );
    rejected(
        resolve_panel(
            &d,
            &id("caller"),
            Some(&id("sticky")),
            &f,
            &request(None, Some(PanelKind::Browser)),
        )
        .unwrap(),
        TargetFailure::Ineligible,
    );
    rejected(
        resolve_panel(
            &d,
            &id("caller"),
            Some(&id("removed")),
            &f,
            &request(None, None),
        )
        .unwrap(),
        TargetFailure::Missing,
    );
    chosen(
        resolve_panel(
            &d,
            &id("caller"),
            Some(&id("removed")),
            &f,
            &request(Some("local"), None),
        )
        .unwrap(),
        "local",
        TargetSource::Exact,
    );
}
#[test]
fn placement_group_bounds_focus_and_global_focus_is_only_used_when_the_group_is_empty() {
    let d = document(&[
        ("caller", PanelKind::Terminal, "g"),
        ("a", PanelKind::Browser, "g"),
        ("b", PanelKind::Browser, "g"),
        ("foreign", PanelKind::Browser, "h"),
        ("editor", PanelKind::Editor, "h"),
    ]);
    chosen(
        resolve_panel(
            &d,
            &id("caller"),
            None,
            &focus(&[("a", 1), ("foreign", 2)]),
            &request(None, Some(PanelKind::Browser)),
        )
        .unwrap(),
        "a",
        TargetSource::RecentFocus,
    );
    rejected(
        resolve_panel(
            &d,
            &id("caller"),
            None,
            &focus(&[("foreign", 2)]),
            &request(None, Some(PanelKind::Browser)),
        )
        .unwrap(),
        TargetFailure::Ambiguous,
    );
    chosen(
        resolve_panel(
            &d,
            &id("caller"),
            None,
            &focus(&[]),
            &request(None, Some(PanelKind::Terminal)),
        )
        .unwrap(),
        "caller",
        TargetSource::PlacementGroup,
    );
    chosen(
        resolve_panel(
            &d,
            &id("caller"),
            None,
            &focus(&[]),
            &request(None, Some(PanelKind::Editor)),
        )
        .unwrap(),
        "editor",
        TargetSource::Unique,
    );
    chosen(
        resolve_panel(
            &d,
            &id("caller"),
            None,
            &focus(&[("editor", 3)]),
            &request(None, Some(PanelKind::Editor)),
        )
        .unwrap(),
        "editor",
        TargetSource::RecentFocus,
    );
}
#[test]
fn ambiguous_results_are_bounded_and_invalid_focus_or_placement_is_not_invented_as_absence() {
    let names: Vec<_> = (0..12).map(|i| format!("panel-{i:02}")).collect();
    let items: Vec<_> = names
        .iter()
        .map(|s| (s.as_str(), PanelKind::Terminal, "g"))
        .collect();
    let mut d = document(&items);
    let result =
        resolve_panel(&d, &id("panel-00"), None, &focus(&[]), &request(None, None)).unwrap();
    let PanelResolution::Rejected { rejection } = result else {
        panic!("ambiguous")
    };
    assert!(rejection.valid());
    assert_eq!(rejection.candidates.len(), MAX_TARGET_CANDIDATES);
    assert!(rejection.more);
    assert!(
        resolve_panel(
            &d,
            &id("panel-00"),
            None,
            &focus(&[("panel-01", 1), ("panel-02", 1)]),
            &request(None, None)
        )
        .is_err()
    );
    assert!(!request(Some("bad/selector"), None).valid());
    rejected(
        resolve_panel(
            &d,
            &id("absent-caller"),
            None,
            &focus(&[]),
            &request(None, None),
        )
        .unwrap(),
        TargetFailure::CallerGone,
    );
    d.panels.remove(&id("panel-00"));
    assert!(resolve_panel(&d, &id("panel-01"), None, &focus(&[]), &request(None, None)).is_err());
}
#[test]
fn target_receipts_bind_caller_revision_and_control_only_callers_can_observe_their_cursor() {
    let caller = SessionId {
        epoch: EpochId::new("e").unwrap(),
        panel: id("caller"),
        generation: 1,
    };
    let request = TargetChange {
        expected: TargetCursor {
            caller: caller.clone(),
            revision: 4,
        },
        selector: Some("pan".into()),
    };
    let mut reply = TargetChanged {
        state: TargetState {
            cursor: TargetCursor {
                caller,
                revision: 5,
            },
            target: Some(id("panel")),
        },
        outcome: TargetOutcome::Set,
    };
    assert!(reply.matches(&request));
    reply.state.cursor.revision = 4;
    assert!(!reply.matches(&request));
    let policy = CliPolicy {
        enabled: true,
        panels: AreaPolicy {
            read: false,
            control: true,
        },
        ..CliPolicy::default()
    };
    assert!(policy.allows(ApiArea::Panels, ApiAccess::ReadOrControl, ApiExtra::None));
    assert!(!policy.allows(ApiArea::Panels, ApiAccess::Read, ApiExtra::None));
    assert_eq!(TARGET_READ.access, ApiAccess::ReadOrControl);
    assert_eq!(TARGET_CHANGE.access, ApiAccess::Control);
    assert_eq!(PANEL_GET.target, ApiTarget::Panel);
}
