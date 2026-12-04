use super::*;
use cate_client::{
    AgentNotificationActivity, NotificationEvent, NotificationGate, NotificationSettings,
};

#[tokio::test]
#[ignore = "gap: native-agent-permission-body-loses-hook-detail"]
async fn opencode_permission_notice_names_its_reported_command() {
    timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let executable = fixture.root().join("opencode");
        fs::write(&executable, r#"#!/bin/sh
set -eu
report() { CATE_HOOK_PROVIDER=opencode "$CATE_FIXTURE_CLI" agent-hook; }
report <<'JSON'
{"type":"session.created","sessionID":"ses_permission"}
JSON
report <<'JSON'
{"type":"session.status","sessionID":"ses_permission","status":{"type":"busy"}}
JSON
touch ready
for step in describe respond generic; do
  while [ ! -f "${step}.json" ]; do /bin/sleep 0.01; done
  report < "${step}.json"
  touch "${step}.ack"
done
while [ ! -f retire ]; do /bin/sleep 0.01; done
"#).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate { program: "/bin/sh".into(), args: vec![] }),
            fallbacks: vec![], home, terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        }).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(AgentProvider::OpenCode, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([("CATE_FIXTURE_CLI".into(), std::env::var("CATE_TEST_CLI").expect("pinned CLI fixture"))]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("opencode-permission-message").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let target = launch_agent(&mut peer, &panel_id, AgentProvider::OpenCode).await;
        wait_for_file(&workspace.join("ready")).await;
        let mut observer = AgentNotificationActivity::new(target.session.epoch.clone());
        let mut gate = NotificationGate::default();
        let settings = NotificationSettings::default();
        let sessions = peer.call::<terminal::Sessions>(&()).await;
        let running = peer.call::<agent::Activity>(&()).await;
        assert_eq!(running.entries[0].status, AgentStatus::Running);
        observer.observe(&running, &sessions, &mut gate, &(), Duration::ZERO);
        let command = "printf 'approved fixture'";
        let mut messages = Vec::new();
        for (index, (step, event, expected)) in [
            ("describe", json!({"type":"permission.asked","sessionID":"ses_permission","permission":"bash","metadata":{"command":command}}), AgentStatus::AwaitingApproval),
            ("respond", json!({"type":"permission.replied","sessionID":"ses_permission"}), AgentStatus::Running),
            ("generic", json!({"type":"permission.asked","sessionID":"ses_permission"}), AgentStatus::AwaitingApproval),
        ].into_iter().enumerate() {
            let pending = workspace.join("report.pending");
            fs::write(&pending, serde_json::to_vec(&event).unwrap()).unwrap();
            fs::rename(pending, workspace.join(format!("{step}.json"))).unwrap();
            wait_for_file(&workspace.join(format!("{step}.ack"))).await;
            let activity = peer.call::<agent::Activity>(&()).await;
            assert_eq!(activity.entries[0].status, expected);
            let now = Duration::from_secs(1 + 2 * index as u64);
            observer.observe(&activity, &sessions, &mut gate, &(), now);
            let due = gate.take_due(now + Duration::from_secs(1), settings, false);
            if expected == AgentStatus::AwaitingApproval {
                let [(_, NotificationEvent::AgentNeedsPermission { panel, title, body })] = due.as_slice() else { panic!("expected one real native OpenCode permission alert: {due:?}"); };
                assert_eq!(panel, &panel_id);
                assert_eq!(title, "OpenCode needs permission");
                messages.push(body.clone());
            } else {
                assert!(due.is_empty());
            }
        }
        fs::write(workspace.join("retire"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert_eq!(messages, [command, "Waiting for your approval."],
            "OpenCode permission notices lost the hook command and the generic fallback copy");
    }).await.expect("isolated OpenCode permission fixture did not finish");
}
