use cate_model::{AgentHookMode, AgentProvider};
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{HookPolicy, HookPolicySnapshot},
    runtime_rpc::{Call, DirectNetworkMode, LifetimeActivity, SET_ALWAYS_AVAILABLE},
};
use serde_json::json;

#[test]
fn workspace_setting_commands_reject_unknown_keys_and_wrong_types() {
    let valid = json!({
        "epoch": "fixture",
        "expectedRevision": 0,
        "alwaysAvailable": false
    });
    assert!(matches!(
        Call::decode(SET_ALWAYS_AVAILABLE, valid.clone()),
        Ok(Call::SetAlwaysAvailable(change)) if !change.always_available
    ));

    let mut unknown = valid.clone();
    unknown["nope"] = 1.into();
    let mut device_key = valid.clone();
    device_key["editorFontSize"] = 14.into();
    let mut wrong_type = valid;
    wrong_type["alwaysAvailable"] = "yes".into();
    for rejected in [unknown, device_key, wrong_type] {
        assert!(matches!(
            Call::decode(SET_ALWAYS_AVAILABLE, rejected),
            Err(error) if error.code == RpcErrorCode::InvalidRequest
        ));
    }
}

#[test]
fn workspace_hook_policy_accepts_explicit_provider_modes_and_rejects_nested_workspaces() {
    use cate_protocol::RpcMethod;

    let values = json!({
        "cursor": {"epoch": "fixture", "revision": 0},
        "overrides": {"claude-code": "on", "codex": "off"}
    });
    let decoded: HookPolicySnapshot = HookPolicy::decode_output(values.clone()).unwrap();
    assert_eq!(
        decoded.overrides,
        [
            (AgentProvider::ClaudeCode, AgentHookMode::On),
            (AgentProvider::Codex, AgentHookMode::Off)
        ]
        .into()
    );

    let mut nested = values;
    nested["overrides"] = json!({"ws1": {"claude-code": "on"}});
    assert!(HookPolicy::decode_output(nested).is_err());
}

#[test]
fn settings_keep_typed_runtime_defaults_and_reject_invalid_values() {
    let LifetimeActivity {
        agents,
        commands,
        clients,
    } = LifetimeActivity::default();
    assert!(!agents && !commands && clients);
    assert!(
        serde_json::from_value::<LifetimeActivity>(json!({
            "agents": true,
            "commands": "sometimes",
            "clients": true
        }))
        .is_err()
    );
    assert_eq!(
        serde_json::from_value::<DirectNetworkMode>(json!("off")).unwrap(),
        DirectNetworkMode::Off
    );
    assert!(serde_json::from_value::<DirectNetworkMode>(json!("lan")).is_err());
    let workspace = cate_model::settings::SettingsTable::workspace();
    assert_eq!(
        workspace.default_value("browserSearchEngine"),
        Some(json!("google"))
    );
    assert!(!workspace.validate("browserSearchEngine", &json!("yahoo")));
}
