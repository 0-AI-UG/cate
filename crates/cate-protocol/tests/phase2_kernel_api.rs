use cate_model::{PanelKind, settings::SettingsTable};
use cate_protocol::{
    MethodScope, RpcErrorCode, RpcMethod,
    cli_rpc::{ApiAccess, ApiArea, ApiExtra, CliPolicy},
    external_api as api,
};
use serde_json::json;
use std::collections::BTreeSet;

#[test]
fn the_external_catalog_keeps_wire_names_areas_and_typed_panel_targets() {
    assert_eq!(api::Panels::SPEC.name, "api.panels");
    assert_eq!(api::PANEL_LIST.target, api::ApiTarget::None);
    assert_eq!(api::PANEL_LIST.area, ApiArea::Panels);
    assert_eq!(api::InspectTerminal::SPEC.name, "api.terminal.inspect");
    assert_eq!(api::TERMINAL_INSPECT.target, api::ApiTarget::Terminal);
    assert_eq!(api::TERMINAL_INSPECT.area, ApiArea::Terminal);
    assert_eq!(api::BROWSER_TABS_LIST.target, api::ApiTarget::Panel);
    assert_eq!(api::BROWSER_TABS_LIST.area, ApiArea::Browser);
    let params = api::BrowserTabs::decode_params(json!({"target": "example-browser"})).unwrap();
    let target = params.panel_request();
    assert_eq!(target.kind, Some(PanelKind::Browser));
    assert_eq!(target.target.as_deref(), Some("example-browser"));
    assert!(matches!(
        api::Call::decode(cate_protocol::api::Version::SPEC.name, json!(null)),
        Ok(api::Call::Version(()))
    ));
}

#[test]
fn external_method_names_and_cli_commands_are_unique_and_admitted_in_one_scope() {
    let mut names = BTreeSet::new();
    for method in api::METHODS {
        assert!(
            names.insert(method.name),
            "duplicate method {}",
            method.name
        );
        assert!(method.name.split('.').all(|segment| {
            !segment.is_empty()
                && segment.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && segment.as_bytes()[0].is_ascii_lowercase()
        }));
        assert!(method.timeout_ms > 0);
        if method.name != cate_protocol::api::Version::SPEC.name {
            assert_eq!(method.scope, MethodScope::ExternalApi);
            assert!(method.name.starts_with("api."));
        }
    }

    let mut commands = BTreeSet::new();
    for command in api::COMMANDS {
        assert!(commands.insert(command.words));
        assert!(command.words.iter().all(|word| !word.is_empty()));
        assert!(api::METHODS.contains(&command.method));
        assert_eq!(command.method.scope, MethodScope::ExternalApi);
        assert!(
            !cate_protocol::workspace_rpc::METHODS
                .iter()
                .any(|method| method.name == command.method.name)
        );
    }
    let unknown = api::Call::decode("api.terminal..inspect", json!({}));
    assert!(matches!(unknown, Err(error) if error.code == RpcErrorCode::MethodNotFound));
}

#[test]
fn adjustable_agent_wait_uses_a_bounded_argument_within_its_transport_deadline() {
    for timeout_ms in [api::AGENT_WAIT_MIN_MS, 30_000, api::AGENT_WAIT_MAX_MS] {
        let request = api::WaitForAgents::decode_params(json!({
            "panels": ["agent-a", "agent-b"], "timeoutMs": timeout_ms
        }))
        .unwrap();
        assert_eq!(request.panels, ["agent-a", "agent-b"]);
        assert_eq!(request.timeout_ms, timeout_ms);
        assert!(request.valid());
        assert!(request.timeout_ms < api::WaitForAgents::SPEC.timeout_ms);
    }
    assert_eq!(api::InspectTerminal::SPEC.timeout_ms, 5_000);
    assert_eq!(api::Panels::SPEC.timeout_ms, 5_000);
}

