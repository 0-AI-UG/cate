use super::*;
use cate_model::AgentStep;

fn at(second: u8) -> String {
    format!("2026-01-01T00:{:02}:{:02}.000Z", second / 60, second % 60)
}

fn user(text: &str, second: u8) -> ConversationMessage {
    ConversationMessage {
        role: rpc::ConversationRole::User,
        timestamp: Some(at(second)),
        ..message(text)
    }
}

fn reply(text: &str, second: u8) -> ConversationMessage {
    ConversationMessage {
        timestamp: Some(at(second)),
        ..message(text)
    }
}

fn step(tool: &str, second: u8) -> AgentStep {
    AgentStep {
        tool: tool.into(),
        subject: None,
        at: at(second),
        file: None,
        id: "call".into(),
        state: cate_model::AgentStepState::Done,
        background: false,
        description: None,
        detail: None,
        output: None,
        edits: Vec::new(),
        ended_at: None,
    }
}

fn snapshot(
    conversation: &mut MobileTerminalConversation,
    revision: u64,
    state: AgentStatus,
    messages: Vec<ConversationMessage>,
    steps: Vec<AgentStep>,
    steps_since: u8,
) {
    let (id, request) = poll(conversation);
    assert_eq!(request.after, revision.checked_sub(1).filter(|n| *n > 0));
    let mut page = conversation_page(1, messages, None);
    page.state = state;
    conversation.receive(Message::Response {
        id,
        reply: rpc::PollConversation::reply(&rpc::ConversationUpdate::Snapshot {
            revision,
            snapshot: rpc::ConversationSnapshot {
                ask: None,
                background: Default::default(),
                terminal: page.terminal.clone(),
                provider: page.provider,
                generation: page.generation,
                state,
                activity: None,
                subagents: Vec::new(),
                provider_title: None,
                page: Some(page),
                steps,
                steps_since: Some(at(steps_since)),
            },
        })
        .unwrap(),
    });
}

fn transcript(
    conversation: &MobileTerminalConversation,
    view: u64,
) -> MobileTerminalConversationSnapshot {
    conversation.snapshot(view, None).unwrap()
}

#[test]
#[ignore = "gap: mobile-conversation-first-prompt-has-no-provisional-row"]
fn an_unread_conversation_can_hold_the_first_prompt_until_it_is_canonical() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let loading = transcript(&conversation, view);
    assert!(matches!(
        loading.state,
        MobileTerminalConversationState::Loading
    ));
    assert!(!loading.can_interrupt);
    assert!(texts(&loading).is_empty());
    let loading_queue = conversation.prompt_snapshot(view).unwrap();
    assert!(loading_queue.prompts.is_empty());

    snapshot(
        &mut conversation,
        1,
        AgentStatus::Running,
        vec![],
        vec![],
        0,
    );
    read_queue(
        &mut conversation,
        None,
        1,
        vec![prompt(1, "go", PromptState::Sending, 0)],
    );
    let before_transcript = transcript(&conversation, view);
    assert!(matches!(
        before_transcript.state,
        MobileTerminalConversationState::Ready
    ));
    assert!(before_transcript.can_interrupt);
    let queue = conversation.prompt_snapshot(view).unwrap();
    assert_eq!(queue.prompts.len(), 1);
    assert_eq!(queue.prompts[0].text, "go");
    snapshot(
        &mut conversation,
        2,
        AgentStatus::Running,
        vec![user("[Image #1] go", 1)],
        vec![],
        0,
    );
    read_queue(&mut conversation, Some(1), 2, vec![]);
    assert_eq!(texts(&transcript(&conversation, view)), ["[Image #1] go"]);
    assert_eq!(
        texts(&before_transcript),
        ["go"],
        "the new agent's sending prompt should appear before its transcript catches up"
    );
}

#[test]
#[ignore = "gap: mobile-conversation-sending-prompt-has-no-continuous-row"]
fn a_sending_prompt_remains_one_timeline_row_until_the_reply_closes_the_turn() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let history = [user("hi", 1), reply("Hello.", 2)];
    snapshot(
        &mut conversation,
        1,
        AgentStatus::Idle,
        history.to_vec(),
        vec![],
        0,
    );
    read_queue(
        &mut conversation,
        None,
        1,
        vec![prompt(1, "fix it", PromptState::Sending, 0)],
    );
    let sending = transcript(&conversation, view);
    assert_eq!(conversation.prompt_snapshot(view).unwrap().prompts[0].id, 1);

    snapshot(
        &mut conversation,
        2,
        AgentStatus::Running,
        history.to_vec(),
        vec![],
        0,
    );
    read_queue(&mut conversation, Some(1), 2, vec![]);
    let taken = transcript(&conversation, view);
    assert!(taken.can_interrupt);
    assert!(
        conversation
            .prompt_snapshot(view)
            .unwrap()
            .prompts
            .is_empty()
    );
    let mut updated = history.to_vec();
    updated.push(user("[Image #1] fix it", 3));
    snapshot(
        &mut conversation,
        3,
        AgentStatus::Running,
        updated,
        vec![],
        0,
    );
    let recorded = transcript(&conversation, view);
    assert!(recorded.can_interrupt);
    assert_eq!(texts(&recorded), ["hi", "Hello.", "[Image #1] fix it"]);
    let mut finished = history.to_vec();
    finished.extend([user("fix it", 3), reply("Fixed.", 9)]);
    snapshot(&mut conversation, 4, AgentStatus::Idle, finished, vec![], 0);
    let done = transcript(&conversation, view);
    assert!(!done.can_interrupt);
    assert_eq!(texts(&done), ["hi", "Hello.", "fix it", "Fixed."]);

    assert_eq!(
        [texts(&sending), texts(&taken)],
        [["hi", "Hello.", "fix it"], ["hi", "Hello.", "fix it"]],
        "the sending prompt should keep its transcript position when the runtime takes it"
    );
}

