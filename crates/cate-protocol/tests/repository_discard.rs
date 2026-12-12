use cate_model::{Discard, PanelId, WorktreeId};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        DiscardRequest, DiscardWorktreeRequest, ForgetMissingWorktreesRequest,
        WorktreeRepositorySelection,
    },
};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn discard_requires_a_confined_file_path_and_an_observed_checkout() {
    let mut discard = DiscardRequest {
        checkout: Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        }),
        path: FilePath::Utf8("folder/naïve file.txt".into()),
    };
    assert!(discard.valid());

    discard.checkout.as_mut().unwrap().observation = "old".into();
    assert!(!discard.valid());
    discard.checkout = None;
    assert!(discard.valid());

    for path in ["../outside.txt", "/tmp/other.txt", "folder/./note", ""] {
        discard.path = FilePath::Utf8(path.into());
        assert!(!discard.valid(), "{path:?}");
    }
}

#[test]
fn the_answers_for_a_worktrees_panels_travel_as_pairs() {
    let discard = BTreeMap::from([(
        PanelId::new("shell").unwrap(),
        Discard::Work("stamp".into()),
    )]);
    let pairs = serde_json::to_value(discard.iter().collect::<Vec<_>>()).unwrap();
    let removal = DiscardWorktreeRequest {
        worktree: WorktreeId::new("topic").unwrap(),
        shown: None,
        discard: discard.clone(),
    };
    let forget = ForgetMissingWorktreesRequest {
        worktree: None,
        discard,
    };
    let removal_wire = serde_json::to_value(&removal).unwrap();
    let forget_wire = serde_json::to_value(&forget).unwrap();
    assert!(pairs.is_array());
    assert_eq!(removal_wire["discard"], pairs);
    assert_eq!(forget_wire["discard"], pairs);
    let read: DiscardWorktreeRequest = serde_json::from_value(removal_wire.clone()).unwrap();
    assert_eq!(read, removal);

    let mut twice = removal_wire;
    twice["discard"] = json!([pairs[0], pairs[0]]);
    assert!(serde_json::from_value::<DiscardWorktreeRequest>(twice).is_err());
}
