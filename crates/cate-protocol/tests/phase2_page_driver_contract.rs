use cate_protocol::{
    RpcMethod,
    browser_data_rpc::{PageAction, PagePoint, PagePress},
    external_api::BrowserDrive,
};
use serde_json::json;

#[test]
#[ignore = "gap: browser-screenshot-profile-admission"]
fn screenshot_profiling_is_an_explicit_page_driver_request() {
    let plain = BrowserDrive::decode_params(json!({
        "target": "private-fixture-tab",
        "action": { "kind": "screenshot" },
    }))
    .unwrap();
    assert!(plain.valid());
    assert_eq!(plain.action, PageAction::Screenshot);

    let profiled = json!({
        "target": "private-fixture-tab",
        "action": { "kind": "screenshot", "profile": true },
    });
    let request = BrowserDrive::decode_params(profiled.clone())
        .expect("an explicit screenshot profile request should reach the page driver");
    assert!(request.valid());
    assert_eq!(serde_json::to_value(request).unwrap(), profiled);
}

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
            at: PagePoint { x: 20, y: 20 },
            options: Default::default(),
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
fn page_driver_accepts_keys_with_modifiers_and_excludes_unimplemented_semantic_operations() {
    let target = "private-fixture-tab";
    let press = BrowserDrive::decode_params(json!({
        "target": target,
        "action": { "kind": "press", "press": {
            "key": "Enter", "shift": true, "control": false, "alt": false, "meta": false
        } },
    }))
    .unwrap();
    assert!(press.valid());
    assert_eq!(
        press.action,
        PageAction::Press {
            press: "Shift+Enter".parse::<PagePress>().unwrap()
        }
    );
    for action in [
        json!({ "kind": "press", "key": "Enter" }),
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
