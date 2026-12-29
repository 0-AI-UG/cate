use super::*;
use cate_protocol::agent_rpc::{PromptState, QueuedPrompt};

fn prompt(id: u64, text: &str, state: PromptState, files: u8) -> QueuedPrompt {
    QueuedPrompt {
        id,
        text: text.into(),
        state,
        files,
        paths: Vec::new(),
        now: false,
    }
}

fn read_queue(
    conversation: &mut MobileTerminalConversation,
    after: Option<u64>,
    revision: u64,
    prompts: Vec<QueuedPrompt>,
) {
    let [Message::Request { id, method, params }] =
        <[Message; 1]>::try_from(conversation.prompt_requests()).unwrap()
    else {
        panic!("expected prompt queue read");
    };
    let terminal = agent_target();
    if let Some(after) = after {
        assert_eq!(method, rpc::POLL_TERMINAL_PROMPTS);
        let cursor = rpc::PollTerminalPrompts::decode_params(params).unwrap();
        assert_eq!(cursor.terminal, terminal);
        assert_eq!(cursor.revision, after);
    } else {
        assert_eq!(method, rpc::TERMINAL_PROMPTS);
        assert_eq!(
            rpc::TerminalPrompts::decode_params(params).unwrap(),
            terminal
        );
    }
    conversation.prompt_receive(
        Message::Response {
            id,
            reply: rpc::TerminalPrompts::reply(&rpc::TerminalPromptQueue {
                terminal,
                revision,
                prompts,
                text_files: true,
                attachment_checkout: None,
            })
            .unwrap(),
        },
        Instant::now(),
    );
}

#[test]
fn replacing_an_empty_conversation_retires_its_sending_prompt_and_queue_revision() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    publish_page(&mut conversation, 1, conversation_page(1, vec![], None));
    read_queue(
        &mut conversation,
        None,
        5,
        vec![prompt(1, "old pending prompt", PromptState::Sending, 0)],
    );
    let before = conversation.snapshot(view, None).unwrap();
    assert_eq!(before.generation, Some(1));
    assert!(texts(&before).is_empty());
    assert_eq!(conversation.prompt_snapshot(view).unwrap().prompts.len(), 1);

    publish_page(&mut conversation, 2, conversation_page(2, vec![], None));
    let after = conversation.snapshot(view, Some(before.version)).unwrap();
    let queue = conversation.prompt_snapshot(view).unwrap();
    assert_eq!(after.generation, Some(2));
    assert!(texts(&after).is_empty());
    assert!(!after.can_interrupt);
    assert_eq!(queue.generation, Some(2));
    assert_eq!(queue.queue_revision, None);
    assert!(queue.prompts.is_empty());
    assert!(queue.submission.is_none());
}

#[test]
fn a_delayed_reply_keeps_its_original_timestamp_in_the_mobile_conversation_snapshot() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let loading = conversation.snapshot(view, None).unwrap();
    assert!(matches!(
        loading.state,
        MobileTerminalConversationState::Loading
    ));
    publish_activity(
        &mut conversation,
        &agent_target(),
        1,
        1,
        AgentStatus::Exited,
    );
    let empty = conversation.snapshot(view, Some(loading.version)).unwrap();
    assert!(texts(&empty).is_empty());
    let old_messages = [
        ConversationMessage {
            role: rpc::ConversationRole::User,
            timestamp: Some("2026-01-01T00:00:01.000Z".into()),
            ..message("earlier prompt")
        },
        ConversationMessage {
            timestamp: Some("2026-01-01T00:00:02.000Z".into()),
            ..message("earlier reply")
        },
    ];

    publish_page(
        &mut conversation,
        2,
        conversation_page(1, old_messages.to_vec(), None),
    );
    let loaded = conversation.snapshot(view, Some(empty.version)).unwrap();
    assert!(matches!(
        loaded.state,
        MobileTerminalConversationState::Ready
    ));
    assert!(loaded.messages.as_deref() == Some(old_messages.as_slice()));
}

