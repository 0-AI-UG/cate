use cate_model::{AgentHookKind, AgentProvider, normalize_agent_hook};
use cate_protocol::{
    Message, RpcMethod,
    external_api::{AgentHookReport, ReportAgentHook},
};
use serde_json::json;

#[test]
fn native_hook_report_preserves_unknown_payload_fields_without_accepting_caller_identity() {
    assert!(serde_json::from_value::<AgentProvider>(json!("not-an-agent")).is_err());
    let payload = json!({"hook_event_name":"Stop","session_id":"sid","turn_id":"last-turn","extra":{"deep":true}});
    let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
    assert_eq!(event.kind, AgentHookKind::TurnEnd);
    assert_eq!(event.session_id, Some("sid"));
    assert!(
        normalize_agent_hook(
            AgentProvider::ClaudeCode,
            &json!({"hook_event_name":"untracked"})
        )
        .is_none()
    );

    let report = AgentHookReport {
        payload: payload.as_object().unwrap().clone(),
    };
    let Message::Request { id, method, params } = ReportAgentHook::request(9, &report).unwrap()
    else {
        panic!("expected a native agent hook request");
    };
    assert_eq!(id, 9);
    assert_eq!(method, "api.agent.hook");
    assert_eq!(params, json!({"payload":payload}));
    assert_eq!(
        ReportAgentHook::decode_params(params).unwrap().payload,
        report.payload
    );
    assert!(
        ReportAgentHook::decode_params(json!({"payload":payload,"terminalId":"term-9"})).is_err()
    );
}
