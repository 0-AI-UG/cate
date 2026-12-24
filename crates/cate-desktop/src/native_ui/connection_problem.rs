//! What a window says about a workspace it cannot connect to (Electron
//! `status.ts`): what is wrong in one or two sentences, and the original
//! diagnostic on request. What helps is the card's (`connection_blocker`).

use cate_client::ConnectionFailure;
use cate_desktop::{ConnectionProblem, DesktopWorkspace};
use cate_protocol::VersionInfo;
use std::{path::Path, time::Duration};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProblemView {
    pub title: String,
    pub message: String,
    pub detail: Option<String>,
}

/// Longer diagnostics are for the technical details only.
const READABLE: usize = 240;
const COULD_NOT_OPEN: &str = "Couldn\u{2019}t open workspace";
const SEE_DETAILS: &str = "See technical details for the cause.";

/// What people call a folder.
pub(super) fn folder_name(root: &Path) -> String {
    root.file_name().map_or_else(
        || root.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Whether the runtime is of a newer version, which only an update of this app
/// can open.
pub(super) fn newer(desktop: &VersionInfo, runtime: &VersionInfo) -> bool {
    runtime.compatibility > desktop.compatibility
}

pub(super) fn describe(problem: &ConnectionProblem, workspace: &DesktopWorkspace) -> ProblemView {
    let view = |title: &str, message: String, detail: &str| ProblemView {
        title: title.into(),
        message,
        detail: (!detail.is_empty()).then(|| detail.to_owned()),
    };
    let unclear = |detail: &str| view(COULD_NOT_OPEN, SEE_DETAILS.into(), detail);
    // Dialing starts the runtime where this device can reach the folder.
    let paired = matches!(workspace, DesktopWorkspace::Direct { .. });
    match problem {
        ConnectionProblem::Incompatible { desktop, runtime } if newer(desktop, runtime) => view(
            "Update Cate",
            format!(
                "The workspace runs Cate {}, newer than this app ({}). Update Cate to use it.",
                runtime.product, desktop.product
            ),
            "",
        ),
        ConnectionProblem::Incompatible { desktop, runtime } => view(
            "Workspace update ready",
            format!(
                "The workspace runs Cate {}. Update it to {} to use it; that ends its terminals and running agents.",
                runtime.product, desktop.product
            ),
            "",
        ),
        ConnectionProblem::Unreachable {
            explanation: Some(reason),
            ..
        } if reason.len() > READABLE => unclear(reason),
        ConnectionProblem::Unreachable {
            detail,
            explanation,
        } => {
            let reason = explanation.as_deref().map(|reason| reason.trim_end_matches('.'));
            // The reason says it all; its diagnostic would only repeat it.
            let detail = if reason.is_some() { "" } else { detail };
            could_not_reach(paired, reason, detail)
        }
        // A start timeout's detail is a socket path, errno and elapsed time,
        // which say nothing a person can act on.
        ConnectionProblem::Failed {
            reason: ConnectionFailure::Timeout,
            ..
        } => could_not_reach(paired, None, ""),
        ConnectionProblem::Failed {
            reason: ConnectionFailure::Unavailable,
            detail,
        } => could_not_reach(paired, None, detail),
        ConnectionProblem::Failed {
            reason: ConnectionFailure::Denied,
            detail,
        } if paired => view("Not paired", "Pair again with a new code.".into(), detail),
        ConnectionProblem::Failed {
            reason: ConnectionFailure::Denied,
            detail,
        } => view(
            "Connection refused",
            "The workspace runtime refused this connection.".into(),
            detail,
        ),
        ConnectionProblem::Failed { detail, .. } => unclear(detail),
        ConnectionProblem::HistoryMissing {
            retained_through,
            offered_through,
            quarantined,
        } => view(
            "Workspace history missing",
            "The workspace runtime no longer holds changes it saved for this window. Cate kept this window's unsent changes and will not send them until the runtime holds that history again.".into(),
            &format!(
                "Saved through change {retained_through}; the runtime offers changes through {offered_through}.{}",
                if *quarantined {
                    " The runtime preserved an unreadable workspace document."
                } else {
                    ""
                }
            ),
        ),
        ConnectionProblem::FolderMissing { .. } => {
            let folder = match workspace {
                DesktopWorkspace::Local(path) => path.display().to_string(),
                DesktopWorkspace::Remote { folder, .. } => folder.clone(),
                DesktopWorkspace::Direct { .. } => "The workspace folder".into(),
            };
            view("Folder not found", format!("{folder} was moved or deleted."), "")
        }
        ConnectionProblem::Overlap { requested, active } => {
            let other = folder_name(active);
            let lies = if requested.starts_with(active) {
                "is inside"
            } else {
                "contains"
            };
            view(
                &format!("{other} is still running"),
                format!("This folder {lies} {other}. It opens when {other} stops."),
                &problem.to_string(),
            )
        }
        ConnectionProblem::IdentityRetired { uncertain } => view(
            "Unconfirmed workspace changes",
            "The workspace runtime retired this window before confirming its changes. Cate kept them because their outcome cannot be proven.".into(),
            &format!(
                "{uncertain} unconfirmed {}.",
                if *uncertain == 1 { "change" } else { "changes" }
            ),
        ),
    }
}

fn could_not_reach(paired: bool, reason: Option<&str>, detail: &str) -> ProblemView {
    let (title, message) = match (paired, reason) {
        (false, None) => ("Could not start", "The runtime did not start.".into()),
        (false, Some(reason)) => (
            "Could not start",
            format!("The runtime did not start: {reason}."),
        ),
        (true, None) => (
            "Not reachable",
            "Its machine may be off or offline.".to_owned(),
        ),
        (true, Some(reason)) => ("Not reachable", format!("{reason}.")),
    };
    ProblemView {
        title: title.into(),
        message,
        detail: (!detail.is_empty()).then(|| detail.to_owned()),
    }
}

/// "5 minutes ago", coarse.
fn relative_time(age: Duration) -> String {
    let rounded = |value: u64, unit: u64| (value + unit / 2) / unit;
    let ago = |count: u64, unit: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {unit}{plural} ago")
    };
    let seconds = age.as_secs();
    let minutes = rounded(seconds, 60);
    let hours = rounded(minutes, 60);
    if seconds < 60 {
        "just now".into()
    } else if minutes < 60 {
        ago(minutes, "minute")
    } else if hours < 24 {
        ago(hours, "hour")
    } else {
        ago(rounded(hours, 24), "day")
    }
}

/// A workspace that worked `age` ago and cannot be reached now.
pub(super) fn offline(
    age: Duration,
    problem: &ConnectionProblem,
    workspace: &DesktopWorkspace,
) -> ProblemView {
    let view = describe(problem, workspace);
    let reason = match problem {
        ConnectionProblem::FolderMissing { .. } => return view,
        ConnectionProblem::Unreachable {
            explanation: Some(reason),
            ..
        } if reason.len() <= READABLE => format!(" {}.", reason.trim_end_matches('.')),
        _ => String::new(),
    };
    ProblemView {
        title: "Offline".into(),
        message: format!("Last connected {}.{reason}", relative_time(age)),
        detail: view.detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(product: &str, compatibility: u32) -> VersionInfo {
        VersionInfo {
            product: product.into(),
            compatibility,
            ..VersionInfo::default()
        }
    }

    fn folder() -> DesktopWorkspace {
        DesktopWorkspace::Local("/w/app".into())
    }

    fn paired() -> DesktopWorkspace {
        DesktopWorkspace::Direct { scope: [7; 32] }
    }

    #[test]
    fn newer_runtime_asks_for_a_cate_update_and_names_both_versions() {
        let problem = ConnectionProblem::Incompatible {
            desktop: version("1.2.0", 215),
            runtime: version("1.3.0", 216),
        };
        let view = describe(&problem, &folder());
        assert_eq!(view.title, "Update Cate");
        assert_eq!(
            view.message,
            "The workspace runs Cate 1.3.0, newer than this app (1.2.0). Update Cate to use it."
        );
        assert_eq!(view.detail, None);
    }

    #[test]
    fn older_runtime_asks_for_a_runtime_replacement() {
        let problem = ConnectionProblem::Incompatible {
            desktop: version("1.2.0", 215),
            runtime: version("0.0.0", 214),
        };
        let view = describe(&problem, &folder());
        assert_eq!(view.title, "Workspace update ready");
        assert!(
            view.message
                .starts_with("The workspace runs Cate 0.0.0. Update it to 1.2.0")
        );
    }

    #[test]
    fn exhausted_and_failed_connections_explain_the_cause_with_details() {
        let refused = ConnectionProblem::Unreachable {
            detail: "document transport: Connection refused".into(),
            explanation: None,
        };
        for (workspace, title, message) in [
            (folder(), "Could not start", "The runtime did not start."),
            (
                paired(),
                "Not reachable",
                "Its machine may be off or offline.",
            ),
        ] {
            let view = describe(&refused, &workspace);
            assert_eq!(
                (view.title.as_str(), view.message.as_str()),
                (title, message)
            );
            assert_eq!(
                view.detail.as_deref(),
                Some("document transport: Connection refused")
            );
        }
        let explained = |reason: String| ConnectionProblem::Unreachable {
            detail: reason.clone(),
            explanation: Some(reason),
        };
        let view = describe(&explained("box could not be found.".into()), &folder());
        assert_eq!(
            view.message,
            "The runtime did not start: box could not be found."
        );
        assert_eq!(view.detail, None);
        // A long diagnostic is for the technical details.
        let long = "x".repeat(READABLE + 1);
        let view = describe(&explained(long.clone()), &folder());
        assert_eq!(
            (view.title.as_str(), view.message.as_str()),
            (COULD_NOT_OPEN, SEE_DETAILS)
        );
        assert_eq!(view.detail, Some(long));
        for reason in [
            ConnectionFailure::Denied,
            ConnectionFailure::Incompatible,
            ConnectionFailure::Protocol,
            ConnectionFailure::Storage,
            ConnectionFailure::Configuration,
            ConnectionFailure::ResourceLimit,
        ] {
            let failed = ConnectionProblem::Failed {
                reason,
                detail: "x".into(),
            };
            let view = describe(&failed, &folder());
            assert!(!view.title.is_empty() && !view.message.is_empty());
            assert_eq!(view.detail.as_deref(), Some("x"));
        }
    }

    #[test]
    fn a_refused_device_has_to_pair_again() {
        let refused = ConnectionProblem::Failed {
            reason: ConnectionFailure::Denied,
            detail: String::new(),
        };
        let view = describe(&refused, &paired());
        assert_eq!(
            (view.title.as_str(), view.message.as_str()),
            ("Not paired", "Pair again with a new code.")
        );
        assert_eq!(describe(&refused, &folder()).title, "Connection refused");
    }

    #[test]
    fn an_offline_workspace_says_when_it_was_last_connected_and_why_it_is_not() {
        let seconds = |seconds| Duration::from_secs(seconds);
        for (age, text) in [
            (seconds(5), "just now"),
            (seconds(60), "1 minute ago"),
            (seconds(5 * 60 + 10), "5 minutes ago"),
            (seconds(2 * 3600), "2 hours ago"),
            (seconds(26 * 3600), "1 day ago"),
        ] {
            assert_eq!(relative_time(age), text);
        }
        let unreachable = |explanation: Option<&str>| ConnectionProblem::Unreachable {
            detail: "document transport: Connection refused".into(),
            explanation: explanation.map(Into::into),
        };
        let view = offline(seconds(7200), &unreachable(None), &paired());
        assert_eq!(
            (view.title.as_str(), view.message.as_str()),
            ("Offline", "Last connected 2 hours ago.")
        );
        let view = offline(
            seconds(7200),
            &unreachable(Some("Cate Connect is down.")),
            &paired(),
        );
        assert_eq!(
            view.message,
            "Last connected 2 hours ago. Cate Connect is down."
        );
    }

    #[test]
    fn recovery_conflicts_name_the_kept_changes_and_the_missing_history() {
        let view = describe(
            &ConnectionProblem::HistoryMissing {
                retained_through: 9,
                offered_through: 4,
                quarantined: true,
            },
            &folder(),
        );
        assert_eq!(view.title, "Workspace history missing");
        assert!(view.message.contains("kept this window's unsent changes"));
        let detail = view.detail.unwrap();
        assert!(detail.contains("through change 9") && detail.contains("through 4"));
        assert!(detail.contains("unreadable workspace document"));
        let plain = describe(
            &ConnectionProblem::HistoryMissing {
                retained_through: 2,
                offered_through: 1,
                quarantined: false,
            },
            &folder(),
        );
        assert!(!plain.detail.unwrap().contains("unreadable"));
        let view = describe(
            &ConnectionProblem::IdentityRetired { uncertain: 1 },
            &folder(),
        );
        assert_eq!(view.title, "Unconfirmed workspace changes");
        assert_eq!(view.detail.as_deref(), Some("1 unconfirmed change."));
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_connection.rs"]
mod phase2_desktop_app;