#[test]
fn typed_args_accept_optional_selector_defaults_and_refuse_invalid_shapes() {
    let default = api::InspectTerminal::decode_params(json!({})).unwrap();
    assert!(default.selector.is_none());
    assert!(default.valid());
    let bound = api::InspectTerminal::decode_params(json!({"selector": "term-a"})).unwrap();
    assert_eq!(bound.selector.as_deref(), Some("term-a"));
    assert!(bound.valid());

    for invalid in [
        json!({}),
        json!({"panels": ["agent-a"], "timeoutMs": null}),
        json!({"panels": "agent-a", "timeoutMs": 5000}),
        json!({"panels": [17], "timeoutMs": 5000}),
        json!({"panels": ["agent-a"], "timeoutMs": 5000.5}),
        json!({"panels": ["agent-a"], "timeoutMs": 5000, "panelId": "other"}),
    ] {
        let failure = api::Call::decode(api::WAIT_FOR_AGENTS, invalid);
        assert!(matches!(failure, Err(error) if error.code == RpcErrorCode::InvalidRequest));
    }
    for (selector, timeout_ms) in [
        ("", 5000),
        ("\n", 5000),
        ("agent-a", api::AGENT_WAIT_MIN_MS - 1),
        ("agent-a", api::AGENT_WAIT_MAX_MS + 1),
    ] {
        let parsed = api::WaitForAgents::decode_params(json!({
            "panels": [selector], "timeoutMs": timeout_ms
        }))
        .unwrap();
        assert!(!parsed.valid());
    }
}

#[test]
fn only_a_declared_opaque_payload_accepts_unregistered_argument_keys() {
    let payload = json!({"toolName": "fixture", "provider_field": {"emit": false}});
    let accepted =
        api::ReportAgentHook::decode_params(json!({"payload": payload.clone()})).unwrap();
    assert_eq!(json!(accepted.payload), payload);
    assert!(
        api::ReportAgentHook::decode_params(json!({"payload": payload, "emit": false})).is_err()
    );
    assert!(
        api::InspectTerminal::decode_params(json!({"selector": "term-a", "emit": false})).is_err()
    );
}

#[test]
fn cli_permission_catalog_requires_master_area_and_opt_in_cells_independently() {
    let catalog = SettingsTable::workspace();
    let mut values = CliPolicy::default().to_settings();
    for key in [
        "cliEnabled",
        "cliTerminalReadEnabled",
        "cliTerminalInputEnabled",
        "cliBrowserPasswordsEnabled",
        "cliSkillInstallEnabled",
    ] {
        assert!(catalog.validate(key, &values[key]), "{key}");
    }

    values["cliTerminalReadEnabled"] = true.into();
    let policy = CliPolicy::from_settings(&values);
    assert!(!policy.allows(ApiArea::Terminal, ApiAccess::Read, ApiExtra::None));
    values["cliEnabled"] = true.into();
    let policy = CliPolicy::from_settings(&values);
    assert!(policy.allows(ApiArea::Terminal, ApiAccess::Read, ApiExtra::None));
    assert!(!policy.allows(ApiArea::Terminal, ApiAccess::Control, ApiExtra::None));
    assert!(!policy.allows(ApiArea::Terminal, ApiAccess::Read, ApiExtra::Passwords));

    values["cliBrowserPasswordsEnabled"] = true.into();
    let policy = CliPolicy::from_settings(&values);
    assert!(policy.allows(ApiArea::Terminal, ApiAccess::Read, ApiExtra::Passwords));
    assert!(!policy.allows(ApiArea::Browser, ApiAccess::Read, ApiExtra::Passwords));
}

#[test]
#[ignore = "gap: external-api-command-opt-ins"]
fn browser_password_and_skill_commands_declare_their_opt_in_areas() {
    let password_commands: Vec<_> = api::COMMANDS
        .iter()
        .filter(|command| command.extra == ApiExtra::Passwords)
        .collect();
    let skill_commands: Vec<_> = api::COMMANDS
        .iter()
        .filter(|command| command.extra == ApiExtra::Skills)
        .collect();
    assert!(
        !password_commands.is_empty() && !skill_commands.is_empty(),
        "expected catalogued password and skill opt-ins, found {} password and {} skill commands",
        password_commands.len(),
        skill_commands.len()
    );
    assert!(
        password_commands
            .iter()
            .all(|command| command.area == ApiArea::Browser)
    );
}
