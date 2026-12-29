use super::*;
use cate_model::AgentStep;

fn history(start: usize, end: usize) -> Vec<ConversationMessage> {
    (start..end)
        .map(|index| ConversationMessage {
            role: if index % 2 == 0 {
                rpc::ConversationRole::User
            } else {
                rpc::ConversationRole::Assistant
            },
            timestamp: Some(format!("2026-01-01T00:00:00.{index:03}Z")),
            ..message(&index.to_string())
        })
        .collect()
}

fn assert_history(snapshot: &MobileTerminalConversationSnapshot, start: usize, end: usize) {
    let messages = history(start, end);
    assert!(
        snapshot.messages.as_deref() == Some(messages.as_slice()),
        "expected roles, timestamps and chronological texts {start}..{end}, observed {:?}",
        texts(snapshot)
    );
}

fn append_rollover(conversation: &mut MobileTerminalConversation, next: usize, after: u64) {
    let limit = rpc::MAX_CONVERSATION_MESSAGES;
    publish_patch(
        conversation,
        after,
        rpc::ConversationDelta {
            ask: None,
            background: Default::default(),
            terminal: agent_target(),
            generation: 1,
            state: AgentStatus::Idle,
            activity: None,
            subagents: None,
            drop_front: 1,
            retain: (limit - 1) as u16,
            append: history(next, next + 1),
            older: Some(older_cursor(1, (next + 1 - limit) as u64)),
            steps: None,
        },
    );
}

#[test]
fn a_long_chat_rolls_the_latest_window_then_loads_each_older_page_once() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let loading = conversation.snapshot(view, None).unwrap();
    let limit = rpc::MAX_CONVERSATION_MESSAGES;
    let total = 5 * limit;
    publish_page(
        &mut conversation,
        1,
        conversation_page(
            1,
            history(total - limit, total),
            Some(older_cursor(1, (total - limit) as u64)),
        ),
    );
    let ready = conversation.snapshot(view, Some(loading.version)).unwrap();
    assert!(matches!(
        ready.state,
        MobileTerminalConversationState::Ready
    ));
    assert!(ready.can_load_older);
    assert_eq!(ready.older_message_count, 0);
    assert_history(&ready, total - limit, total);

    append_rollover(&mut conversation, total, 1);
    let mut snapshot = conversation.snapshot(view, Some(ready.version)).unwrap();
    let mut boundary = total + 1 - limit;
    assert_history(&snapshot, boundary, total + 1);
    while boundary > 0 {
        let earlier = boundary.saturating_sub(limit);
        assert!(snapshot.can_load_older);
        load_page(
            &mut conversation,
            view,
            snapshot.version,
            older_cursor(1, boundary as u64),
            conversation_page(
                1,
                history(earlier, boundary),
                (earlier > 0).then(|| older_cursor(1, earlier as u64)),
            ),
        );
        snapshot = conversation.snapshot(view, Some(snapshot.version)).unwrap();
        assert_history(&snapshot, earlier, total + 1);
        assert_eq!(
            snapshot.older_message_count as usize,
            total + 1 - limit - earlier
        );
        boundary = earlier;
    }
    assert!(!snapshot.can_load_older);
    assert!(!conversation.older(view, snapshot.version));
    let (id, request) = poll(&mut conversation);
    assert_eq!(request.after, Some(2));
    conversation.receive(Message::Response {
        id,
        reply: rpc::PollConversation::reply(&rpc::ConversationUpdate::Unchanged { revision: 2 })
            .unwrap(),
    });
    let unchanged = conversation.snapshot(view, Some(snapshot.version)).unwrap();
    assert_eq!(unchanged.version, snapshot.version);
    assert!(unchanged.messages.is_none());
    assert!(conversation.close(view));
    assert!(conversation.snapshot(view, None).is_none());
}

#[test]
fn clearing_the_same_conversation_discards_its_paginated_history() {
    let (mut conversation, view) = paginated_recent_conversation();
    let history = conversation.snapshot(view, None).unwrap();
    assert!(history.older_message_count > 0);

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
            retain: 0,
            append: Vec::new(),
            older: None,
            steps: None,
        },
    );
    let cleared = conversation.snapshot(view, Some(history.version)).unwrap();
    assert!(matches!(
        cleared.state,
        MobileTerminalConversationState::Ready
    ));
    assert_eq!(cleared.generation, history.generation);
    assert!(cleared.messages.as_ref().is_some_and(Vec::is_empty));
    assert_eq!(cleared.older_message_count, 0);
    assert!(!cleared.can_load_older);
    assert!(!cleared.can_interrupt);

    publish_patch(
        &mut conversation,
        3,
        rpc::ConversationDelta {
            ask: None,
            background: Default::default(),
            terminal: agent_target(),
            generation: 1,
            state: AgentStatus::Idle,
            activity: None,
            subagents: None,
            drop_front: 0,
            retain: 0,
            append: vec![message("First after clear")],
            older: None,
            steps: None,
        },
    );
    let resumed = conversation.snapshot(view, Some(cleared.version)).unwrap();
    assert_eq!(texts(&resumed), ["First after clear"]);
}

#[test]
fn switching_between_equally_long_conversations_reopens_the_latest_page() {
    let (mut conversation, view) = paginated_recent_conversation();
    let previous = conversation.snapshot(view, None).unwrap();
    let limit = rpc::MAX_CONVERSATION_MESSAGES;
    assert_eq!(texts(&previous).len(), 2 * limit);
    assert_eq!(previous.older_message_count, limit as u32);

    publish_page(
        &mut conversation,
        3,
        conversation_page(
            2,
            numbered_messages(limit, 2 * limit),
            Some(older_cursor(2, limit as u64)),
        ),
    );
    let switched = conversation.snapshot(view, Some(previous.version)).unwrap();
    assert_eq!(switched.generation, Some(2));
    assert_eq!(texts(&switched), texts(&previous)[limit..]);
    assert_eq!(switched.older_message_count, 0);
    assert!(switched.can_load_older);
    assert!(!conversation.older(view, previous.version));
}

