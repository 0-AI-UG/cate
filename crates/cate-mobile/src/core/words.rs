//! A computer's connection in words, and what can be done about it (Electron
//! `connectionStatus` and the phone's words over it).

use cate_client::ComputerState;
use serde::Serialize;
use std::time::Instant;

/// `MobileConnection`.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Connection {
    pub(super) kind: &'static str,
    pub(super) title: &'static str,
    pub(super) text: String,
    pub(super) actions: Vec<&'static str>,
    pub(super) updating: bool,
    pub(super) usable: bool,
}

fn connection(
    kind: &'static str,
    title: &'static str,
    text: impl Into<String>,
    actions: &[&'static str],
) -> Connection {
    Connection {
        kind,
        title,
        text: text.into(),
        actions: actions.to_vec(),
        updating: false,
        usable: kind == "connected",
    }
}

pub(super) fn not_open() -> Connection {
    connection(
        "closed",
        "Not open",
        "This workspace is not open on this phone.",
        &[],
    )
}

/// A computer's connection. `newer` says that a computer this app cannot
/// speak with runs the newer version of the two.
pub(super) fn computer(state: Option<&ComputerState>, newer: bool, now: Instant) -> Connection {
    describe(state, newer, false, now)
}

/// A workspace's own state, on a computer that is connected.
pub(super) fn workspace(state: &ComputerState, now: Instant) -> Connection {
    describe(Some(state), false, true, now)
}

fn describe(state: Option<&ComputerState>, newer: bool, opening: bool, now: Instant) -> Connection {
    let app = env!("CARGO_PKG_VERSION");
    match state {
        None | Some(ComputerState::Connecting) => connection(
            "connecting",
            "Connecting",
            if opening {
                "Opening the workspace."
            } else {
                "Connecting to the computer."
            },
            &[],
        ),
        Some(ComputerState::Connected) => connection("connected", "", "Connected", &[]),
        Some(ComputerState::Offline { last_seen, error }) => {
            let reason = error.as_deref().map(|error| error.trim_end_matches('.'));
            let (title, text) = match (last_seen, reason) {
                (Some(seen), reason) => {
                    let age = relative_time(now.saturating_duration_since(*seen).as_secs());
                    let reason = reason.map_or_else(String::new, |reason| format!(" {reason}."));
                    ("Offline", format!("Last connected {age}.{reason}"))
                }
                (None, Some(reason)) => ("Not reachable", format!("{reason}.")),
                (None, None) => (
                    "Not reachable",
                    "The computer may be off or offline.".to_owned(),
                ),
            };
            connection("offline", title, text, &["retry"])
        }
        // An app update comes from the store: there is nothing to press here.
        Some(ComputerState::Incompatible { version }) if newer => connection(
            "incompatible",
            "Update Cate",
            format!(
                "The computer runs Cate {version}, newer than this app ({app}). Update this app to use it."
            ),
            &[],
        ),
        Some(ComputerState::Incompatible { version }) => connection(
            "incompatible",
            "Computer needs an update",
            format!("The computer runs Cate {version}. Update it there to {app} to use it."),
            &[],
        ),
        Some(ComputerState::Stopped) if opening => connection(
            "stopped",
            "Workspace stopped",
            "Its terminals and agents have ended.",
            &["retry"],
        ),
        Some(ComputerState::Stopped) => connection(
            "stopped",
            "Cate is not running",
            "Start Cate on the computer, then try again.",
            &["retry"],
        ),
        Some(ComputerState::Refused { unpaired: true, .. }) => connection(
            "refused",
            "Not paired",
            "Pair again with a new code.",
            &["pair"],
        ),
        Some(ComputerState::Refused { message, .. }) => {
            connection("refused", "Connection refused", message.clone(), &["retry"])
        }
        Some(ComputerState::Closed) => not_open(),
    }
}

/// "5 minutes ago", coarse.
fn relative_time(seconds: u64) -> String {
    let ago =
        |count: u64, unit: &str| format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" });
    let rounded = |value: u64, by: u64| (value + by / 2) / by;
    if seconds < 60 {
        return "just now".into();
    }
    let minutes = rounded(seconds, 60);
    if minutes < 60 {
        return ago(minutes, "minute");
    }
    let hours = rounded(minutes, 60);
    if hours < 24 {
        return ago(hours, "hour");
    }
    ago(rounded(hours, 24), "day")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_dropped_computer_says_when_it_was_last_there() {
        let seen = Instant::now();
        let offline = ComputerState::Offline {
            last_seen: Some(seen),
            error: None,
        };
        let shown = computer(Some(&offline), false, seen + Duration::from_secs(90));
        assert_eq!(shown.title, "Offline");
        assert_eq!(shown.text, "Last connected 2 minutes ago.");
        assert_eq!(shown.actions, ["retry"]);
    }

    #[test]
    fn the_words_say_which_of_the_two_needs_the_update() {
        let other = ComputerState::Incompatible {
            version: "9.0.0".into(),
        };
        let now = Instant::now();
        assert_eq!(computer(Some(&other), true, now).title, "Update Cate");
        assert_eq!(
            computer(Some(&other), false, now).title,
            "Computer needs an update"
        );
        // Nothing a phone presses updates a computer.
        assert!(computer(Some(&other), false, now).actions.is_empty());
    }

    #[test]
    fn a_workspace_speaks_of_itself_on_a_connected_computer() {
        let now = Instant::now();
        let words = |state| {
            let shown = workspace(&state, now);
            format!("{}: {}", shown.title, shown.text)
        };
        assert_eq!(
            words(ComputerState::Connecting),
            "Connecting: Opening the workspace."
        );
        assert_eq!(
            words(ComputerState::Stopped),
            "Workspace stopped: Its terminals and agents have ended."
        );
    }
}