#[test]
#[ignore = "gap: mobile-conversation-drops-taken-prompt-before-transcript"]
fn a_taken_prompt_remains_visible_across_three_idle_updates_until_it_is_recorded() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    snapshot(&mut conversation, 1, AgentStatus::Idle, vec![], vec![], 0);
    read_queue(
        &mut conversation,
        None,
        1,
        vec![prompt(1, "go", PromptState::Sending, 0)],
    );
    assert_eq!(conversation.prompt_snapshot(view).unwrap().prompts[0].id, 1);
    read_queue(&mut conversation, Some(1), 2, vec![]);
    assert!(
        conversation
            .prompt_snapshot(view)
            .unwrap()
            .prompts
            .is_empty()
    );
    let idle = [2, 3, 4].map(|revision| {
        snapshot(
            &mut conversation,
            revision,
            AgentStatus::Idle,
            vec![],
            vec![],
            0,
        );
        transcript(&conversation, view)
    });
    snapshot(
        &mut conversation,
        5,
        AgentStatus::Idle,
        vec![user("go", 1)],
        vec![],
        0,
    );
    assert_eq!(texts(&transcript(&conversation, view)), ["go"]);
    assert_eq!(
        idle.each_ref().map(texts),
        [["go"], ["go"], ["go"]],
        "a taken prompt remains visible across repeated idle snapshots until it appears in the transcript"
    );
}

#[test]
#[ignore = "gap: mobile-conversation-does-not-present-running-turn-step"]
fn the_running_turn_shows_its_latest_step_until_a_reply_follows_it() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let steps = [step("Read", 2), step("Bash", 3)];
    snapshot(
        &mut conversation,
        1,
        AgentStatus::Running,
        vec![user("go", 1)],
        steps.to_vec(),
        0,
    );
    assert_eq!(
        conversation.connection.feed().unwrap().steps(),
        steps.as_slice()
    );
    let running = transcript(&conversation, view);
    assert!(running.can_interrupt);
    snapshot(
        &mut conversation,
        2,
        AgentStatus::Running,
        vec![user("go", 1), reply("Done?", 4)],
        steps.to_vec(),
        0,
    );
    let with_reply = transcript(&conversation, view);
    assert!(with_reply.can_interrupt);
    assert_eq!(
        conversation.connection.feed().unwrap().steps(),
        steps.as_slice()
    );
    let rows = texts(&running);
    assert_eq!(rows.first(), Some(&"go"));
    assert!(
        rows.last().is_some_and(|row| row.contains("Bash")),
        "the latest Bash step should be visible after the prompt before a reply arrives: {rows:?}"
    );
    assert_eq!(texts(&with_reply).last(), Some(&"Done?"));
}

#[test]
#[ignore = "gap: mobile-conversation-omits-step-order-across-late-reply"]
fn a_late_reply_leaves_previous_steps_in_place_and_appends_new_steps_after_it() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    let mut steps = vec![step("Read", 2), step("Bash", 4)];
    snapshot(
        &mut conversation,
        1,
        AgentStatus::Running,
        vec![user("go", 1)],
        steps.clone(),
        0,
    );
    let earlier = transcript(&conversation, view);
    steps.push(step("Edit", 5));
    let input = [user("go", 1), reply("Looking.", 3)];
    snapshot(
        &mut conversation,
        2,
        AgentStatus::Running,
        input.to_vec(),
        steps.clone(),
        0,
    );
    assert_eq!(
        conversation.connection.feed().unwrap().steps(),
        steps.as_slice()
    );
    let late = transcript(&conversation, view);
    assert!(
        late.messages
            .as_ref()
            .unwrap()
            .iter()
            .any(|message| message == &input[1])
    );
    let rows = texts(&late);
    let reply_index = rows.iter().position(|row| *row == "Looking.").unwrap();
    assert!(
        rows[..reply_index].iter().any(|row| row.contains("Read"))
            && rows[..reply_index].iter().any(|row| row.contains("Bash"))
            && rows[reply_index + 1..]
                .iter()
                .any(|row| row.contains("Edit")),
        "Read and Bash should stay before the late reply and Edit should follow it. Before: {:?}, after: {rows:?}",
        texts(&earlier)
    );
}

#[test]
#[ignore = "gap: mobile-conversation-omits-earlier-step-retention-placeholder"]
fn a_completed_turn_before_step_retention_has_a_placeholder_between_messages() {
    let mut conversation = MobileTerminalConversation::default();
    let view = conversation.open(agent_target()).unwrap();
    snapshot(
        &mut conversation,
        1,
        AgentStatus::Idle,
        vec![user("go", 1), reply("Done.", 30)],
        vec![],
        200,
    );
    let source = conversation.connection.feed().unwrap().snapshot().unwrap();
    assert_eq!(source.steps_since, Some(at(200)));
    assert!(source.steps.is_empty());
    let completed = transcript(&conversation, view);
    assert!(!completed.can_interrupt);
    let rows = texts(&completed);
    assert_eq!(rows.first(), Some(&"go"));
    assert_eq!(rows.last(), Some(&"Done."));
    assert_eq!(
        rows.len(),
        3,
        "the completed turn predates step retention, so a ghost row belongs between the prompt and reply: {rows:?}"
    );
}
