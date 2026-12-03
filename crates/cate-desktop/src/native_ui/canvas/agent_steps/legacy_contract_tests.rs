use super::*;
use ConversationRole::{Assistant, User};

fn time(second: u8) -> String {
    format!("2026-01-01T00:{:02}:{:02}Z", second / 60, second % 60)
}

fn message(role: ConversationRole, timestamp: Option<u8>) -> ConversationMessage {
    ConversationMessage {
        role,
        text: "fixture".into(),
        timestamp: timestamp.map(time),
        truncated: false,
    }
}

fn step(tool: &str, second: u8) -> AgentStep {
    AgentStep {
        tool: tool.into(),
        subject: None,
        at: time(second),
        failed: false,
    }
}

fn turns() -> [ConversationMessage; 5] {
    [
        message(User, Some(10)),
        message(Assistant, Some(11)),
        message(Assistant, Some(15)),
        message(User, Some(20)),
        message(Assistant, Some(25)),
    ]
}

fn group(before: usize, steps: &[usize]) -> StepGroup {
    StepGroup {
        before,
        steps: steps.to_vec(),
        ghost: false,
    }
}

#[test]
fn legacy_steps_follow_their_turns_and_the_replies_they_precede() {
    let messages = turns();
    let since = time(0);
    let steps = [step("Read", 12), step("Edit", 13), step("Bash", 22)];
    assert_eq!(
        step_groups(&messages, &steps, false, Some(&since)),
        [group(2, &[0, 1]), group(4, &[2])]
    );
    let steps = [step("Read", 10), step("Grep", 10), step("Edit", 13)];
    assert_eq!(
        step_groups(&messages, &steps, false, Some(&since)),
        [group(1, &[0, 1]), group(2, &[2])]
    );

    let steps = [step("Read", 21), step("Bash", 22)];
    let groups = step_groups(&messages[..4], &steps, true, Some(&since));
    assert_eq!(groups, [group(4, &[0, 1])]);
    assert_eq!(steps[*groups[0].steps.last().unwrap()].tool, "Bash");
}

#[test]
fn legacy_earlier_steps_only_show_for_answered_turns_outside_recorded_precision() {
    let messages = turns();
    let steps = [step("Bash", 22)];
    assert_eq!(
        step_groups(&messages, &steps, false, Some(&time(75))),
        [
            StepGroup {
                before: 2,
                steps: Vec::new(),
                ghost: true,
            },
            group(4, &[0]),
        ]
    );
    assert!(step_groups(&messages[..3], &[], false, Some(&time(50))).is_empty());
    assert!(step_groups(&messages, &[], false, Some(&time(0))).is_empty());
}

#[test]
fn legacy_minute_dated_and_undated_prompts_keep_their_turn_steps() {
    let minute = [message(User, Some(0)), message(Assistant, Some(0))];
    assert_eq!(
        step_groups(&minute, &[step("Read", 42)], false, Some(&time(0))),
        [group(1, &[0])]
    );

    let mut messages = turns();
    messages[3].timestamp = None;
    assert_eq!(
        step_groups(&messages, &[step("Bash", 22)], false, Some(&time(0))),
        [group(4, &[0])]
    );
}
