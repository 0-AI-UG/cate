use super::*;

#[test]
fn mobile_conversation_passes_math_and_literal_markdown_unchanged_to_its_visible_snapshot() {
    let gaussian = r"f(x)=\frac{1}{\sigma\sqrt{2\pi}}\exp\left(-\frac{(x-\mu)^2}{2\sigma^2}\right)";
    let one_line_gaussian = format!("$$ {gaussian} $$");
    let multiline_gaussian = format!("$$\n{gaussian}\n$$");
    let examples = [
        one_line_gaussian.as_str(),
        multiline_gaussian.as_str(),
        "$$\n\\begin{aligned}a &= b \\\\ c &= d\\end{aligned}\n$$",
        "`$$\na\n$$`",
        r"Here, \(\mu\) is the mean and \(\sigma>0\) is the standard deviation.",
        r"\[x^2\]",
        "$x$ and $$y$$",
        r"`\(code\)` and \(x\)",
        r"``a ` \(code\)`` and \(x\)",
        "```tex\n\\(code\\)\n```\n\\(x\\)",
        "~~~~\n\\[code\\]\n~~~~\n\\[x\\]",
        "```tex\n\\(unfinished code\\)",
        "    \\(code\\)\n\n\\(x\\)",
        r"Unfinished \(x",
        r"Escaped \\(x\\)",
        "Emoji 🐈 \\(x\\)",
        "Before\n\n$$\na +\n\nb\n$$\n\nAfter",
        "\\[\na +\n\nb\n\\]",
        "```tex\n$$\n\n\\(x\\)\n```\n\nAfter",
        "One\n\nTwo",
        "Before\n$$x^2$$\nAfter",
        "```math\nx^2\n```",
        "```tex\nx^2\n```",
        "Before $$x^2$$",
        "$$x$$ and $$y$$",
        "Prices are $5 and $10.",
    ];
    let mut conversation = MobileTerminalConversation::default();
    let receipt = conversation.open(agent_target()).unwrap();
    publish_page(
        &mut conversation,
        1,
        conversation_page(1, examples.into_iter().map(message).collect(), None),
    );
    let visible = conversation.snapshot(receipt, None).unwrap();
    assert!(matches!(
        visible.state,
        MobileTerminalConversationState::Ready
    ));
    assert_eq!(texts(&visible), examples);

    let additional = "Earlier inline \\(x\\) and later display \\[\na +\n\nb\n\\].";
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
            retain: examples.len() as u16,
            append: vec![message(additional)],
            older: None,
            steps: None,
        },
    );
    let next = conversation
        .snapshot(receipt, Some(visible.version))
        .unwrap();
    let projected = texts(&next);
    assert_eq!(&projected[..examples.len()], &examples);
    assert_eq!(projected[examples.len()..], [additional]);
}
