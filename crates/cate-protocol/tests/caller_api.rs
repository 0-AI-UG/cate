use cate_model::{EpochId, PanelId, PanelKind};
use cate_protocol::{MethodScope, RpcMethod, cli_rpc::*, external_api as api};
#[test]
fn cli_policy_defaults_closed_with_independent_read_control_and_extra_gates() {
    let mut policy = CliPolicy::default();
    for area in [
        ApiArea::Panels,
        ApiArea::Canvas,
        ApiArea::Terminal,
        ApiArea::Browser,
        ApiArea::Editor,
        ApiArea::Agent,
        ApiArea::Notification,
    ] {
        assert!(!policy.allows(area, ApiAccess::Read, ApiExtra::None));
    }
    policy.panels.read = true;
    assert!(!policy.allows(ApiArea::Panels, ApiAccess::Read, ApiExtra::None));
    policy.enabled = true;
    assert!(policy.allows(ApiArea::Panels, ApiAccess::Read, ApiExtra::None));
    assert!(!policy.allows(ApiArea::Panels, ApiAccess::Control, ApiExtra::None));
    assert!(!policy.allows(ApiArea::Panels, ApiAccess::Read, ApiExtra::Passwords));
    assert!(!policy.allows(ApiArea::Panels, ApiAccess::Read, ApiExtra::Skills));
    policy.passwords = true;
    policy.skills = true;
    assert!(policy.allows(ApiArea::Panels, ApiAccess::Read, ApiExtra::Passwords));
    assert!(policy.allows(ApiArea::Panels, ApiAccess::Read, ApiExtra::Skills));
    assert!(!policy.allows(ApiArea::Browser, ApiAccess::Read, ApiExtra::Passwords));
}
#[test]
fn a_fresh_workspace_allows_the_cli_where_legacy_did() {
    use cate_model::settings::SettingsTable;
    let policy = CliPolicy::from_settings(&SettingsTable::workspace().defaults());
    // Legacy src/kernel/api/contract/settings.ts: everything on except
    // browser passwords and terminal input; the rewrite-only Canvas and
    // Notification areas stay closed.
    for area in [
        ApiArea::Panels,
        ApiArea::Browser,
        ApiArea::Editor,
        ApiArea::Agent,
    ] {
        assert!(
            policy.allows(area, ApiAccess::Read, ApiExtra::None),
            "{area:?}"
        );
        assert!(
            policy.allows(area, ApiAccess::Control, ApiExtra::None),
            "{area:?}"
        );
    }
    assert!(policy.allows(ApiArea::Terminal, ApiAccess::Read, ApiExtra::None));
    assert!(!policy.allows(ApiArea::Terminal, ApiAccess::Control, ApiExtra::None));
    assert!(!policy.allows(ApiArea::Browser, ApiAccess::Read, ApiExtra::Passwords));
    assert!(policy.allows(ApiArea::Panels, ApiAccess::Control, ApiExtra::Skills));
    for area in [ApiArea::Canvas, ApiArea::Notification] {
        assert!(
            !policy.allows(area, ApiAccess::ReadOrControl, ApiExtra::None),
            "{area:?}"
        );
    }
    // Missing or invalid keys follow the catalog; the policy round-trips
    // through its catalog keys.
    let mut values = policy.to_settings();
    assert_eq!(values.len(), 17);
    assert!(values.keys().all(|key| SettingsTable::workspace().has(key)));
    assert_eq!(CliPolicy::from_settings(&values), policy);
    values.remove("cliEnabled");
    values.insert("cliTerminalInputEnabled".into(), "yes".into());
    assert_eq!(CliPolicy::from_settings(&values), policy);
    values.insert("cliTerminalInputEnabled".into(), true.into());
    assert!(CliPolicy::from_settings(&values).terminal.control);
}
#[test]
fn panel_api_pages_and_cli_metadata_are_bounded_ordered_and_scope_checked() {
    let epoch = EpochId::new("e").unwrap();
    let request = api::PanelsRequest {
        after: None,
        limit: 1,
    };
    let mut reply = api::PanelsReply {
        caller: cate_protocol::terminal_rpc::SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new("caller").unwrap(),
            generation: 1,
        },
        epoch,
        sequence: 2,
        panels: vec![api::ApiPanel {
            id: PanelId::new("p").unwrap(),
            kind: PanelKind::Terminal,
            title: "terminal".into(),
        }],
        next: Some(PanelId::new("p").unwrap()),
    };
    assert!(reply.matches(&request));
    reply.next = Some(PanelId::new("other").unwrap());
    assert!(!reply.matches(&request));
    reply.next = None;
    reply.caller.generation = 0;
    assert!(!reply.matches(&request));
    assert!(
        !api::PanelsRequest {
            after: None,
            limit: 0
        }
        .valid()
    );
    assert!(
        !api::PanelsRequest {
            after: None,
            limit: api::MAX_PANELS + 1
        }
        .valid()
    );
    assert_eq!(api::PANEL_LIST.method, api::Panels::SPEC);
    assert_eq!(api::PANEL_LIST.method.scope, MethodScope::ExternalApi);
    assert_eq!(api::PANEL_LIST.words, ["panels", "list"]);
    assert_eq!(api::PANEL_LIST.target, api::ApiTarget::None);
    assert_eq!(api::PANEL_LIST.access, ApiAccess::Read);
    assert!(
        api::METHODS
            .iter()
            .all(|s| matches!(s.scope, MethodScope::Recovery | MethodScope::ExternalApi))
    );
    assert!(
        !cate_protocol::workspace_rpc::METHODS
            .iter()
            .any(|m| m.name == api::PANELS)
    );
}
