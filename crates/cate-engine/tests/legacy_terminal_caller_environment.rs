#![cfg(unix)]

use cate_engine::{EngineConfig, TerminalOptions, TerminalPalette, TrustedProcessSpec};
use cate_foundation::NativePtySize;
use cate_protocol::trust_rpc::TrustChange;
use cate_test_support::TestRun;
use std::{collections::BTreeMap, fs, path::Path, sync::Arc, time::Duration};

#[tokio::test]
#[ignore = "gap: raw-terminal-keeps-stale-caller-credentials"]
async fn raw_terminal_drops_saved_caller_credentials() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let settings =
        cate_engine::MachineSettings::open(endpoint.paths().directory(), endpoint.epoch().clone())
            .await
            .unwrap();
    let owner = endpoint.open_trust(settings.view()).await.unwrap();
    let trust = owner.handle();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();

    let child = trust
        .start_terminal(
            TrustedProcessSpec {
                program: "/bin/sh".into(),
                args: ["-c", r#"test -z "$CATE_TOKEN" && test -z "$CATE_SOCKET""#]
                    .into_iter()
                    .map(Into::into)
                    .collect(),
                environment: BTreeMap::from([
                    ("CATE_TOKEN".into(), "fixture-stale-token".into()),
                    ("CATE_SOCKET".into(), "/fixture/stale.sock".into()),
                ]),
            },
            NativePtySize {
                cols: 80,
                rows: 24,
                pixel_width: 0,
                pixel_height: 0,
            },
            TerminalOptions {
                history_lines: 0,
                palette: TerminalPalette {
                    ansi: [[10, 20, 30]; 16],
                    foreground: [40, 50, 60],
                    background: [1, 2, 3],
                    cursor: [70, 80, 90],
                },
            },
        )
        .await
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            trust.reap_processes().await.unwrap();
            if let Some(exit) = trust
                .cached_process_status(child.id())
                .unwrap()
                .unwrap()
                .exit
            {
                break exit;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("raw terminal did not exit");
    owner.shutdown().await.unwrap();
    assert!(status.success(), "raw terminal received stale credentials");
}
