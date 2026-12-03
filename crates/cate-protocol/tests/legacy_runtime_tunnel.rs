use cate_protocol::{
    RpcErrorCode,
    tunnel_rpc::{Call, OPEN},
};
use serde_json::json;

#[test]
fn tunnel_open_accepts_only_a_nonzero_tcp_port() {
    assert!(matches!(
        Call::decode(OPEN, json!({ "port": 3000 })),
        Ok(Call::Open(request)) if request.port.get() == 3000
    ));
    for params in [
        json!({ "port": 0 }),
        json!({ "port": 70000 }),
        json!({ "port": 3000, "host": "10.0.0.1" }),
        json!({ "port": 3000, "host": "localhost" }),
        json!({ "port": 3000, "host": "example.test" }),
        json!({ "port": 3000, "host": "0.0.0.0" }),
    ] {
        assert!(
            matches!(
                Call::decode(OPEN, params.clone()),
                Err(error) if error.code == RpcErrorCode::InvalidRequest
            ),
            "{params}",
        );
    }
}
