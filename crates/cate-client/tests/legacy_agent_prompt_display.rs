use cate_model::{EpochId, PanelId};
use cate_protocol::{external_api::TerminalResource, terminal_rpc::SessionId};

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
                paths: Vec::new(),
                now: false,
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
