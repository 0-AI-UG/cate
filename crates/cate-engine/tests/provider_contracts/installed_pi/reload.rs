use super::*;
use agent_rpc::{ConversationPoll, ConversationSnapshot, ConversationUpdate, PollConversation};
use rustix::{
    io::Errno,
    process::{Pid, test_kill_process},
};
use serde::Deserialize;

const AUDIT_EXTENSION: &str = r#"
import { appendFileSync } from "node:fs";
import { join } from "node:path";

export default function (pi) {
    pi.on("session_start", (event, ctx) => {
        appendFileSync(join(ctx.cwd, "pi-start-audit.jsonl"), JSON.stringify({
            reason: event.reason, pid: process.pid, session: ctx.sessionManager.getSessionId()
        }) + "\n");
    });
    pi.registerCommand("cate-reload", {
        handler: async (_args, ctx) => { await ctx.reload(); }
    });
}
"#;

#[derive(Deserialize)]
struct PiStart {
    reason: String,
    pid: i32,
    session: String,
}

async fn starts(workspace: &Path, count: usize) -> Vec<PiStart> {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(contents) = fs::read_to_string(workspace.join("pi-start-audit.jsonl"))
                && contents.lines().count() >= count
                && contents.ends_with('\n')
            {
                let starts: Vec<_> = contents
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                assert_eq!(starts.len(), count);
                return starts;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("pinned Pi did not report its native extension startup")
}

async fn snapshot(peer: &mut Peer, terminal: &TerminalResource) -> ConversationSnapshot {
    let update = peer
        .call::<PollConversation>(&ConversationPoll {
            terminal: terminal.clone(),
            after: None,
        })
        .await;
    let ConversationUpdate::Snapshot { snapshot, .. } = update else {
        panic!("expected full Pi conversation snapshot");
    };
    snapshot
}

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_reloads_its_extension_and_keeps_native_session_until_process_exit() {
    timeout(Duration::from_secs(50), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let extensions = workspace.join(".pi/extensions");
        fs::create_dir_all(&extensions).unwrap();
        fs::write(extensions.join("native-audit.ts"), AUDIT_EXTENSION).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let model = model::ModelFixture::bind().await;
        let provider = AgentProvider::Pi;
        let profile = prepare_profile(&root, &workspace, &config.runtime.socket(), &model).await;
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(provider, profile)])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let contracts: Vec<_> = contracts().into_iter().filter(|item| item.provider == provider).collect();
        create_panels(&mut peer, epoch.clone(), &contracts).await;
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
        let [owned] = catalog.sessions.as_slice() else {
            panic!("expected only the fixture Pi terminal");
        };
        let mut launch = launch(provider, owned.id.clone());
        launch.prompt = None;
        let terminal_rpc::LaunchOutcome::Started { terminal } =
            peer.call::<terminal_rpc::LaunchAgent>(&launch).await.outcome
        else {
            panic!("could not launch pinned Pi");
        };
        let target = TerminalResource { session: owned.id.clone(), terminal };
        let idle = agent_rpc::ActivityEntry { background: false,  context_pending: false, context_sent_at: None,
            session: target.session.clone(), terminal, provider, status: AgentStatus::Idle,
        };
        let running = agent_rpc::ActivityEntry { status: AgentStatus::Running, ..idle.clone() };
        activity(&mut peer, &idle).await;
        let audit = starts(&workspace, 1).await;
        assert_eq!(audit[0].reason, "startup");
        let pid = Pid::from_raw(audit[0].pid).unwrap();
        assert!(test_kill_process(pid).is_ok());
        assert_eq!(*trust.process_activity().borrow(), 1);
        let session = verify_model_turn(&mut peer, &epoch, &idle, &model, &model::FIRST).await;
        assert_eq!(session, audit[0].session);
        reject_unrelated_bridge(&root, &config.runtime.socket()).await;
        let before = snapshot(&mut peer, &target).await;
        let transcript = pi_transcript(&root.join("home/pi"), &session);

        terminal_input(&mut peer, epoch.clone(), terminal, 2, "/cate-reload").await;
        let audit = starts(&workspace, 2).await;
        assert_eq!(audit[1].reason, "reload");
        assert_eq!(audit[1].pid, pid.as_raw_pid());
        assert_eq!(audit[1].session, session);
        activity(&mut peer, &idle).await;
        let reloaded = snapshot(&mut peer, &target).await;
        assert_eq!(reloaded.generation, before.generation);
        assert!(reloaded.page == before.page, "extension reload changed the retained chat");
        assert_eq!(pi_transcript(&root.join("home/pi"), &session), transcript);
        model.expect_no_request().await;

        let after = &model::RESUMED;
        terminal_input(&mut peer, epoch.clone(), terminal, 3, after.prompt).await;
        let response = model.request(after).await;
        activity(&mut peer, &running).await;
        model::reply(response, after).await;
        activity(&mut peer, &idle).await;
        assert_eq!(verify_transcript(&mut peer, &idle, after).await, session);

        terminal_input(&mut peer, epoch, terminal, 4, "/quit").await;
        wait_for_exit(&mut peer, terminal).await;
        activity(&mut peer, &agent_rpc::ActivityEntry { status: AgentStatus::Exited, ..idle }).await;
        assert_eq!(test_kill_process(pid), Err(Errno::SRCH));
        assert_eq!(*trust.process_activity().borrow(), 0);
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
        let [exited] = catalog.sessions.as_slice() else {
            panic!("expected one resumable historical terminal after Pi exit");
        };
        assert_eq!(exited.id, target.session);
        assert_eq!(exited.state, terminal_rpc::SessionState::Exited);
        assert!(exited.can_resume_agent);
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        println!("pinned Pi reloaded in its verified process and session, retained the chat and resume stamp, authenticated the next turn, and retired live process presence on quit");
    }).await.expect("installed Pi reload and presence deadline");
}
