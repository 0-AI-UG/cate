use super::*;
use agent_rpc::{ConversationPoll, ConversationUpdate, PollConversation};

pub(super) async fn verify_conversation_reset(
    peer: &mut Peer,
    config: &EngineConfig,
    pi: &Path,
    started: &agent_rpc::ActivityEntry,
    model: &model::ModelFixture,
    previous_session: &str,
) {
    let mut observer = Peer::open(config).await;
    let mut poll = ConversationPoll {
        terminal: TerminalResource {
            session: started.session.clone(),
            terminal: started.terminal,
        },
        after: None,
    };
    let ConversationUpdate::Snapshot { revision, snapshot } =
        observer.call::<PollConversation>(&poll).await
    else {
        panic!("expected the existing Pi conversation snapshot");
    };
    let previous_generation = snapshot.generation;
    let old = snapshot.page.expect("expected Pi's retained messages");
    assert_eq!(old.provider_session, previous_session);
    assert!(!old.messages.is_empty());
    assert!(snapshot.provider_title.is_none());
    poll.after = Some(revision);

    const NATIVE_TITLE: &str = "Cate Pi title café λ";
    terminal_input(
        peer,
        started.session.epoch.clone(),
        started.terminal,
        3,
        &format!("/name {NATIVE_TITLE}"),
    )
    .await;
    timeout(Duration::from_secs(8), async {
        loop {
            match observer.call::<PollConversation>(&poll).await {
                ConversationUpdate::Snapshot { revision, snapshot } => {
                    poll.after = Some(revision);
                    assert_eq!(snapshot.generation, previous_generation);
                    assert!(snapshot.page.as_ref() == Some(&old));
                    if snapshot.provider_title.as_deref() == Some(NATIVE_TITLE) {
                        break;
                    }
                }
                ConversationUpdate::Patch { .. } => {
                    panic!("Pi's title command changed the retained message page");
                }
                ConversationUpdate::Unchanged { .. } => {}
            }
        }
    })
    .await
    .expect("the installed Pi /name command did not publish its native title");
    let transcript = fs::read_to_string(pi_transcript(pi, previous_session)).unwrap();
    assert!(transcript.split_terminator('\n').rev().any(|line| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|record| record["type"] == "session_info" && record["name"] == NATIVE_TITLE)
    }));
    model.expect_no_request().await;
    terminal_input(
        peer,
        started.session.epoch.clone(),
        started.terminal,
        4,
        "/new",
    )
    .await;
    let cleared = timeout(Duration::from_secs(8), async {
        loop {
            match observer.call::<PollConversation>(&poll).await {
                ConversationUpdate::Snapshot { revision, snapshot } => {
                    poll.after = Some(revision);
                    if snapshot.generation > previous_generation
                        && snapshot.state == AgentStatus::Idle
                    {
                        return snapshot;
                    }
                }
                ConversationUpdate::Patch { revision, .. } => poll.after = Some(revision),
                ConversationUpdate::Unchanged { .. } => {}
            }
        }
    })
    .await
    .expect("Pi did not publish its fresh conversation after /new");
    assert_eq!(cleared.terminal, poll.terminal);
    assert!(cleared.provider_title.is_none());
    assert!(cleared.page.as_ref().is_none_or(|page| {
        page.provider_session != previous_session
            && page.messages.is_empty()
            && page.older.is_none()
    }));
    model.expect_no_request().await;

    let turn = &model::AFTER_RESET;
    terminal_input(
        peer,
        started.session.epoch.clone(),
        started.terminal,
        5,
        turn.prompt,
    )
    .await;
    let request = model.request(turn).await;
    activity(
        peer,
        &agent_rpc::ActivityEntry {
            background: false,
            status: AgentStatus::Running,
            ..started.clone()
        },
    )
    .await;
    model::reply(request, turn).await;
    activity(peer, started).await;
    let current_session = verify_transcript(peer, started, turn).await;
    assert_ne!(current_session, previous_session);
    if let Some(page) = cleared.page {
        assert_eq!(current_session, page.provider_session);
    }
    println!(
        "pinned Pi /name published its exact native title without changing the page, and /new retired that title and conversation on its existing owned PTY"
    );
}
