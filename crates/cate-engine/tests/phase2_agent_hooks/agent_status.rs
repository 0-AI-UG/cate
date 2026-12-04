use super::*;
use cate_client::{
    AgentNotificationActivity, NotificationEvent, NotificationGate, NotificationSettings,
};
use cate_model::AgentStatus;
use serde_json::{Value, json};

const SESSION: &str = "11111111-2222-4333-8444-555555555555";
const NEW_SESSION: &str = "11111111-2222-4333-8444-999999999999";
const PERMISSION_MESSAGE: &str = "Claude needs your permission";

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude status PTY"]
async fn claude_status_child() {
    timeout(Duration::from_secs(30), async {
        let (read, write) = hook_peer().await;
        let mut peer = ActivityPeer {
            read,
            write,
            next_request: 1,
        };
        for id in 1.. {
            let path = format!("status-hook-{id}.json");
            while !Path::new(&path).is_file() {
                if Path::new("retire-claude-status").is_file() {
                    return;
                }
                sleep(Duration::from_millis(10)).await;
            }
            let payload: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            peer.request::<api::ReportAgentHook>(&api::AgentHookReport {
                payload: payload.as_object().unwrap().clone(),
            })
            .await;
            fs::write(format!("status-hook-{id}.received"), b"").unwrap();
        }
    })
    .await
    .expect("isolated Claude status fixture did not finish");
}

struct Watcher {
    peer: ActivityPeer,
    activity: AgentNotificationActivity,
    gate: NotificationGate<()>,
    next_hook: u64,
    now: Duration,
}

impl Watcher {
    async fn hook(&mut self, workspace: &Path, event: &str, session: &str, turn: Option<&str>) {
        let id = self.next_hook;
        self.next_hook += 1;
        let payload = json!({
            "hook_event_name": event,
            "session_id": session,
            "turn_id": turn,
            "cwd": workspace,
            "notification_type": "permission_prompt",
            "message": PERMISSION_MESSAGE,
            "reason": (event == "SessionEnd").then_some("clear"),
        });
        let pending = workspace.join("status-hook.pending");
        fs::write(&pending, serde_json::to_vec(&payload).unwrap()).unwrap();
        fs::rename(pending, workspace.join(format!("status-hook-{id}.json"))).unwrap();
        timeout(
            Duration::from_secs(5),
            wait_for_file(&workspace.join(format!("status-hook-{id}.received"))),
        )
        .await
        .unwrap_or_else(|_| {
            panic!("the real Claude PTY did not acknowledge {event} {session} {turn:?}")
        });
    }

    async fn check(
        &mut self,
        target: &api::TerminalResource,
        status: AgentStatus,
    ) -> Vec<NotificationEvent> {
        let snapshot = self.peer.request::<agent::Activity>(&()).await;
        let entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.session == target.session && entry.terminal == target.terminal)
            .unwrap();
        assert_eq!(entry.provider, AgentProvider::ClaudeCode);
        assert_eq!(entry.status, status);
        let sessions = self.peer.request::<terminal::Sessions>(&()).await;
        self.activity
            .observe(&snapshot, &sessions, &mut self.gate, &(), self.now);
        self.now += Duration::from_secs(1);
        self.gate
            .take_due(self.now, NotificationSettings::default(), false)
            .into_iter()
            .map(|(_, event)| event)
            .collect()
    }
}

#[tokio::test]
async fn native_claude_status_and_notification_edges_follow_authenticated_hooks() {
    check_status_notifications(StatusCase::Lifecycle).await;
}

#[tokio::test]
#[ignore = "gap: native-agent-permission-body-loses-hook-detail"]
async fn native_claude_permission_notice_preserves_the_hook_message() {
    check_status_notifications(StatusCase::PermissionBody).await;
}

#[tokio::test]
#[ignore = "gap: native-denied-permission-emits-second-notification"]
async fn native_claude_turn_end_after_a_denied_permission_stays_silent() {
    check_status_notifications(StatusCase::DeniedStop).await;
}

