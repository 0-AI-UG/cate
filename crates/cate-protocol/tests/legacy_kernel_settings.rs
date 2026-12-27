use cate_model::{AgentHookMode, AgentProvider};
use cate_protocol::{
    RpcErrorCode,
    runtime_rpc::{Call, DirectNetworkMode, SET_MACHINE_SETTING},
};
use serde_json::json;

#[test]
fn workspace_setting_commands_reject_unknown_keys_and_wrong_types() {
    let valid = json!({"key": "cliEnabled", "value": false});
    assert!(matches!(
        Call::decode(SET_MACHINE_SETTING, valid.clone()),
        Ok(Call::SetMachineSetting(change)) if change.value == json!(false)
    ));

    let mut unknown = valid.clone();
    unknown["nope"] = 1.into();
    let mut wrong_type = valid;
    wrong_type["key"] = 14.into();
    for rejected in [unknown, wrong_type] {
        assert!(matches!(
            Call::decode(SET_MACHINE_SETTING, rejected),
            Err(error) if error.code == RpcErrorCode::InvalidRequest
        ));
    }
}

#[test]
fn agent_hook_choice_keeps_only_what_is_off() {
    let stored = json!({"claude-code": "on", "codex": "off", "cursor": "off"});
    assert_eq!(cate_model::agents_off(&stored), [AgentProvider::Codex]);
    let on = cate_model::with_agent_hook_mode(&stored, AgentProvider::Codex, AgentHookMode::On);
    assert_eq!(cate_model::agents_off(&on), []);
    assert_eq!(on["cursor"], "off", "what another agent said stays");
}

#[test]
fn settings_keep_typed_runtime_defaults_and_reject_invalid_values() {
    assert_eq!(
        serde_json::from_value::<DirectNetworkMode>(json!("off")).unwrap(),
        DirectNetworkMode::Off
    );
    assert!(serde_json::from_value::<DirectNetworkMode>(json!("lan")).is_err());
    let workspace = cate_model::settings::SettingsTable::machine();
    assert_eq!(
        workspace.default_value("browserSearchEngine"),
        Some(json!("google"))
    );
    assert!(!workspace.validate("browserSearchEngine", &json!("yahoo")));
}
