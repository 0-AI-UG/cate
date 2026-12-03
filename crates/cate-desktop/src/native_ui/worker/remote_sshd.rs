use cate_transport::machine::SshTarget;
use std::path::{Path, PathBuf};
use tokio::process::Child;

pub(super) async fn private_ssh(root: &Path) -> (Child, SshTarget, PathBuf) {
    let cate_test_support::PrivateSsh {
        daemon,
        destination,
        port,
        identity_file,
        launcher,
    } = cate_test_support::private_ssh(root).await;
    let target = SshTarget {
        destination,
        port: Some(port),
        identity_file: Some(identity_file),
        jump: None,
    };
    (daemon, target, launcher)
}