#[test]
fn failed_and_queued_prompts_stay_in_runtime_order_without_adding_chat_messages() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    publish_page(&mut conversation, 1, conversation_page(1, vec![], None));
    read_queue(
        &mut conversation,
        None,
        1,
        vec![prompt(1, "go", PromptState::Sending, 0)],
    );
    let next = [
        prompt(1, "go", PromptState::Failed, 0),
        prompt(2, "See the attached files.", PromptState::Queued, 1),
        prompt(3, "then", PromptState::Queued, 0),
    ];
    read_queue(&mut conversation, Some(1), 3, next.to_vec());

    let queue = conversation.prompt_snapshot(view).unwrap();
    assert_eq!(queue.queue_revision, Some(3));
    assert!(queue.prompts == next);
    let chat = conversation.snapshot(view, None).unwrap();
    assert!(texts(&chat).is_empty());
    assert!(!chat.can_interrupt);
}

#[test]
fn a_completed_clear_leaves_no_prompt_or_history_before_the_next_message() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let history = || {
        vec![
            ConversationMessage {
                role: rpc::ConversationRole::User,
                ..message("hi")
            },
            message("Hello."),
        ]
    };
    publish_page(&mut conversation, 1, conversation_page(1, history(), None));
    read_queue(
        &mut conversation,
        None,
        1,
        vec![prompt(1, "/clear", PromptState::Sending, 0)],
    );
    read_queue(&mut conversation, Some(1), 2, vec![]);
    let completed = conversation.snapshot(view, None).unwrap();
    assert_eq!(texts(&completed), ["hi", "Hello."]);
    assert!(!completed.can_interrupt);
    assert!(
        conversation
            .prompt_snapshot(view)
            .unwrap()
            .prompts
            .is_empty()
    );

    publish_page(&mut conversation, 2, conversation_page(1, vec![], None));
    let cleared = conversation
        .snapshot(view, Some(completed.version))
        .unwrap();
    assert!(texts(&cleared).is_empty());
    assert!(!cleared.can_interrupt);

    read_queue(
        &mut conversation,
        Some(2),
        3,
        vec![prompt(3, "/clear", PromptState::Sending, 0)],
    );
    read_queue(&mut conversation, Some(3), 4, vec![]);
    let still_empty = conversation.snapshot(view, None).unwrap();
    assert!(texts(&still_empty).is_empty());
    assert!(!still_empty.can_interrupt);
    assert!(
        conversation
            .prompt_snapshot(view)
            .unwrap()
            .prompts
            .is_empty()
    );
}

#[test]
fn mobile_conversation_keeps_legacy_arrival_timestamps_across_history_and_a_live_patch() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let unstamped = message("provider omitted a timestamp");
    publish_page(
        &mut conversation,
        1,
        conversation_page(1, vec![unstamped.clone()], None),
    );
    let initial = conversation.snapshot(view, None).unwrap();
    assert!(initial.messages.as_deref() == Some(std::slice::from_ref(&unstamped)));

    let historical = ConversationMessage {
        timestamp: Some("2026-11-02T11:59:00Z".into()),
        ..message("earlier reply from the provider")
    };
    publish_page(
        &mut conversation,
        2,
        conversation_page(1, vec![historical.clone(), unstamped.clone()], None),
    );
    let loaded = conversation.snapshot(view, Some(initial.version)).unwrap();
    assert!(loaded.messages.as_deref() == Some(&[historical.clone(), unstamped.clone()][..]));

    let appended = [
        ConversationMessage {
            timestamp: Some("2026-11-02T12:00:01.123Z".into()),
            ..message("new fractional timestamp")
        },
        message("later reply without a timestamp"),
        ConversationMessage {
            timestamp: Some("invalid".into()),
            ..message("unparseable provider timestamp")
        },
    ];
    let expected = [historical, unstamped]
        .into_iter()
        .chain(appended.clone())
        .collect::<Vec<_>>();
    publish_patch(
        &mut conversation,
        2,
        rpc::ConversationDelta {
            ask: None,
            background: Default::default(),
            terminal: agent_target(),
            generation: 1,
            state: AgentStatus::Idle,
            activity: None,
            subagents: None,
            drop_front: 0,
            retain: 2,
            append: appended.into(),
            older: None,
            steps: None,
        },
    );
    let live = conversation.snapshot(view, Some(loaded.version)).unwrap();
    assert_eq!(live.generation, loaded.generation);
    assert!(live.version > loaded.version);
    assert!(live.messages.as_deref() == Some(expected.as_slice()));
    assert_eq!(loaded.messages.unwrap().len(), 2);
}