#[test]
#[ignore = "gap: mobile-conversation-initial-window-exceeds-legacy-ten"]
fn delayed_history_after_an_empty_snapshot_exposes_only_the_latest_ten_messages() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    publish_page(&mut conversation, 1, conversation_page(1, Vec::new(), None));
    let empty = conversation.snapshot(view, None).unwrap();
    assert!(matches!(
        empty.state,
        MobileTerminalConversationState::Ready
    ));
    assert!(empty.messages.as_ref().is_some_and(Vec::is_empty));

    let recent_start = 50 - rpc::MAX_CONVERSATION_MESSAGES;
    publish_patch(
        &mut conversation,
        1,
        rpc::ConversationDelta {
            ask: None,
            background: Default::default(),
            terminal: agent_target(),
            generation: 1,
            state: AgentStatus::Idle,
            activity: None,
            subagents: None,
            drop_front: 0,
            retain: 0,
            append: history(recent_start, 50),
            older: Some(older_cursor(1, recent_start as u64)),
            steps: None,
        },
    );
    let loaded = conversation.snapshot(view, Some(empty.version)).unwrap();
    assert!(matches!(
        loaded.state,
        MobileTerminalConversationState::Ready
    ));
    assert!(loaded.can_load_older);
    assert_history(&loaded, 40, 50);
}

#[test]
#[ignore = "gap: mobile-conversation-growth-discards-restored-history"]
fn growing_chat_retains_paginated_history_after_another_live_append() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let limit = rpc::MAX_CONVERSATION_MESSAGES;
    publish_page(
        &mut conversation,
        1,
        conversation_page(1, history(0, limit - 1), None),
    );
    let short = conversation.snapshot(view, None).unwrap();
    assert_history(&short, 0, limit - 1);
    assert!(!short.can_load_older);

    publish_page(
        &mut conversation,
        2,
        conversation_page(1, history(2, limit + 2), Some(older_cursor(1, 2))),
    );
    let trimmed = conversation.snapshot(view, Some(short.version)).unwrap();
    assert_history(&trimmed, 2, limit + 2);
    assert!(trimmed.can_load_older);
    load_page(
        &mut conversation,
        view,
        trimmed.version,
        older_cursor(1, 2),
        conversation_page(1, history(0, 2), None),
    );
    let restored = conversation.snapshot(view, Some(trimmed.version)).unwrap();
    assert_history(&restored, 0, limit + 2);
    assert_eq!(restored.older_message_count, 2);
    assert!(!restored.can_load_older);

    append_rollover(&mut conversation, limit + 2, 2);
    let current = conversation.snapshot(view, Some(restored.version)).unwrap();
    let actual = texts(&current);
    let expected = (0..limit + 3)
        .map(|index| index.to_string())
        .collect::<Vec<_>>();
    assert_eq!(actual.last().copied(), expected.last().map(String::as_str));
    assert_eq!(
        actual, expected,
        "live append should preserve restored history without reopening pagination; older count={}, can load older={}",
        current.older_message_count, current.can_load_older
    );
    assert!(!current.can_load_older);
}

#[test]
#[ignore = "gap: mobile-conversation-omits-first-reply-tool-step"]
fn an_assistant_first_page_renders_its_tool_step_before_the_reply() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let limit = rpc::MAX_CONVERSATION_MESSAGES;
    let page = conversation_page(1, history(1, limit + 1), Some(older_cursor(1, 1)));
    let step = AgentStep {
        tool: "Bash".into(),
        subject: Some("npm test".into()),
        at: "2026-01-01T00:00:00.000500Z".into(),
        file: None,
        id: "call".into(),
        state: cate_model::AgentStepState::Done,
        background: false,
        description: None,
        detail: None,
        output: None,
        edits: Vec::new(),
        ended_at: None,
    };
    let (id, request) = poll(&mut conversation);
    assert_eq!(request.after, None);
    conversation.receive(Message::Response {
        id,
        reply: rpc::PollConversation::reply(&rpc::ConversationUpdate::Snapshot {
            revision: 1,
            snapshot: rpc::ConversationSnapshot {
                ask: None,
                background: Default::default(),
                terminal: page.terminal.clone(),
                provider: page.provider,
                state: page.state,
                activity: None,
                subagents: Vec::new(),
                generation: page.generation,
                provider_title: None,
                page: Some(page),
                steps: vec![step.clone()],
                steps_since: Some("2026-01-01T00:00:00.000Z".into()),
            },
        })
        .unwrap(),
    });
    let feed = conversation.connection.feed().unwrap();
    assert_eq!(feed.steps(), &[step]);
    let visible = conversation.snapshot(view, None).unwrap();
    assert!(matches!(
        visible.state,
        MobileTerminalConversationState::Ready
    ));
    assert!(visible.can_load_older);
    let rows = texts(&visible);
    let reply_index = rows.iter().position(|row| *row == "1").unwrap();
    assert!(
        rows[..reply_index]
            .iter()
            .any(|row| row.contains("Bash") && row.contains("npm test")),
        "expected the tool step before the first assistant reply, visible prefix: {:?}",
        &rows[..=reply_index]
    );
}
