use super::*;
use agent_rpc::{PromptAction, PromptChange, PromptQueue, PromptState};

async fn prompts(peer: &mut Peer, started: &agent_rpc::ActivityEntry) -> PromptQueue {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<agent_rpc::Prompts>(peer, &started.session).await {
                Reply::Ok(value) => return agent_rpc::Prompts::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                other => panic!("could not observe the live Pi queue: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Pi queue observation deadline")
}

pub(super) async fn verify_queued_turn(
    mut peer: Peer,
    config: &EngineConfig,
    started: &agent_rpc::ActivityEntry,
    model: &model::ModelFixture,
) -> (Peer, String) {
    terminal_input(
        &mut peer,
        started.session.epoch.clone(),
        started.terminal,
        1,
        model::FIRST.prompt,
    )
    .await;
    let first_request = model.request(&model::FIRST).await;
    let running = agent_rpc::ActivityEntry {
        background: false,
        status: AgentStatus::Running,
        ..started.clone()
    };
    activity(&mut peer, &running).await;
    // Keep Pi's first response pending while the follow-up is enqueued and
    // observed from a replacement control connection.
    let empty = prompts(&mut peer, started).await;
    assert!(empty.prompts.is_empty());
    let queued = peer
        .call::<agent_rpc::ChangePrompt>(&PromptChange {
            session: started.session.clone(),
            expected_revision: empty.revision,
            action: PromptAction::Enqueue {
                text: model::QUEUED.prompt.to_owned(),
                now: false,
            },
        })
        .await;
    let [head] = queued.prompts.as_slice() else {
        panic!("expected one queued Pi prompt");
    };
    assert_eq!(head.state, PromptState::Queued);
    assert_eq!(head.text, model::QUEUED.prompt);
    assert!(queued.revision > empty.revision);
    drop(peer);
    let mut peer = Peer::open(config).await;
    let observed = prompts(&mut peer, started).await;
    assert!(
        observed == queued,
        "reconnecting did not preserve the queued Pi prompt and its ID"
    );

    model::reply(first_request, &model::FIRST).await;
    let follow_up = model.request(&model::QUEUED).await;
    activity(&mut peer, &running).await;
    let consumed = prompts(&mut peer, started).await;
    assert!(
        consumed.prompts.is_empty(),
        "Pi turn start did not consume the queued prompt"
    );
    assert!(consumed.revision > queued.revision);
    model::reply(follow_up, &model::QUEUED).await;
    activity(&mut peer, started).await;
    let session = verify_transcript(&mut peer, started, &model::QUEUED).await;
    model.expect_no_request().await;
    println!(
        "pinned Pi retained the queued prompt across reconnect and consumed it once on authenticated turn start"
    );
    (peer, session)
}

/// Pi's own slash commands start no turn: one leaves the queue once it is
/// entered, and the prompt behind it follows.
pub(super) async fn verify_command_before_prompt(
    peer: &mut Peer,
    started: &agent_rpc::ActivityEntry,
    model: &model::ModelFixture,
) {
    let turn = &model::AFTER_COMMAND;
    let mut revision = {
        let empty = prompts(peer, started).await;
        assert!(empty.prompts.is_empty());
        empty.revision
    };
    // Both are queued before the command is typed out.
    for text in ["/hotkeys", turn.prompt] {
        let queued = peer
            .call::<agent_rpc::ChangePrompt>(&PromptChange {
                session: started.session.clone(),
                expected_revision: revision,
                action: PromptAction::Enqueue {
                    text: text.to_owned(),
                    now: false,
                },
            })
            .await;
        assert_eq!(queued.prompts.last().unwrap().text, text);
        revision = queued.revision;
    }
    let request = model.request(turn).await;
    let running = agent_rpc::ActivityEntry {
        background: false,
        status: AgentStatus::Running,
        ..started.clone()
    };
    activity(peer, &running).await;
    assert!(prompts(peer, started).await.prompts.is_empty());
    model::reply(request, turn).await;
    activity(peer, started).await;
    verify_transcript(peer, started, turn).await;
    model.expect_no_request().await;
    println!("a Pi slash command left the queue without a turn and its successor ran once");
}
