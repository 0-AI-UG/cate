//! What a window says about a workspace connection that stopped retrying:
//! what is wrong, both wire versions for an incompatible runtime, and the
//! technical detail. Every problem offers Retry; there is no updater here.

use cate_client::ConnectionFailure;
use cate_desktop::ConnectionProblem;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProblemView {
    pub title: &'static str,
    pub message: String,
    /// The workspace runtime's and this app's versions, in that order.
    pub versions: Option<[String; 2]>,
    pub detail: Option<String>,
}

const UNREACHABLE: &str =
    "Cate could not reach the workspace runtime. It may have exited or refused the connection.";
const COULD_NOT_OPEN: &str = "Couldn't Open Workspace";

pub(super) fn describe(problem: &ConnectionProblem) -> ProblemView {
    let detail = |detail: &str| (!detail.is_empty()).then(|| format!("Details: {detail}"));
    match problem {
        ConnectionProblem::Incompatible { desktop, runtime } => {
            let newer = runtime.compatibility > desktop.compatibility;
            ProblemView {
                title: if newer {
                    "Update Cate"
                } else {
                    "Workspace Runtime Update Needed"
                },
                message: if newer {
                    "This workspace runs a newer Cate runtime than this app. Update Cate to open it."
                } else {
                    "This workspace runs an older Cate runtime that this app cannot use. Replace the runtime with this app's version, then try again."
                }
                .into(),
                versions: Some([
                    format!(
                        "Workspace runtime: Cate {}, compatibility {}",
                        runtime.product, runtime.compatibility
                    ),
                    format!(
                        "This app: Cate {}, compatibility {}",
                        desktop.product, desktop.compatibility
                    ),
                ]),
                detail: None,
            }
        }
        ConnectionProblem::Unreachable {
            detail: text,
            explanation,
        } => ProblemView {
            title: "Workspace Runtime Unavailable",
            // A dial's network explanation says what to do; its detail would
            // only repeat it.
            message: explanation.clone().unwrap_or_else(|| UNREACHABLE.into()),
            versions: None,
            detail: explanation.is_none().then(|| detail(text)).flatten(),
        },
        ConnectionProblem::Failed {
            reason,
            detail: text,
        } => {
            let (title, message) = match reason {
                ConnectionFailure::Unavailable => ("Workspace Runtime Unavailable", UNREACHABLE),
                ConnectionFailure::Timeout => (
                    "Workspace Runtime Not Responding",
                    "The workspace runtime did not respond in time.",
                ),
                ConnectionFailure::Denied => (
                    "Connection Refused",
                    "The workspace runtime refused this connection.",
                ),
                ConnectionFailure::Incompatible => (
                    "Incompatible Workspace Runtime",
                    "The workspace runtime uses another compatibility version.",
                ),
                ConnectionFailure::Storage => (
                    COULD_NOT_OPEN,
                    "The workspace data could not be read or saved.",
                ),
                ConnectionFailure::ResourceLimit => (
                    COULD_NOT_OPEN,
                    "The workspace runtime reached a resource limit.",
                ),
                ConnectionFailure::Protocol | ConnectionFailure::Configuration => {
                    (COULD_NOT_OPEN, "The workspace connection failed.")
                }
            };
            ProblemView {
                title,
                message: message.into(),
                versions: None,
                // A start timeout's detail is a socket path, errno and elapsed
                // time, which say nothing a person can act on.
                detail: (*reason != ConnectionFailure::Timeout)
                    .then(|| detail(text))
                    .flatten(),
            }
        }
        ConnectionProblem::HistoryMissing {
            retained_through,
            offered_through,
            quarantined,
        } => ProblemView {
            title: "Workspace History Missing",
            message: "The workspace runtime no longer holds changes it saved for this window. Cate kept this window's unsent changes and will not send them until the runtime holds that history again.".into(),
            versions: None,
            detail: Some(format!(
                "Saved through change {retained_through}; the runtime offers changes through {offered_through}.{}",
                if *quarantined {
                    " The runtime preserved an unreadable workspace document."
                } else {
                    ""
                }
            )),
        },
        ConnectionProblem::FolderMissing { detail: text } => ProblemView {
            title: "Folder Not Found",
            message: "The workspace folder was moved or deleted.".into(),
            versions: None,
            detail: detail(text),
        },
        // Legacy "Already open" refusal: name the running workspace.
        ConnectionProblem::Overlap { requested, active } => ProblemView {
            title: "Already Open",
            message: if requested.starts_with(active) {
                format!(
                    "{} is inside the workspace {}, which is already running.",
                    requested.display(),
                    active.display()
                )
            } else {
                format!(
                    "{} contains the workspace {}, which is already running.",
                    requested.display(),
                    active.display()
                )
            },
            versions: None,
            detail: None,
        },
        ConnectionProblem::IdentityRetired { uncertain } => ProblemView {
            title: "Unconfirmed Workspace Changes",
            message: "The workspace runtime retired this window before confirming its changes. Cate kept them because their outcome cannot be proven.".into(),
            versions: None,
            detail: Some(format!(
                "{uncertain} unconfirmed {}.",
                if *uncertain == 1 { "change" } else { "changes" }
            )),
        },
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
pub(super) fn offline(age: Duration, problem: &ConnectionProblem) -> ProblemView {
    let view = describe(problem);
    if matches!(problem, ConnectionProblem::FolderMissing { .. }) {
        return view;
    }
    let reason = match problem {
        ConnectionProblem::Unreachable {
            explanation: Some(explanation),
            ..
        } => format!(" {}.", explanation.trim_end_matches('.')),
        _ => String::new(),
    };
    ProblemView {
        title: "Offline",
        message: format!("Last connected {}.{reason}", relative_time(age)),
        versions: None,
        detail: view.detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::VersionInfo;

    fn version(product: &str, compatibility: u32) -> VersionInfo {
        VersionInfo {
            product: product.into(),
            compatibility,
            ..VersionInfo::default()
        }
    }

    #[test]
    fn newer_runtime_asks_for_a_cate_update_and_names_both_versions() {
        let view = describe(&ConnectionProblem::Incompatible {
            desktop: version("1.2.0", 215),
            runtime: version("1.3.0", 216),
        });
        assert_eq!(view.title, "Update Cate");
        assert!(view.message.contains("newer Cate runtime"));
        assert_eq!(
            view.versions,
            Some([
                "Workspace runtime: Cate 1.3.0, compatibility 216".into(),
                "This app: Cate 1.2.0, compatibility 215".into(),
            ])
        );
        assert_eq!(view.detail, None);
    }

    #[test]
    fn older_runtime_asks_for_a_runtime_replacement() {
        let view = describe(&ConnectionProblem::Incompatible {
            desktop: version("1.2.0", 215),
            runtime: version("0.0.0", 214),
        });
        assert_eq!(view.title, "Workspace Runtime Update Needed");
        assert!(view.message.contains("older Cate runtime"));
        assert_eq!(
            view.versions.as_ref().map(|lines| lines[0].as_str()),
            Some("Workspace runtime: Cate 0.0.0, compatibility 214")
        );
    }

    #[test]
    fn exhausted_and_failed_connections_explain_the_cause_with_details() {
        let view = describe(&ConnectionProblem::Unreachable {
            detail: "document transport: Connection refused".into(),
            explanation: None,
        });
        assert_eq!(view.title, "Workspace Runtime Unavailable");
        assert_eq!(view.message, UNREACHABLE);
        assert_eq!(
            view.detail.as_deref(),
            Some("Details: document transport: Connection refused")
        );
        let view = describe(&ConnectionProblem::Failed {
            reason: ConnectionFailure::Timeout,
            detail: String::new(),
        });
        assert_eq!(view.title, "Workspace Runtime Not Responding");
        assert_eq!(view.detail, None);
        assert_eq!(view.versions, None);
        for reason in [
            ConnectionFailure::Denied,
            ConnectionFailure::Incompatible,
            ConnectionFailure::Protocol,
            ConnectionFailure::Storage,
            ConnectionFailure::Configuration,
            ConnectionFailure::ResourceLimit,
        ] {
            let view = describe(&ConnectionProblem::Failed {
                reason,
                detail: "x".into(),
            });
            assert!(!view.title.is_empty() && !view.message.is_empty());
            assert_eq!(view.detail.as_deref(), Some("Details: x"));
        }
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
        let view = offline(seconds(7200), &unreachable(None));
        assert_eq!(
            (view.title, view.message.as_str()),
            ("Offline", "Last connected 2 hours ago.")
        );
        let view = offline(seconds(7200), &unreachable(Some("Cate Connect is down.")));
        assert_eq!(
            view.message,
            "Last connected 2 hours ago. Cate Connect is down."
        );
    }

    #[test]
    fn recovery_conflicts_name_the_kept_changes_and_the_missing_history() {
        let view = describe(&ConnectionProblem::HistoryMissing {
            retained_through: 9,
            offered_through: 4,
            quarantined: true,
        });
        assert_eq!(view.title, "Workspace History Missing");
        assert!(view.message.contains("kept this window's unsent changes"));
        let detail = view.detail.unwrap();
        assert!(detail.contains("through change 9") && detail.contains("through 4"));
        assert!(detail.contains("unreadable workspace document"));
        let plain = describe(&ConnectionProblem::HistoryMissing {
            retained_through: 2,
            offered_through: 1,
            quarantined: false,
        });
        assert!(!plain.detail.unwrap().contains("unreadable"));
        let view = describe(&ConnectionProblem::IdentityRetired { uncertain: 1 });
        assert_eq!(view.title, "Unconfirmed Workspace Changes");
        assert_eq!(view.detail.as_deref(), Some("1 unconfirmed change."));
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_connection.rs"]
mod phase2_desktop_app;
