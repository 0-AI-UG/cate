use cate_model::EpochId;
use cate_protocol::{MethodScope, RpcMethod, screen_rpc as rpc, terminal_screen::Cursor};
#[test]
fn screen_methods_are_typed_workspace_reads_with_strict_scope_and_request_fields() {
    assert_eq!(rpc::Next::SPEC.scope, MethodScope::Workspace);
    assert_eq!(rpc::Close::SPEC.scope, MethodScope::Workspace);
    let request = rpc::ScreenNext {
        viewer: 1,
        told: Default::default(),
        history_offset: 0,
        measured_at: None,
        view: 1,
        terminal: 2,
        after: Some(Cursor {
            viewport: 0,
            epoch: EpochId::new("epoch").unwrap(),
            terminal: 2,
            revision: 3,
        }),
        hidden: false,
        vt: None,
    };
    assert!(request.valid());
    assert!(matches!(
        rpc::Call::decode("screen.next", serde_json::to_value(&request).unwrap()).unwrap(),
        rpc::Call::Next(_)
    ));
    let mut invalid = request.clone();
    invalid.view = 0;
    assert!(!invalid.valid());
    invalid = request;
    invalid.after.as_mut().unwrap().terminal = 4;
    assert!(!invalid.valid());
    assert!(
        rpc::Call::decode(
            "screen.next",
            serde_json::json!({"view":1,"terminal":2,"historyOffset":0,"after":null,"program":"/bin/sh"})
        )
        .is_err()
    );
    assert!(
        rpc::ScreenExit {
            code: Some(0),
            signal: None
        }
        .valid()
    );
    assert!(
        rpc::ScreenExit {
            code: None,
            signal: Some(9)
        }
        .valid()
    );
    assert!(
        !rpc::ScreenExit {
            code: None,
            signal: None
        }
        .valid()
    );
    assert!(
        !rpc::ScreenExit {
            code: Some(0),
            signal: Some(9)
        }
        .valid()
    );
}
