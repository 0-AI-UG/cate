//! Local push stand-in for the iOS notification service extension fixture.
//! The runtime push service seals events for the key the simulator app
//! created. A capturing sender takes the place of Cate Connect and APNs and
//! writes each push as the APNs payload the extension receives.

use cate_engine::{ConnectPush, PushDelivery, PushEvent, PushSender, PushService};
use cate_protocol::push::{PUSH_KEY_BYTES, PushWorkspace, encode_push_key};
use cate_test_support::TestRun;
use std::{fs, path::Path, sync::Mutex};

struct StandIn(Mutex<Vec<ConnectPush>>);

impl PushSender for StandIn {
    fn available(&self) -> bool {
        true
    }
    async fn push(&self, push: ConnectPush) -> PushDelivery {
        self.0.lock().unwrap().push(push);
        PushDelivery::Sent
    }
}

fn apns_payload(push: &ConnectPush) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "aps": {
            "alert": { "title": "Cate", "body": "New activity" },
            "mutable-content": 1,
        },
        "s": push.sealed,
    }))
    .unwrap()
}

#[tokio::test]
#[ignore = "seals pushes for the Swift notification extension fixture"]
async fn serve_mobile_push_fixture() {
    let output = std::env::var_os("CATE_TEST_MOBILE_PUSH_FIXTURE_ROOT")
        .map(std::path::PathBuf::from)
        .expect("Swift push fixture directory");
    assert!(output.is_absolute() && output.is_dir());
    let key = fs::read_to_string(output.join("device-push-key.b64")).unwrap();
    let state = TestRun::new_in(Path::new("/tmp")).unwrap();
    let push = PushService::open(
        &state.root().join("push.json"),
        "fixture-machine".into(),
        || 7,
    )
    .unwrap();
    let workspace = PushWorkspace {
        id: "fixture-runtime".into(),
        name: "cate-push-fixture".into(),
    };
    let sender = StandIn(Mutex::new(Vec::new()));
    let device_target = format!("apns:sandbox:{}", "ab".repeat(32));
    let foreign_target = format!("apns:sandbox:{}", "cd".repeat(32));
    assert!(
        push.register("simulator", &device_target, key.trim(), Some(&sender))
            .unwrap()
            .registered
    );
    push.register(
        "other-device",
        &foreign_target,
        &encode_push_key(&[9; PUSH_KEY_BYTES]),
        Some(&sender),
    )
    .unwrap();
    push.notify(
        &workspace,
        &PushEvent {
            kind: "agent.needsInput".into(),
            panel_id: Some("fixture-agent".into()),
            title: "Claude Code needs input".into(),
            body: "Claude Code is waiting for your response.".into(),
            ask_id: None,
            subject: Some("fixture-agent".into()),
        },
        Some(&sender),
    )
    .await;
    push.forget_device("other-device").unwrap();
    push.notify(
        &workspace,
        &PushEvent {
            kind: "runtime.warning".into(),
            panel_id: None,
            title: "Build done".into(),
            body: "All green".into(),
            ask_id: None,
            subject: None,
        },
        Some(&sender),
    )
    .await;
    let sent = sender.0.into_inner().unwrap();
    let targets: Vec<_> = sent.iter().map(|push| push.target.as_str()).collect();
    assert_eq!(targets, [&device_target, &foreign_target, &device_target]);
    for (name, push) in [
        ("agent", &sent[0]),
        ("foreign", &sent[1]),
        ("notice", &sent[2]),
    ] {
        fs::write(output.join(format!("{name}.apns")), apns_payload(push)).unwrap();
    }
    fs::write(
        output.join("collapse-ids.txt"),
        format!(
            "agent {}\nforeign {}\nnotice {}\n",
            sent[0].collapse_id, sent[1].collapse_id, sent[2].collapse_id
        ),
    )
    .unwrap();
    assert_eq!(sent[0].collapse_id, "fixture-runtime.fixture-agent");
    assert_eq!(sent[2].collapse_id, "fixture-runtime.notice.7");
}
