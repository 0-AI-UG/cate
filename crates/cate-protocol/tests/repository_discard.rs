use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{DiscardRequest, WorktreeRepositorySelection},
};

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
