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

pub(super) async fn verify_failed_head_withdrawal(
    peer: &mut Peer,
    config: &EngineConfig,
    started: &agent_rpc::ActivityEntry,
    model: &model::ModelFixture,
) {
    let empty = prompts(peer, started).await;
    assert!(empty.prompts.is_empty());
    // Pi handles /hotkeys in its editor without starting an agent turn.
    let queued = peer
        .call::<agent_rpc::ChangePrompt>(&PromptChange {
            session: started.session.clone(),
            expected_revision: empty.revision,
            action: PromptAction::Enqueue {
                text: "/hotkeys".to_owned(),
            },
        })
        .await;
    let failed_id = queued.prompts[0].id;
    let submitted = wait_for_head(peer, started, PromptState::AwaitingConsumption, 5).await;
    assert_eq!(submitted.prompts[0].id, failed_id);
    let queued = peer
        .call::<agent_rpc::ChangePrompt>(&PromptChange {
            session: started.session.clone(),
            expected_revision: submitted.revision,
            action: PromptAction::Enqueue {
                text: model::AFTER_WITHDRAWAL.prompt.to_owned(),
            },
        })
        .await;
    let [head, tail] = queued.prompts.as_slice() else {
        panic!("expected the submitted Pi command and its queued successor");
    };
    assert_eq!(head.state, PromptState::AwaitingConsumption);
    assert_eq!(tail.state, PromptState::Queued);

    // Wait for the production consumption deadline, with both prompts intact.
    let failed = wait_for_head(peer, started, PromptState::Failed, 20).await;
    let [head, retained] = failed.prompts.as_slice() else {
        panic!("expected the failed Pi command and its blocked successor");
    };
    assert_eq!(head.id, failed_id);
    assert!(retained == tail);
    assert!(failed.revision > queued.revision);
    model.expect_no_request().await;
    activity(peer, started).await;

    let mut manual = Peer::open(config).await;
    let turn = &model::MANUAL_WHILE_FAILED;
    terminal_input(
        &mut manual,
        started.session.epoch.clone(),
        started.terminal,
        1,
        turn.prompt,
    )
    .await;
    let request = model.request(turn).await;
    let running = agent_rpc::ActivityEntry {
        status: AgentStatus::Running,
        ..started.clone()
    };
    activity(peer, &running).await;
    assert!(
        prompts(peer, started).await == failed,
        "the manual Pi turn consumed a different failed queue head"
    );
    model::reply(request, turn).await;
    activity(peer, started).await;
    verify_transcript(peer, started, turn).await;
    model.expect_no_request().await;
    assert!(prompts(peer, started).await == failed);
    drop(manual);

    let withdrawn = peer
        .call::<agent_rpc::ChangePrompt>(&PromptChange {
            session: started.session.clone(),
            expected_revision: failed.revision,
            action: PromptAction::Withdraw { id: failed_id },
        })
        .await;
    assert!(withdrawn.prompts.as_slice() == std::slice::from_ref(tail));

    let turn = &model::AFTER_WITHDRAWAL;
    let request = model.request(turn).await;
    activity(peer, &running).await;
    let consumed = prompts(peer, started).await;
    assert!(consumed.prompts.is_empty());
    assert!(matches!(
        reply::<agent_rpc::ChangePrompt>(
            peer,
            &PromptChange {
                session: started.session.clone(),
                expected_revision: consumed.revision,
                action: PromptAction::Withdraw { id: failed_id },
            },
        )
        .await,
        Reply::Error(error) if error.code == RpcErrorCode::Gone
    ));
    model::reply(request, turn).await;
    activity(peer, started).await;
    verify_transcript(peer, started, turn).await;
    model.expect_no_request().await;
    println!("withdrawing a failed Pi prompt unblocked the queued successor on the same owned PTY");
}

async fn wait_for_head(
    peer: &mut Peer,
    started: &agent_rpc::ActivityEntry,
    state: PromptState,
    seconds: u64,
) -> PromptQueue {
    timeout(Duration::from_secs(seconds), async {
        loop {
            let observed = prompts(peer, started).await;
            if observed
                .prompts
                .first()
                .is_some_and(|head| head.state == state)
            {
                return observed;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Pi prompt did not reach {state:?}"))
}