#[test]
fn three_mobile_history_pages_preserve_the_same_anchor_message_and_each_page_seam() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let latest = numbered_messages(48, 64);
    publish_page(
        &mut conversation,
        1,
        conversation_page(1, latest.clone(), Some(older_cursor(1, 48))),
    );
    let mut snapshot = conversation.snapshot(view, None).unwrap();
    let anchor = latest[3].clone();
    let mut anchor_index = 3;

    for start in [32, 16, 0] {
        let end = start + 16;
        let older = numbered_messages(start, end);
        let before = snapshot.messages.as_ref().unwrap();
        assert!(before[anchor_index] == anchor);
        load_page(
            &mut conversation,
            view,
            snapshot.version,
            older_cursor(1, end as u64),
            conversation_page(
                1,
                older.clone(),
                (start > 0).then(|| older_cursor(1, start as u64)),
            ),
        );
        let updated = conversation.snapshot(view, Some(snapshot.version)).unwrap();
        let all = updated.messages.as_ref().unwrap();
        anchor_index += older.len();
        assert!(all[anchor_index] == anchor);
        assert!(all[..16] == older);
        assert!(all[16..] == before[..]);
        assert_eq!(
            (all[15].text.as_str(), all[16].text.as_str()),
            ((end - 1).to_string().as_str(), end.to_string().as_str())
        );
        assert!(updated.version > snapshot.version);
        snapshot = updated;
    }

    assert_eq!(snapshot.older_message_count, 48);
    assert!(!snapshot.can_load_older);
    assert!(snapshot.messages.unwrap() == numbered_messages(0, 64));
}

#[test]
fn a_runtime_prompt_moves_from_the_mobile_queue_into_the_correct_conversation_delta() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let initial = [
        ConversationMessage {
            role: rpc::ConversationRole::User,
            ..message("say hi")
        },
        message("Hi."),
    ];
    publish_page(
        &mut conversation,
        1,
        conversation_page(1, initial.to_vec(), None),
    );
    let queued = [
        prompt(1, "go", PromptState::Sending, 0),
        prompt(2, "later", PromptState::Queued, 1),
    ];
    read_queue(&mut conversation, None, 2, queued.to_vec());
    let before = conversation.snapshot(view, None).unwrap();
    assert_eq!(texts(&before), ["say hi", "Hi."]);
    assert!(conversation.prompt_snapshot(view).unwrap().prompts == queued);

    let accepted = ConversationMessage {
        role: rpc::ConversationRole::User,
        ..message("go")
    };
    publish_patch(
        &mut conversation,
        1,
        rpc::ConversationDelta {
            ask: None,
            background: Default::default(),
            terminal: agent_target(),
            generation: 1,
            state: AgentStatus::Running,
            activity: None,
            subagents: None,
            drop_front: 0,
            retain: 2,
            append: vec![accepted.clone()],
            older: None,
            steps: None,
        },
    );
    read_queue(&mut conversation, Some(2), 3, vec![queued[1].clone()]);
    let after = conversation.snapshot(view, Some(before.version)).unwrap();
    assert_eq!(after.generation, before.generation);
    assert!(after.can_interrupt);
    assert!(
        after.messages.as_deref() == Some(&[initial[0].clone(), initial[1].clone(), accepted][..])
    );
    let queue = conversation.prompt_snapshot(view).unwrap();
    assert_eq!(queue.queue_revision, Some(3));
    assert!(queue.prompts == [queued[1].clone()]);
    assert!(conversation.close(view));
    assert!(conversation.snapshot(view, None).is_none());
    assert!(conversation.prompt_snapshot(view).is_none());
}

#[path = "phase2_mobile_chat_timeline_residual.rs"]
mod phase2_mobile_chat_timeline_residual;
