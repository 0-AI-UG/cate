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
#[ignore = "gap: the conversation panel displays the launch prompt prefix"]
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
