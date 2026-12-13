use cate_protocol::{
    MethodScope, RpcMethod,
    runtime_rpc::{MAX_MACHINE_NAME, Machine, RuntimeMachine},
    skill_rpc::{ReinstallBundled, ReinstallBundledSkill, ReinstalledBundledSkill},
};
use serde_json::json;

#[test]
fn a_machine_name_from_a_peer_is_shown_only_when_short_and_printable() {
    let read = |name: serde_json::Value| {
        Machine::decode_output(json!({ "name": name, "sleeps": false })).unwrap()
    };
    assert_eq!(read(json!("studio")).name(), Some("studio"));
    for name in [
        json!(null),
        json!(""),
        json!("  "),
        json!("studio\nDelete it"),
        json!("\u{1b}[31mred"),
        json!("a".repeat(MAX_MACHINE_NAME + 1)),
    ] {
        let machine = read(name);
        // An unusable name still says whether the machine sleeps.
        assert_eq!((machine.name(), machine.sleeps), (None, false));
    }
    assert_eq!(Machine::SPEC.scope, MethodScope::Workspace);
}

#[test]
fn a_machine_is_named_by_its_host_without_the_local_domain() {
    let name = |host| RuntimeMachine::new(host, true).name().map(str::to_owned);
    assert_eq!(name("MacBook.local").as_deref(), Some("MacBook"));
    assert_eq!(name("vps-1.example").as_deref(), Some("vps-1.example"));
    assert_eq!(name(".local"), None);
    assert_eq!(name(""), None);
}

#[test]
fn a_bundled_reinstall_names_one_skill_and_counts_its_agents() {
    let request = |id: &str| ReinstallBundledSkill { id: id.into() };
    assert!(request("cate/cate-cli").valid());
    for id in ["cate-cli", "owner/cate-cli", "cate/../cate-cli", "cate/"] {
        assert!(!request(id).valid(), "{id}");
    }
    assert_eq!(
        serde_json::to_value(ReinstalledBundledSkill {
            installed_targets: 2
        })
        .unwrap(),
        json!({ "installedTargets": 2 })
    );
    assert_eq!(ReinstallBundled::SPEC.scope, MethodScope::Workspace);
}
