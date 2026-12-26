//! What leaving, removing, forgetting or closing would end, in the words every
//! shell shows (Electron `leaving`). Each computer decides for itself whether a
//! workspace closes once this device leaves it (`workspaces.whenLeft`).
use cate_protocol::runtime_rpc::RunningWork;

/// A workspace that closes once this device leaves it, with work that ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppingWorkspace {
    pub name: String,
    pub work: Vec<RunningWork>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveVerb {
    Close,
    Quit,
    Forget,
}

/// "Claude, npm and 2 more".
pub fn work_summary(work: &[RunningWork]) -> String {
    const SHOWN: usize = 3;
    let labels: Vec<_> = work.iter().map(|work| work.label.as_str()).collect();
    match labels.as_slice() {
        [] => String::new(),
        [only] => (*only).to_owned(),
        labels if labels.len() > SHOWN => format!(
            "{} and {} more",
            labels[..SHOWN].join(", "),
            labels.len() - SHOWN
        ),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The message and detail before `name` closes for everyone.
pub fn stop_warning(name: &str, work: &[RunningWork]) -> (String, String) {
    let running = if work.is_empty() {
        String::new()
    } else {
        format!("Still running: {}. ", work_summary(work))
    };
    let ends = match work.len() {
        0 => "Its terminals and agents end",
        1 => "It ends",
        _ => "They end",
    };
    (
        format!("Close {name}?"),
        format!("{running}{ends} for everyone in the workspace."),
    )
}

/// The message and detail before leaving `stopping`, or `None` when leaving
/// stops no running work.
pub fn stopping_warning(
    stopping: &[StoppingWorkspace],
    verb: LeaveVerb,
) -> Option<(String, String)> {
    let action = match verb {
        LeaveVerb::Close => "Closing",
        LeaveVerb::Quit => "Quitting",
        LeaveVerb::Forget => "Forgetting",
    };
    let (message, mut lines) = match stopping {
        [] => return None,
        [one] => (
            format!("{action} stops {}", one.name),
            vec![format!("Still running: {}.", work_summary(&one.work))],
        ),
        many => (
            format!("{action} stops {} workspaces", many.len()),
            std::iter::once("Still running:".to_owned())
                .chain(
                    many.iter()
                        .map(|one| format!("{}: {}", one.name, work_summary(&one.work))),
                )
                .collect(),
        ),
    };
    lines.push(String::new());
    lines.push("To keep it running, turn on \u{201c}Keep awake\u{201d} first.".to_owned());
    Some((message, lines.join("\n")))
}

/// The question before this device forgets a computer; `stopping` are the
/// workspaces this device leaves there with work that ends.
pub fn forget_warning(
    computer: &str,
    paired: bool,
    stopping: &[StoppingWorkspace],
) -> (String, String) {
    let mut lines = Vec::new();
    if let Some((message, detail)) = stopping_warning(stopping, LeaveVerb::Forget) {
        lines.extend([format!("{message}."), detail, String::new()]);
    }
    lines.push(if paired {
        "Its workspaces stay on it. Connecting to it again needs a new code from it.".to_owned()
    } else {
        "Its workspaces stay on it.".to_owned()
    });
    (format!("Forget {computer}?"), lines.join("\n"))
}

/// The question before workspaces come off their computer's list, which also
/// ends what runs there. Each is its name and its work; `computer` names the
/// computer of a single one.
pub fn remove_warning(computer: &str, removing: &[StoppingWorkspace]) -> (String, String) {
    if let [one] = removing {
        let running = if one.work.is_empty() {
            String::new()
        } else {
            format!(
                "Still running: {}. Removing it ends that. ",
                work_summary(&one.work)
            )
        };
        return (
            format!("Remove {} from {computer}?", one.name),
            format!("{running}It is removed for every device. Its files stay where they are."),
        );
    }
    let mut lines = Vec::new();
    let running: Vec<_> = removing.iter().filter(|one| !one.work.is_empty()).collect();
    if !running.is_empty() {
        lines.push("Removing them ends what still runs:".to_owned());
        lines.extend(
            running
                .iter()
                .map(|one| format!("{}: {}", one.name, work_summary(&one.work))),
        );
        lines.push(String::new());
    }
    lines.push("They are removed for every device. Their files stay where they are.".to_owned());
    (
        format!("Remove {} workspaces?", removing.len()),
        lines.join("\n"),
    )
}

/// What to say about a folder that overlaps an open workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlap {
    pub title: String,
    pub message: String,
    /// The other workspace's folder name.
    pub name: String,
}

/// The last part of a path: what people call a folder.
fn folder_name(root: &str) -> &str {
    root.split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .unwrap_or(root)
}

/// The overlap words for a folder that `inside` lies in the open workspace at
/// `root`, or else contains it.
pub fn overlap_words(root: &str, inside: bool) -> Overlap {
    let name = folder_name(root).to_owned();
    let how = if inside { "is inside" } else { "contains" };
    Overlap {
        title: format!("{name} is open"),
        message: format!("This folder {how} {name}. Only one of them can be open at a time."),
        name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::runtime_rpc::WorkKind;

    fn running(name: &str, labels: &[&str]) -> StoppingWorkspace {
        StoppingWorkspace {
            name: name.into(),
            work: labels
                .iter()
                .map(|label| RunningWork {
                    kind: WorkKind::Commands,
                    label: (*label).into(),
                    panel: None,
                })
                .collect(),
        }
    }

    #[test]
    fn leaving_names_the_work_that_ends() {
        assert_eq!(stopping_warning(&[], LeaveVerb::Quit), None);
        assert_eq!(
            stopping_warning(&[running("cate", &["Claude", "npm"])], LeaveVerb::Quit),
            Some((
                "Quitting stops cate".into(),
                "Still running: Claude and npm.\n\nTo keep it running, turn on \u{201c}Keep awake\u{201d} first.".into()
            ))
        );
        let (message, detail) = stopping_warning(
            &[
                running("api", &["a", "b", "c", "d", "e"]),
                running("web", &["vim"]),
            ],
            LeaveVerb::Forget,
        )
        .unwrap();
        assert_eq!(message, "Forgetting stops 2 workspaces");
        assert!(detail.starts_with("Still running:\napi: a, b, c and 2 more\nweb: vim\n"));
    }

    #[test]
    fn forgetting_says_the_workspaces_stay_and_what_ends_first() {
        assert_eq!(
            forget_warning("studio", true, &[]),
            (
                "Forget studio?".into(),
                "Its workspaces stay on it. Connecting to it again needs a new code from it."
                    .into()
            )
        );
        let (_, detail) = forget_warning("box", false, &[running("api", &["npm"])]);
        assert!(detail.starts_with("Forgetting stops api.\nStill running: npm."));
        assert!(detail.ends_with("\nIts workspaces stay on it."));
    }

    #[test]
    fn removing_ends_work_for_every_device_and_keeps_the_files() {
        assert_eq!(
            remove_warning("studio", &[running("api", &["npm"])]),
            (
                "Remove api from studio?".into(),
                "Still running: npm. Removing it ends that. It is removed for every device. Its files stay where they are.".into()
            )
        );
        assert_eq!(
            remove_warning("studio", &[running("api", &[])]).1,
            "It is removed for every device. Its files stay where they are."
        );
        assert_eq!(
            remove_warning("studio", &[running("api", &["npm"]), running("web", &[])]),
            (
                "Remove 2 workspaces?".into(),
                "Removing them ends what still runs:\napi: npm\n\nThey are removed for every device. Their files stay where they are.".into()
            )
        );
    }

    #[test]
    fn closing_asks_and_names_what_runs() {
        assert_eq!(
            stop_warning("api", &running("api", &["Claude", "npm"]).work).1,
            "Still running: Claude and npm. They end for everyone in the workspace."
        );
        assert_eq!(
            stop_warning("api", &[]).1,
            "Its terminals and agents end for everyone in the workspace."
        );
        assert_eq!(
            overlap_words("/work/api", true).message,
            "This folder is inside api. Only one of them can be open at a time."
        );
    }
}
