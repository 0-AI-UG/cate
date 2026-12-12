//! What a terminal's tab says and how it closes, as in the legacy terminal:
//! a default-titled terminal shows the program in its foreground, a shell at
//! its prompt closes at once, and one that runs a program asks first.

use super::WorkspaceCanvas;
use crate::native_ui::{terminal_session::TerminalPane, worker::Request};
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{AgentProvider, AgentStatus, PanelId, TERMINAL_DEFINITION};
use cate_protocol::terminal_rpc::ForegroundProgram;
use gpui_kit::{Context, PromptLevel, Window};
use std::borrow::Cow;

impl WorkspaceCanvas {
    /// The tab title of terminal `panel` whose stored title is `stored`.
    pub(super) fn terminal_tab_title<'a>(&self, panel: &PanelId, stored: &'a str) -> Cow<'a, str> {
        let program = titled_program(
            self.terminals
                .get(panel)
                .and_then(|pane| pane.foreground.as_ref()),
            self.agent_activity.as_deref(),
            panel,
        );
        match program {
            Some(program) => Cow::Owned(tab_title(stored, Some(&program)).into_owned()),
            None => tab_title(stored, None),
        }
    }

    /// Closes a terminal that runs a program from its tab, asking first;
    /// the runtime then requires that answer as the removal's discard. A
    /// canvas panel asks about the panels on it, an Editor about unsaved edits. False for any other
    /// terminal (or panel), which the caller closes with `close_panel`.
    pub(super) fn close_terminal_tab(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.close_canvas_tab(panel, window, cx)
            || self.close_asking_unsaved(std::slice::from_ref(panel), window, cx)
        {
            return true;
        }
        let Some(program) = close_asks(self.terminals.get(panel)) else {
            return false;
        };
        let (message, detail) = close_question(program);
        let answer = window.prompt(
            PromptLevel::Critical,
            &message,
            Some(detail),
            &["Close", "Cancel"],
            cx,
        );
        let panel = panel.clone();
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| {
                    view.close_quietly(&panel, true, cx);
                    cx.notify();
                });
            }
        })
        .detach();
        true
    }

    pub(super) fn remove_terminal(&mut self, panel: &PanelId, discard: bool) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.layout_send_failed = self
            .requests
            .try_send(Request::RemoveTerminal {
                folder: self.folder.clone(),
                epoch,
                panel: panel.clone(),
                discard,
            })
            .is_err();
    }
}

/// How a terminal closes once nothing is left to ask.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum TerminalClose {
    /// Remove the panel; `discard` is the person's answer to the question
    /// about its running program.
    Remove { discard: bool },
    /// Close the finished terminal so it can be reopened.
    Recoverable,
}

/// The one close rule for every path (tab close, Command-W, Close Panel,
/// the tab, node and sidebar menus, Delete). It reads only what the session
/// catalog knows, which a session action leaves stale (the acted-on pane
/// pending) until the next refresh: a terminal it does not list is removed,
/// and `discard` (the person's answer) stays with the removal even when the
/// catalog changed while they answered.
pub(in crate::native_ui) fn terminal_close(
    pane: Option<&TerminalPane>,
    discard: bool,
) -> TerminalClose {
    if closes_recoverably(pane) {
        TerminalClose::Recoverable
    } else {
        TerminalClose::Remove { discard }
    }
}

/// The running program a close asks about first, if any.
pub(in crate::native_ui) fn close_asks(pane: Option<&TerminalPane>) -> Option<&ForegroundProgram> {
    pane.filter(|pane| pane.live())?.foreground.as_ref()
}

/// Whether a terminal that asks nothing closes recoverably. Only one known
/// to have finished does (not one an action is changing, such as a
/// continued shell): the runtime retains nothing else to reopen. One
/// whose shell never started (its launch failed, or the session catalog has
/// not listed it yet) is removed like a shell at its prompt, as legacy closes
/// it; the runtime still refuses to remove a running program without the
/// person's discard.
pub(in crate::native_ui) fn closes_recoverably(pane: Option<&TerminalPane>) -> bool {
    pane.is_some_and(|pane| !pane.live() && !pane.pending)
}

/// Also the sidebar's terminal rows, so both show the same name.
pub(in crate::native_ui) fn tab_title<'a>(
    stored: &'a str,
    program: Option<&ForegroundProgram>,
) -> Cow<'a, str> {
    match program.and_then(|program| program.name.as_deref()) {
        Some(name) if fallback_title(stored) => Cow::Owned(
            AgentProvider::ALL
                .into_iter()
                .find(|provider| provider.matches_process_name(name))
                .map_or(name, |provider| provider.definition().display_name)
                .to_owned(),
        ),
        _ if stored.is_empty() => Cow::Borrowed(TERMINAL_DEFINITION.default_title),
        _ => Cow::Borrowed(stored),
    }
}

/// The program a terminal's title names: its agent while one is open there
/// (legacy named the panel from the agent's state, so a provider launched
/// through a wrapper still reads as itself), else its foreground program.
pub(in crate::native_ui) fn titled_program(
    foreground: Option<&ForegroundProgram>,
    activity: Option<&AgentNotificationSnapshot>,
    panel: &PanelId,
) -> Option<ForegroundProgram> {
    match activity.and_then(|activity| super::agent_status::panel_agent(activity, panel)) {
        Some((provider, status)) if status != AgentStatus::Exited => Some(ForegroundProgram {
            name: Some(provider.definition().executable.to_owned()),
        }),
        _ => foreground.cloned(),
    }
}

