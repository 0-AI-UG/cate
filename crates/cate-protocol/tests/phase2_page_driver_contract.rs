use cate_protocol::{
    RpcMethod,
    browser_data_rpc::{PageAction, PageKeyName, PagePoint},
    external_api::BrowserDrive,
};
use serde_json::json;

#[test]
fn coordinate_driver_does_not_promote_selectors_or_observation_ids_to_viewport_points() {
    let target = "private-fixture-tab";
    let point = BrowserDrive::decode_params(json!({
        "target": target,
        "action": { "kind": "click", "at": { "x": 20, "y": 20 } },
    }))
    .unwrap();
    assert!(point.valid());
    assert_eq!(
        point.action,
        PageAction::Click {
            at: PagePoint { x: 20, y: 20 }
        }
    );
    for action in [
        json!({ "kind": "click", "at": "#save" }),
        json!({ "kind": "click", "at": 999 }),
        json!({ "kind": "click", "at": { "x": 20, "y": 20 }, "observationId": "fixture" }),
    ] {
        assert!(
            BrowserDrive::decode_params(json!({ "target": target, "action": action })).is_err()
        );
    }
}

#[test]
fn page_driver_accepts_named_keys_and_excludes_unimplemented_semantic_operations() {
    let target = "private-fixture-tab";
    let press = BrowserDrive::decode_params(json!({
        "target": target,
        "action": { "kind": "press", "key": "enter" },
    }))
    .unwrap();
    assert!(press.valid());
    assert_eq!(
        press.action,
        PageAction::Press {
            key: PageKeyName::Enter
        }
    );
    for action in [
        json!({ "kind": "press", "key": "Shift+1" }),
        json!({ "kind": "getAttribute", "target": 1, "attribute": "src" }),
        json!({ "kind": "getAXState" }),
        json!({ "kind": "upload", "files": ["private-fixture.txt"] }),
        json!({ "kind": "hover", "target": 1 }),
        json!({ "kind": "console", "level": "error" }),
        json!({ "kind": "network", "failed": true }),
        json!({ "kind": "dialog", "action": "accept" }),
    ] {
        assert!(
            BrowserDrive::decode_params(json!({ "target": target, "action": action })).is_err()
        );
    }
}