#[tokio::test]
#[ignore = "gap: legacy-agent-session-end-prompt-fence"]
async fn native_claude_session_end_is_silent_and_still_admits_a_prompt() {
    check_status_notifications(StatusCase::SessionEnd).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusCase {
    Lifecycle,
    PermissionBody,
    DeniedStop,
    SessionEnd,
}

async fn check_status_notifications(case: StatusCase) {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let executable = fixture.root().join("claude");
        script(&executable, r#"exec "$CATE_AGENT_FIXTURE" --ignored --exact agent_status::claude_status_child --nocapture"#);
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(AgentProvider::ClaudeCode, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into())]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("claude-status").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let unopened = call::<agent::Activity>(&mut read, &mut write, 1, &()).await;
        assert!(unopened.entries.is_empty() && unopened.turn_completions.is_empty());
        let target = launch_terminal(&mut read, &mut write, 2, &panel_id, AgentProvider::ClaudeCode).await;
        let mut watch = Watcher {
            peer: ActivityPeer { read, write, next_request: 4 },
            activity: AgentNotificationActivity::new(target.session.epoch.clone()),
            gate: NotificationGate::default(),
            next_hook: 1,
            now: Duration::ZERO,
        };
        use AgentStatus::{AwaitingApproval, Exited, Idle, Running, Unknown};
        assert!(watch.check(&target, Unknown).await.is_empty());
        if case == StatusCase::Lifecycle {
            sleep(Duration::from_millis(1100)).await;
            assert!(watch.check(&target, Unknown).await.is_empty());
            let silent = watch.peer.request::<agent::Activity>(&()).await;
            assert!(silent.turn_completions.is_empty());
        }
        watch.hook(&workspace, "SessionStart", SESSION, None).await;
        assert!(watch.check(&target, Idle).await.is_empty());
        sleep(Duration::from_millis(1100)).await;
        assert!(watch.check(&target, Idle).await.is_empty());

        watch.hook(&workspace, "UserPromptSubmit", SESSION, Some("first")).await;
        assert!(watch.check(&target, Running).await.is_empty());
        watch.hook(&workspace, "Stop", SESSION, Some("first")).await;
        assert_eq!(watch.check(&target, Idle).await, [NotificationEvent::AgentNeedsInput {
            panel: panel_id.clone(), title: "Claude Code needs input".into(),
            body: "Claude Code is waiting for your response.".into(),
        }]);
        watch.hook(&workspace, "UserPromptSubmit", SESSION, Some("second")).await;
        assert!(watch.check(&target, Running).await.is_empty());
        watch.hook(&workspace, "PermissionRequest", SESSION, Some("second")).await;
        assert!(watch.check(&target, Running).await.is_empty());
        watch.hook(&workspace, "Notification", SESSION, Some("second")).await;
        let permission = watch.check(&target, AwaitingApproval).await;
        let [NotificationEvent::AgentNeedsPermission { panel, title, body }] = permission.as_slice() else {
            panic!("one attention alert was expected for Claude’s request: {permission:?}");
        };
        assert_eq!(panel, &panel_id);
        assert_eq!(title, "Claude Code needs permission");
        let body = body.clone();

        watch.hook(&workspace, "Notification", SESSION, Some("second")).await;
        assert!(watch.check(&target, AwaitingApproval).await.is_empty());
        sleep(Duration::from_millis(1100)).await;
        assert!(watch.check(&target, AwaitingApproval).await.is_empty());
        watch.hook(&workspace, "PreToolUse", SESSION, Some("second")).await;
        assert!(watch.check(&target, Running).await.is_empty());
        watch.hook(&workspace, "Notification", SESSION, Some("second")).await;
        assert_eq!(watch.check(&target, AwaitingApproval).await, permission);
        let notice_after_denial = if case == StatusCase::DeniedStop {
            watch.hook(&workspace, "Stop", SESSION, Some("second")).await;
            watch.check(&target, Idle).await
        } else {
            watch.hook(&workspace, "PreToolUse", SESSION, Some("second")).await;
            assert!(watch.check(&target, Running).await.is_empty());
            Vec::new()
        };
        watch.hook(&workspace, "SessionStart", NEW_SESSION, None).await;
        assert!(watch.check(&target, Idle).await.is_empty());
        watch.hook(&workspace, "UserPromptSubmit", NEW_SESSION, Some("third")).await;
        assert!(watch.check(&target, Running).await.is_empty());
        let prompt_after_session_end = if case == StatusCase::SessionEnd {
            watch.hook(&workspace, "SessionEnd", NEW_SESSION, None).await;
            assert!(watch.check(&target, Idle).await.is_empty());
            let queue = watch.peer.request::<agent::TerminalPrompts>(&target).await;
            watch.peer.request::<agent::ChangeTerminalPrompt>(&agent::TerminalPromptChange {
                terminal: target.clone(),
                expected_revision: queue.revision,
                action: agent::PromptAction::Enqueue { text: "after the old session".into() },
            }).await;
            sleep(Duration::from_secs(2)).await;
            watch.peer.request::<agent::TerminalPrompts>(&target).await.prompts.first().map(|item| item.state)
        } else {
            None
        };

        fs::write(workspace.join("retire-claude-status"), b"").unwrap();
        let mut snapshot = watch.peer.request::<agent::Activity>(&()).await;
        while snapshot.entries.iter().any(|entry| entry.status != Exited) {
            snapshot = watch.peer.request::<agent::PollActivity>(&snapshot.cursor).await;
        }
        assert!(watch.check(&target, Exited).await.is_empty());
        drop(watch);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        match case {
            StatusCase::PermissionBody => assert_eq!(body, PERMISSION_MESSAGE,
                "the attention notification lost the Claude hook’s message"),
            StatusCase::DeniedStop => assert!(notice_after_denial.is_empty(),
                "ending the denied turn displayed a second alert: {notice_after_denial:?}"),
            StatusCase::SessionEnd => assert!(matches!(prompt_after_session_end,
                Some(agent::PromptState::Sending | agent::PromptState::AwaitingConsumption)),
                "SessionEnd left the Idle agent unable to accept a prompt: {prompt_after_session_end:?}"),
            StatusCase::Lifecycle => {}
        }
    }).await.expect("scoped Claude status and notification probe did not finish");
}
