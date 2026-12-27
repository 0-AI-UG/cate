//! The words of closing and moving panels, the same on every client.

use cate_protocol::{CloseBlocker, ClosingAgent, ClosingWork};

/// "Close 3 panels?", or with a container "Close this canvas and its 2
/// panels?". `panels` counts those besides the container itself.
pub fn close_message(container: Option<&str>, panels: usize) -> String {
    let counted = match panels {
        1 => "1 panel".to_owned(),
        count => format!("{count} panels"),
    };
    match container {
        None => format!("Close {counted}?"),
        Some(container) if panels == 0 => format!("Close {container}?"),
        Some(container) => format!("Close {container} and its {counted}?"),
    }
}

/// "3 running programs and 1 editor with unsaved edits"
pub fn describe_losses(blockers: &[CloseBlocker]) -> String {
    let programs = blockers
        .iter()
        .filter(|blocker| matches!(blocker.work, ClosingWork::Program { .. }))
        .count();
    let counts = [
        (programs, "running program", "running programs"),
        (
            blockers.len() - programs,
            "editor with unsaved edits",
            "editors with unsaved edits",
        ),
    ];
    let counts = counts
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }));
    counts.collect::<Vec<_>>().join(" and ")
}

/// Asked before the terminal `title` starts again in another checkout.
pub fn switch_question(program: Option<&str>, agent: Option<&ClosingAgent>, title: &str) -> String {
    match agent.filter(|agent| agent.resumes) {
        Some(agent) => format!(
            "{} is working in {title}. Interrupt it and continue its session in the other \
             worktree?",
            agent.name
        ),
        None => format!(
            "{} is running in {title}. Switch the worktree anyway?",
            program.unwrap_or("A process")
        ),
    }
}

/// The same about an Editor whose unsaved text stays behind.
pub fn unsaved_switch_question(title: &str) -> String {
    format!("{title} has unsaved changes. Switch the worktree anyway?")
}
