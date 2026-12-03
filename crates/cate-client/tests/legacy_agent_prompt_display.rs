use cate_client::AgentConversationFeed;
use cate_model::{AgentProvider, AgentStatus, EpochId, PanelId};
use cate_protocol::{
    agent_rpc::{
        ConversationMessage, ConversationPage, ConversationRole, ConversationSnapshot,
        ConversationUpdate,
    },
    external_api::TerminalResource,
    terminal_rpc::SessionId,
};

#[test]
fn conversation_hides_the_generated_launch_prefix_and_preserves_a_plain_prompt() {
    let terminal = TerminalResource {
        session: SessionId {
            epoch: EpochId::new("workspace").unwrap(),
            panel: PanelId::new("agent").unwrap(),
            generation: 1,
        },
        terminal: 1,
    };
    let provider = AgentProvider::Codex;
    let sent = provider
        .definition()
        .launch_args(Some("Fix it"))
        .unwrap()
        .pop()
        .unwrap();
    let messages = [sent, "Plain".into()]
        .into_iter()
        .map(|text| ConversationMessage {
            role: ConversationRole::User,
            text,
            timestamp: None,
            truncated: false,
        })
        .collect();
    let mut feed = AgentConversationFeed::new(terminal.clone());
    feed.apply(ConversationUpdate::Snapshot {
        revision: 1,
        snapshot: ConversationSnapshot {
            terminal: terminal.clone(),
            provider,
            state: AgentStatus::Idle,
            generation: 1,
            provider_title: None,
            page: Some(ConversationPage {
                terminal,
                provider,
                provider_session: "session".into(),
                state: AgentStatus::Idle,
                generation: 1,
                messages,
                older: None,
            }),
            steps: Vec::new(),
            steps_since: None,
        },
    })
    .unwrap();

    assert_eq!(
        feed.messages()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["Fix it", "Plain"]
    );
}

#[test]
fn observing_authoritative_prompt_transitions_never_sends_a_queue_mutation() {
    use cate_client::AgentPromptConnection;
    use cate_protocol::{Message, RpcMethod, agent_rpc as rpc};

    let target = TerminalResource {
        session: SessionId {
            epoch: EpochId::new("workspace").unwrap(),
            panel: PanelId::new("agent").unwrap(),
            generation: 1,
        },
        terminal: 1,
    };
    let mut observation = AgentPromptConnection::default();
    observation.select(Some(target.clone()));
    assert!(observation.queue().is_none());

    for (revision, state) in [
        (1, Some(rpc::PromptState::Queued)),
        (2, Some(rpc::PromptState::Sending)),
        (3, None),
    ] {
        observation.observe();
        let Some(Message::Request { id, method, params }) = observation.take_request() else {
            panic!("a selected terminal must have a prompt observation");
        };
        if revision == 1 {
            assert_eq!(method, rpc::TERMINAL_PROMPTS);
            let requested: TerminalResource = serde_json::from_value(params).unwrap();
            assert_eq!(requested, target);
        } else {
            assert_eq!(method, rpc::POLL_TERMINAL_PROMPTS);
            let cursor: rpc::TerminalPromptCursor = serde_json::from_value(params).unwrap();
            assert_eq!(cursor.terminal, target);
            assert_eq!(cursor.revision, revision - 1);
        }
        let prompts = state
            .into_iter()
            .map(|state| rpc::QueuedPrompt {
                id: 1,
                text: "next".into(),
                state,
                files: 0,
            })
            .collect::<Vec<_>>();
        observation.receive(
            id,
            rpc::TerminalPrompts::reply(&rpc::TerminalPromptQueue {
                terminal: target.clone(),
                revision,
                prompts: prompts.clone(),
                text_files: false,
                attachment_checkout: None,
            })
            .unwrap(),
        );
        let visible = observation.queue().expect("observed state is visible");
        assert_eq!(visible.revision, revision);
        assert!(visible.prompts == prompts);
        assert!(observation.take_request().is_none());
        assert!(!observation.changing());
        assert!(observation.take_accepted_change().is_none());
    }
}
