use cate_model::EpochId;
use cate_protocol::{
    MethodScope, RpcMethod,
    trust_rpc::{self as rpc, TrustChange, TrustCursor, TrustHealth, TrustSnapshot},
};
#[test]
fn trust_contracts_require_ready_grants_and_strict_workspace_scopes() {
    let cursor = TrustCursor {
        epoch: EpochId::new("epoch").unwrap(),
        revision: 0,
    };
    for health in [
        TrustHealth::Ready,
        TrustHealth::Changing,
        TrustHealth::Blocked,
        TrustHealth::Stopped,
    ] {
        assert!(
            TrustSnapshot {
                cursor: cursor.clone(),
                trusted: false,
                decided: false,
                health
            }
            .valid()
        );
        assert_eq!(
            TrustSnapshot {
                cursor: cursor.clone(),
                trusted: true,
                decided: true,
                health
            }
            .valid(),
            health == TrustHealth::Ready
        );
    }
    assert!(
        !TrustSnapshot {
            cursor: cursor.clone(),
            trusted: true,
            decided: false,
            health: TrustHealth::Ready
        }
        .valid()
    );
    let change = TrustChange {
        expected: cursor,
        trusted: true,
    };
    let mut wire = serde_json::to_value(&change).unwrap();
    assert_eq!(rpc::Change::decode_params(wire.clone()).unwrap(), change);
    wire["device"] = serde_json::json!("spoofed");
    assert!(rpc::Change::decode_params(wire).is_err());
    for method in rpc::METHODS {
        assert_eq!(method.scope, MethodScope::Workspace);
        assert!(cate_protocol::workspace_rpc::METHODS.contains(method));
    }
}
