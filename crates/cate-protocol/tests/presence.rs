use cate_model::PanelId;
use cate_protocol::{
    MethodScope, RpcMethod, document_rpc,
    presence_rpc::{self as rpc, Attention, PresenceReport},
    workspace_rpc,
};
use serde_json::json;
use std::collections::BTreeSet;
#[test]
fn presence_reports_are_strict_bounded_and_have_workspace_contracts() {
    let report = PresenceReport {
        report: 1,
        viewed: BTreeSet::from([PanelId::new("panel").unwrap()]),
        focused: Some(PanelId::new("panel").unwrap()),
        attention: Attention::Active,
        active: true,
    };
    assert!(report.valid());
    let mut wire = serde_json::to_value(&report).unwrap();
    wire["device"] = json!("spoofed");
    assert!(rpc::Update::decode_params(wire).is_err());
    let mut invalid = report.clone();
    invalid.report = 0;
    assert!(!invalid.valid());
    invalid.report = 1;
    invalid.focused = Some(PanelId::new("other").unwrap());
    assert!(!invalid.valid());
    invalid.viewed = (0..=rpc::MAX_VIEWED_PANELS)
        .map(|index| PanelId::new(format!("panel-{index}")).unwrap())
        .collect();
    invalid.focused = None;
    assert!(!invalid.valid());
    let names: std::collections::BTreeSet<_> = workspace_rpc::METHODS
        .iter()
        .map(|method| method.name)
        .collect();
    assert_eq!(names.len(), workspace_rpc::METHODS.len());
    assert_eq!(
        workspace_rpc::METHODS.len(),
        document_rpc::METHODS.len()
            + rpc::METHODS.len()
            + cate_protocol::file_rpc::METHODS.len()
            + cate_protocol::github_rpc::METHODS.len()
            + cate_protocol::trust_rpc::METHODS.len()
            + cate_protocol::screen_rpc::METHODS.len()
            + cate_protocol::terminal_rpc::METHODS.len()
            + cate_protocol::runtime_rpc::METHODS.len()
            + cate_protocol::browser_data_rpc::METHODS.len()
            + cate_protocol::browser_history_rpc::METHODS.len()
            + cate_protocol::browser_password_rpc::METHODS.len()
            + cate_protocol::agent_rpc::METHODS.len()
            + cate_protocol::skill_rpc::METHODS.len()
            + cate_protocol::repository_rpc::METHODS.len()
            + cate_protocol::notification_rpc::METHODS.len()
            + cate_protocol::tunnel_rpc::METHODS.len()
    );
    for method in rpc::METHODS {
        assert_eq!(method.scope, MethodScope::Workspace);
        assert!(workspace_rpc::METHODS.contains(method));
    }
    assert_eq!(rpc::Poll::SPEC.timeout_ms, 30000);
    assert_eq!(rpc::Update::SPEC.timeout_ms, 1000);
}
