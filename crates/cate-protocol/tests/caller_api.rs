use cate_model::{EpochId, PanelId, PanelKind};
use cate_protocol::{MethodScope, RpcMethod, cli_rpc::*, external_api as api};
#[test]
fn the_one_switch_and_the_opt_in_each_refuse_with_their_own_message() {
    let passwords = Some(ApiOptIn::BrowserPasswords);
    let mut policy = CliPolicy {
        enabled: false,
        passwords: true,
        notify: true,
    };
    for opt_in in [None, passwords] {
        assert_eq!(policy.denial(opt_in), Some(CLI_DISABLED_MESSAGE));
    }
    policy.enabled = true;
    policy.passwords = false;
    assert!(policy.allows(None));
    assert_eq!(
        policy.denial(passwords),
        Some(
            "browser-passwords-disabled: turn on “Agents can use saved passwords” in Cate Settings → Agents"
        )
    );
    policy.passwords = true;
    assert!(policy.allows(passwords));
    assert!(!CliPolicy::default().allows(None));
}
#[test]
fn a_fresh_workspace_allows_the_cli_but_not_passwords() {
    use cate_model::settings::SettingsTable;
    let policy = CliPolicy::from_settings(&SettingsTable::machine().defaults());
    assert!(policy.enabled && !policy.passwords);
    // Missing or invalid keys follow the catalog; the policy round-trips
    // through its catalog keys.
    let mut values = policy.to_settings();
    assert_eq!(values.len(), 3);
    assert!(values.keys().all(|key| SettingsTable::machine().has(key)));
    assert_eq!(CliPolicy::from_settings(&values), policy);
    values.remove("cliEnabled");
    values.insert("cliBrowserPasswordsEnabled".into(), "yes".into());
    assert_eq!(CliPolicy::from_settings(&values), policy);
    values.insert("cliBrowserPasswordsEnabled".into(), true.into());
    assert!(CliPolicy::from_settings(&values).passwords);
    // The removed per-area switches no longer exist.
    for key in [
        "cliTerminalInputEnabled",
        "cliBrowserControlEnabled",
        "cliPanelReadEnabled",
    ] {
        assert!(!SettingsTable::machine().has(key), "{key}");
    }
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
        panels: vec![api::PanelRow {
            id: PanelId::new("p").unwrap(),
            kind: PanelKind::Terminal,
            title: "terminal".into(),
            focused: true,
            worktree: None,
            file: None,
            url: None,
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
    assert_eq!(api::PANEL_LIST.words, ["panel", "list"]);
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
