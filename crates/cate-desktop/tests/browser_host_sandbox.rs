#![cfg(target_os = "macos")]

use cate_desktop::BrowserHost;
use cate_foundation::prepare_private_directory;
use cate_protocol::browser_host::RendererStatus;
use cate_test_support::TestRun;
use std::path::PathBuf;

fn artifact(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("missing {name}")))
        .canonicalize()
        .unwrap()
}

/// The desktop launches resource hosts under its Seatbelt policy. The real
/// host must still bootstrap and lock its private profile.
#[tokio::test]
#[ignore = "requires CATE_TEST_BROWSER_HOST"]
async fn confined_resource_host_bootstraps_in_its_private_profile() {
    let run = TestRun::new().unwrap();
    let profile = run.root().join("profile");
    prepare_private_directory(&profile).unwrap();
    let executable = artifact("CATE_TEST_BROWSER_HOST");
    let mut host = BrowserHost::start(&executable, &profile).await.unwrap();
    assert_eq!(
        host.renderer_status().await.unwrap(),
        RendererStatus::Unavailable
    );
}
