//! The workspace `defaultShellPath` setting picks the shell of each new
//! terminal launch on a real PTY, without restarting the runtime.

use super::{
    ScreenPeer, config, create_caller_panels, grant, ready, run, session_catalog, terminal_command,
    terminal_options,
};
use cate_engine::{ShellCandidate, ShellLaunchRequest, TerminalSessionError, TerminalShellProfile};
use cate_protocol::{
    Reply, file_rpc::FilePath, runtime_rpc, terminal_rpc as terminal, terminal_rpc::ShellRejection,
    terminal_rpc::ShellSource,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, future::pending, time::Duration};
use tokio::time::{sleep, timeout};

const CLIENT_KEY: u8 = 243;

async fn set_default_shell(peer: &mut ScreenPeer, path: &str) {
    let reply = peer
        .call::<runtime_rpc::SetWorkspaceSetting>(&runtime_rpc::WorkspaceSettingChange {
            key: "defaultShellPath".into(),
            value: json!(path),
        })
        .await;
    assert!(matches!(reply, Reply::Ok(_)), "defaultShellPath {path}");
}

#[cfg(target_os = "macos")]
#[test]
fn each_terminal_launch_reads_the_workspace_default_shell() {
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("shell-home");
        fs::create_dir(&home).unwrap();
        let runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::new(),
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let workspace = config.runtime.workspace();
        let sessions = runtime.terminal_sessions().unwrap();
        grant(&runtime.trust()).await;
        let serving = tokio::spawn(runtime.serve_with_idle(pending(), None));
        let mut peer = ScreenPeer::open(&config, Some(CLIENT_KEY), false).await;
        create_caller_panels(&mut peer, &epoch, &["zsh", "missing", "default"]).await;
        let catalog = session_catalog(&mut peer).await.sessions;
        assert_eq!(catalog.len(), 3);

        // zsh from the setting, then a missing path that falls back to the
        // runtime's shell, then the cleared setting.
        let cases = [
            ("/bin/zsh", "/bin/zsh", true, None),
            ("/nope/zsh", "/bin/sh", false, Some(ShellRejection::Missing)),
            ("", "/bin/sh", false, None),
        ];
        let mut sequence = 0;
        for ((setting, program, zsh, rejection), entry) in cases.into_iter().zip(catalog) {
            set_default_shell(&mut peer, setting).await;
            let request = ShellLaunchRequest {
                session: entry.id,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            };
            // Trust may still be resolving the login environment for new shells.
            let reply = timeout(Duration::from_secs(10), async {
                loop {
                    match sessions.launch_shell(request.clone()).await {
                        Err(TerminalSessionError::Busy) => sleep(Duration::from_millis(5)).await,
                        result => break result.unwrap(),
                    }
                }
            })
            .await
            .expect("workspace shell launch must leave Busy");
            assert_eq!(reply.resolution.program, FilePath::Utf8(program.into()));
            assert_eq!(reply.resolution.preferred_rejection, rejection);
            assert_eq!(reply.resolution.source, ShellSource::Preferred);
            let terminal::LaunchOutcome::Started { terminal } = reply.launch.outcome else {
                panic!("{setting:?} shell did not start");
            };
            let marker = workspace.join(format!("shell-{terminal}.json"));
            sequence += 1;
            let command = terminal::TerminalCommand {
                epoch: epoch.clone(),
                sequence,
                terminal,
                action: terminal::TerminalAction::Input {
                    bytes: format!(
                        "printf '{{\"shell\":\"%s\",\"zsh\":\"%s\"}}' \"$SHELL\" \"$ZSH_VERSION\" > {}\n",
                        marker.display()
                    )
                    .into_bytes(),
                },
            };
            assert!(matches!(
                terminal_command(&mut peer, &command).await,
                Reply::Ok(_)
            ));
            let observed = ready(&marker).await;
            assert_eq!(observed["shell"], json!(program), "{setting:?}");
            assert_eq!(
                observed["zsh"].as_str().is_some_and(|v| !v.is_empty()),
                zsh,
                "{setting:?} ran in zsh: {observed}"
            );
        }
        let stored: Value = serde_json::from_slice(
            &fs::read(config.runtime.directory().join("workspace-settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(stored["defaultShellPath"], json!(""));
        drop(peer);
        serving.abort();
    });
}