/// Cate's generic labels, as in legacy: empty, a numbered "Terminal" or an
/// agent's name. A tab titled this way shows its foreground program (an
/// agent by its name); a real title wins.
fn fallback_title(title: &str) -> bool {
    let default = TERMINAL_DEFINITION.default_title;
    title.is_empty()
        || title.strip_prefix(default).is_some_and(|rest| {
            rest.is_empty()
                || rest.strip_prefix(' ').is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                })
        })
        || AgentProvider::ALL
            .into_iter()
            .any(|provider| provider.definition().display_name == title)
}

fn close_question(program: &ForegroundProgram) -> (String, &'static str) {
    let message = match &program.name {
        Some(name) => format!("\u{201c}{name}\u{201d} is still running. Close this terminal?"),
        None => "This terminal is still running. Close it?".to_owned(),
    };
    (
        message,
        "The process running in this terminal will be terminated.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::terminal_session::busy_start_tests::pane;
    use cate_protocol::terminal_rpc::SessionState;

    /// Every close path applies one rule: a terminal the session catalog
    /// does not list (a just-created one, or any terminal while a launch
    /// cleared the catalog), an unstarted or failed one and a shell at its
    /// prompt are removed without a question; only a finished one closes
    /// recoverably; a running program asks first.
    #[test]
    fn every_close_path_shares_one_rule() {
        let idle = pane(SessionState::Idle, 0, false);
        let failed = pane(SessionState::Idle, 0, true);
        let rejected = pane(SessionState::Idle, 1, false);
        let prompt = pane(SessionState::Running, 1, false);
        let mut busy = prompt.clone();
        busy.foreground = Some(program(Some("vim")));
        let mut finished = pane(SessionState::Exited, 1, false);
        let remove = TerminalClose::Remove { discard: false };
        for quiet in [
            None,
            Some(&idle),
            Some(&failed),
            Some(&rejected),
            Some(&prompt),
        ] {
            assert_eq!(close_asks(quiet), None);
            assert_eq!(terminal_close(quiet, false), remove);
        }
        assert_eq!(close_asks(Some(&busy)), busy.foreground.as_ref());
        assert_eq!(close_asks(Some(&finished)), None);
        assert_eq!(
            terminal_close(Some(&finished), false),
            TerminalClose::Recoverable
        );
        // A finished program has nothing left to ask about.
        finished.foreground = Some(program(Some("vim")));
        assert_eq!(close_asks(Some(&finished)), None);
        // While an action changes a session (a continued shell), its last
        // known state still asks, but it is not known to have finished.
        finished.pending = true;
        assert_eq!(terminal_close(Some(&finished), false), remove);
        busy.pending = true;
        assert_eq!(close_asks(Some(&busy)), busy.foreground.as_ref());
    }

    /// The person's Close answer stays with the removal when the catalog
    /// refreshed while they answered: it no longer lists the terminal (a
    /// launch cleared it), or the program stopped. Only a terminal that
    /// finished meanwhile closes recoverably.
    #[test]
    fn an_answered_close_keeps_its_discard() {
        let discard = TerminalClose::Remove { discard: true };
        assert_eq!(terminal_close(None, true), discard);
        assert_eq!(
            terminal_close(Some(&pane(SessionState::Running, 1, false)), true),
            discard
        );
        assert_eq!(
            terminal_close(Some(&pane(SessionState::Exited, 1, false)), true),
            TerminalClose::Recoverable
        );
    }

    fn program(name: Option<&str>) -> ForegroundProgram {
        ForegroundProgram {
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn default_titled_terminals_show_their_foreground_program() {
        let vim = program(Some("vim"));
        assert_eq!(tab_title("", Some(&vim)), "vim");
        assert_eq!(tab_title("Terminal", Some(&vim)), "vim");
        assert_eq!(tab_title("Build", Some(&vim)), "Build");
        assert_eq!(tab_title("", Some(&program(None))), "Terminal");
        assert_eq!(tab_title("", None), "Terminal");
        assert_eq!(tab_title("Build", None), "Build");
        assert_eq!(tab_title("Terminal 3", Some(&vim)), "vim");
        assert_eq!(tab_title("Terminal 3", None), "Terminal 3");
        assert_eq!(tab_title("Terminal 3a", Some(&vim)), "Terminal 3a");
        assert_eq!(tab_title("Codex", Some(&vim)), "vim");
        assert_eq!(
            tab_title("Fix the login bug", Some(&program(Some("codex")))),
            "Fix the login bug"
        );
    }

    #[test]
    fn legacy_named_agent_tab_titles_keep_exact_session_captions() {
        for provider in cate_model::AgentProvider::ALL {
            let definition = provider.definition();
            let foreground = program(Some(definition.executable));
            let caption = format!("{} session title", definition.display_name);
            assert_eq!(tab_title(&caption, Some(&foreground)), caption);
        }
    }

    #[test]
    fn legacy_agent_tab_titles_follow_foreground_and_restore_the_numbered_fallback() {
        let fallback = "Terminal 1";
        assert_eq!(tab_title(fallback, None), fallback);
        let mut mismatches = Vec::new();
        for provider in cate_model::AgentProvider::ALL {
            let definition = provider.definition();
            let foreground = program(Some(definition.executable));
            let shown = tab_title(fallback, Some(&foreground));
            if shown != definition.display_name {
                mismatches.push((definition.display_name, shown.into_owned()));
            }
            assert_eq!(tab_title(fallback, None), fallback);
        }
        assert!(
            mismatches.is_empty(),
            "expected and shown titles: {mismatches:?}"
        );
    }

    #[test]
    fn the_close_question_names_the_running_program_like_legacy() {
        assert_eq!(
            close_question(&program(Some("npm"))).0,
            "\u{201c}npm\u{201d} is still running. Close this terminal?"
        );
        assert_eq!(
            close_question(&program(None)).0,
            "This terminal is still running. Close it?"
        );
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_terminal_titles.rs"]
mod phase2_desktop_app;
