use super::*;

#[test]
fn mobile_prompt_rejections_keep_their_receipt_but_merge_distinct_error_reasons() {
    for (code, message, rejected) in [
        (RpcErrorCode::ResourceExhausted, "agent-busy", true),
        (
            RpcErrorCode::Conflict,
            "agent-prompt-not-taken: the agent started no turn",
            true,
        ),
        (RpcErrorCode::Internal, "Something else", false),
    ] {
        let terminal = target();
        let mut prompt = MobileConversationPrompt::default();
        prompt.select(Some((&terminal, 7)));
        read_queue(&mut prompt, &empty_queue(&terminal, 2));
        let submission = prompt.submit(7, 2, "go".into()).unwrap();
        let (id, method, params) = requests(&mut prompt);
        assert_eq!(method, rpc::CHANGE_TERMINAL_PROMPT);
        let change = rpc::ChangeTerminalPrompt::decode_params(params).unwrap();
        assert_eq!(change.terminal, terminal);
        prompt.receive(
            Message::Response {
                id,
                reply: Reply::Error(RpcError {
                    code,
                    message: message.into(),
                }),
            },
            Instant::now(),
        );
        let snapshot = prompt.snapshot();
        let receipt = snapshot.submission.unwrap();
        assert_eq!(receipt.id, submission);
        if rejected {
            assert!(matches!(
                receipt.phase,
                MobileTerminalConversationPromptPhase::Rejected
            ));
        } else {
            assert!(matches!(
                receipt.phase,
                MobileTerminalConversationPromptPhase::Unknown
            ));
        }
        assert!(snapshot.prompts.is_empty());
    }
}
