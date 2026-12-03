//! An agent terminal as a chat: the typed transcript, what waits in the
//! runtime's queue, a last slot saying what the agent does, and the composer
//! at the bottom. Sent prompts belong to the runtime; the draft stays here.

use super::{WorkspaceCanvas, agent_status::panel_agent, agent_steps::step_groups};
use crate::native_ui::{
    agent_spawn::agent_logo,
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, Tone, metrics},
    terminal_session::{
        ConversationAction, ConversationPane, PromptQueueAction, PromptQueuePane, UsageAction,
    },
    worker::Request,
};
use cate_model::AgentStatus;
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{
        ConversationRole, MAX_QUEUED_PROMPTS, PromptAction, PromptState, supports_live_usage,
        valid_prompt_files, valid_prompt_text,
    },
    external_api::TerminalResource,
};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, IntoElement, Window,
    base::Disableable,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        input::Textarea,
    },
    div, img,
    prelude::*,
    pulsating_between, px,
};
use std::time::Duration;

/// What the chat's last slot says.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Tail {
    Thinking,
    Note(&'static str),
}

/// The last slot: the agent's turn while it runs, else why nothing happens.
pub(super) fn tail(running: bool, status: Option<AgentStatus>) -> Option<Tail> {
    match status {
        Some(AgentStatus::Running) => Some(Tail::Thinking),
        Some(AgentStatus::AwaitingApproval) => {
            Some(Tail::Note("Waiting for your answer in the terminal."))
        }
        _ if !running => Some(Tail::Note(
            "The agent is not running. Show the terminal to start it again.",
        )),
        _ => None,
    }
}

/// Legacy `FailedBubble`: the text may still sit in the terminal's input.
const FAILED_PROMPT_HINT: &str = "If you edit or dismiss it, clear it from the terminal too.";

fn queued_label(state: PromptState) -> &'static str {
    match state {
        PromptState::Queued => "Queued",
        PromptState::Sending | PromptState::AwaitingConsumption => "Sending",
        PromptState::Failed => "Not taken. It may still be in the terminal's input.",
    }
}

impl WorkspaceCanvas {
    /// Show an agent terminal as its chat.
    pub(super) fn open_agent_chat(
        &mut self,
        target: TerminalResource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .requests
            .try_send(Request::TerminalConversation {
                folder: self.folder.clone(),
                target: target.clone(),
                action: ConversationAction::Open,
            })
            .is_ok()
        {
            self.terminal_focus = None;
            self.clear_terminal_selection();
            self.open_prompt_composer(target, window, cx);
        }
    }

    fn conversation_action(&self, target: &TerminalResource, action: ConversationAction) {
        let _ = self.requests.try_send(Request::TerminalConversation {
            folder: self.folder.clone(),
            target: target.clone(),
            action,
        });
    }

    pub(super) fn render_terminal_conversation(
        &self,
        target: TerminalResource,
        pane: &ConversationPane,
        queue: Option<&PromptQueuePane>,
        running: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let panel = target.session.panel.clone();
        let stopping = self.agents.stopping.as_ref() == Some(&target);
        let status = self
            .agent_activity
            .as_deref()
            .and_then(|activity| panel_agent(activity, &panel))
            .map(|(_, status)| status);
        let heading = pane
            .provider_title
            .clone()
            .or_else(|| {
                pane.provider
                    .map(|p| p.definition().display_name.to_owned())
            })
            .unwrap_or_else(|| "Agent".into());

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(metrics::HEADER_HEIGHT))
            .px_3()
            .border_b_1()
            .border_color(theme.border_subtle)
            .children(
                pane.provider
                    .map(|provider| img(agent_logo(provider)).size(px(16.0)).flex_none()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(metrics::TEXT_MD))
                    .text_color(theme.text_primary)
                    .child(heading),
            )
            .when(
                running && pane.provider.is_some_and(supports_live_usage),
                |row| {
                    let target = target.clone();
                    row.child(bind_button_action(
                        design::icon_button(
                            format!("chat-usage-{}", panel.as_str()),
                            Glyph::ChartNoAxes,
                            "Usage",
                        ),
                        cx,
                        move |view, _, cx| {
                            let _ = view.requests.try_send(Request::TerminalUsage {
                                folder: view.folder.clone(),
                                target: target.clone(),
                                action: UsageAction::Open,
                            });
                            cx.stop_propagation();
                        },
                    ))
                },
            )
            .child({
                let target = target.clone();
                bind_button_action(
                    design::icon_button(
                        format!("chat-terminal-{}", panel.as_str()),
                        Glyph::Terminal,
                        "Show terminal",
                    ),
                    cx,
                    move |view, _, cx| {
                        view.conversation_action(&target, ConversationAction::Close);
                        cx.stop_propagation();
                    },
                )
            });

        let notice = match pane.error {
            Some(RpcErrorCode::Gone) => Some("No conversation is available for this terminal."),
            Some(RpcErrorCode::Unauthorized) => {
                Some("Trust this workspace to read the agent's conversation.")
            }
            Some(_) => Some("The conversation could not be loaded."),
            None => None,
        }
        .or(queue.and_then(|queue| match queue.error {
            Some(RpcErrorCode::Conflict) => Some("The queue changed. Try again."),
            Some(RpcErrorCode::DeadlineExceeded) => {
                Some("The runtime did not confirm the prompt. Try again.")
            }
            Some(_) => Some("The prompt could not be queued."),
            None => None,
        }));

        let mut transcript = div()
            .id(format!("chat-transcript-{}", panel.as_str()))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.chat_scroll)
            .gap_3()
            .px_4()
            .py_3();
        if pane.older || pane.loading_older {
            let target = target.clone();
            transcript = transcript.child(
                div().flex().justify_center().child(bind_button_action(
                    Button::new(format!("chat-older-{}", panel.as_str()))
                        .ghost()
                        .small()
                        .label(if pane.loading_older {
                            "Loading…"
                        } else {
                            "Show earlier messages"
                        })
                        .disabled(pane.loading_older),
                    cx,
                    move |view, _, cx| {
                        view.conversation_action(&target, ConversationAction::Older);
                        cx.stop_propagation();
                    },
                )),
            );
        }
        if pane.loading && pane.messages.is_empty() {
            transcript = transcript.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(metrics::TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("Loading conversation…"),
            );
        }
        let groups = step_groups(
            &pane.messages,
            &pane.steps,
            status == Some(AgentStatus::Running),
            pane.steps_since.as_deref(),
        );
        let steps_before = |index: usize| {
            groups
                .iter()
                .filter(move |group| group.before == index)
                .map(|group| self.render_step_group(&panel, group, &pane.steps, cx))
                .collect::<Vec<_>>()
        };
        transcript = transcript.children(pane.messages.iter().enumerate().flat_map(
            |(index, message)| {
                let text = div()
                    .text_size(px(metrics::TEXT_MD))
                    .text_color(theme.text_primary)
                    .child(message.text.clone())
                    .when(message.truncated, |text| {
                        text.child(
                            div()
                                .mt_1()
                                .text_size(px(metrics::TEXT_XS))
                                .text_color(theme.text_muted)
                                .child("Message shortened"),
                        )
                    });
                let row = match message.role {
                    ConversationRole::User => div().flex().justify_end().child(
                        div()
                            .max_w(gpui_kit::relative(0.85))
                            .px_3()
                            .py_2()
                            .rounded(px(metrics::RADIUS_LG))
                            .bg(theme.surface[2])
                            .child(text),
                    ),
                    ConversationRole::Assistant => div().child(text),
                };
                steps_before(index)
                    .into_iter()
                    .chain(std::iter::once(row.into_any_element()))
            },
        ));
        transcript = transcript.children(steps_before(pane.messages.len()));
        if pane.history_limit {
            transcript = transcript.child(
                div()
                    .text_size(px(metrics::TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("Earlier messages are not shown."),
            );
        }
        let revision = queue.and_then(|queue| queue.queue.as_ref().map(|q| q.revision));
        let enabled = queue.is_some_and(|queue| queue.error.is_none() && !queue.changing);
        if let Some(prompts) = queue.and_then(|queue| queue.queue.as_ref()) {
            transcript = transcript.children(prompts.prompts.iter().map(|item| {
                let id = item.id;
                let revision = prompts.revision;
                let failed = item.state == PromptState::Failed;
                let edit_target = target.clone();
                let failed_target = target.clone();
                let failed_text = item.text.clone();
                let withdraw_target = target.clone();
                let initial = item.text.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_1()
                    .child(
                        div()
                            .max_w(gpui_kit::relative(0.85))
                            .px_3()
                            .py_2()
                            .rounded(px(metrics::RADIUS_LG))
                            .border_1()
                            .border_color(if failed {
                                theme.activity_orange
                            } else {
                                theme.border_subtle
                            })
                            .text_size(px(metrics::TEXT_MD))
                            .text_color(theme.text_secondary)
                            .child(item.text.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(metrics::TEXT_XS))
                            .text_color(if failed {
                                theme.activity_orange
                            } else {
                                theme.text_muted
                            })
                            .child(queued_label(item.state))
                            .when(item.files > 0, |row| {
                                row.child(format!(
                                    "· {} file{}",
                                    item.files,
                                    if item.files == 1 { "" } else { "s" }
                                ))
                            })
                            .when(item.state == PromptState::Queued, |row| {
                                row.child(bind_button_action(
                                    Button::new(("chat-edit-prompt", id))
                                        .ghost()
                                        .xsmall()
                                        .label("Edit")
                                        .disabled(!enabled),
                                    cx,
                                    move |view, window, cx| {
                                        if let Some(input) = view
                                            .prompt_queue_input
                                            .as_mut()
                                            .filter(|input| input.target == edit_target)
                                        {
                                            input.begin_edit(
                                                id,
                                                revision,
                                                initial.clone(),
                                                window,
                                                cx,
                                            );
                                            cx.notify();
                                        }
                                        cx.stop_propagation();
                                    },
                                ))
                            })
                            .when(failed, |row| {
                                row.child(bind_button_action(
                                    Button::new(("chat-edit-failed-prompt", id))
                                        .ghost()
                                        .xsmall()
                                        .label("Edit")
                                        .disabled(!enabled),
                                    cx,
                                    move |view, _, cx| {
                                        view.edit_failed_prompt(
                                            &failed_target,
                                            revision,
                                            id,
                                            failed_text.clone(),
                                        );
                                        cx.stop_propagation();
                                    },
                                ))
                            })
                            .when(
                                matches!(item.state, PromptState::Queued | PromptState::Failed),
                                |row| {
                                    row.child(bind_button_action(
                                        Button::new(("chat-withdraw-prompt", id))
                                            .ghost()
                                            .xsmall()
                                            .label(if failed { "Dismiss" } else { "Remove" })
                                            .disabled(!enabled),
                                        cx,
                                        move |view, _, cx| {
                                            view.send_prompt_queue(
                                                &withdraw_target,
                                                PromptQueueAction::Change {
                                                    revision,
                                                    action: PromptAction::Withdraw { id },
                                                },
                                            );
                                            cx.stop_propagation();
                                        },
                                    ))
                                },
                            ),
                    )
                    .when(failed, |item| {
                        item.child(
                            div()
                                .text_size(px(metrics::TEXT_XS))
                                .text_color(theme.text_muted)
                                .child(FAILED_PROMPT_HINT),
                        )
                    })
            }));
        }
        transcript = transcript.child(
            div()
                .min_h(px(24.0))
                .flex()
                .items_center()
                .text_size(px(metrics::TEXT_XS))
                .text_color(theme.text_muted)
                .children(tail(running, status).map(|tail| {
                    match tail {
                        Tail::Thinking => div()
                            .id(format!("chat-thinking-{}", panel.as_str()))
                            .child(if stopping { "Stopping" } else { "Thinking" })
                            .with_animation(
                                format!("chat-thinking-pulse-{}", panel.as_str()),
                                Animation::new(Duration::from_millis(1400))
                                    .repeat()
                                    .with_easing(pulsating_between(0.35, 1.0)),
                                |text, delta| text.opacity(delta),
                            )
                            .into_any_element(),
                        Tail::Note(note) => div().child(note).into_any_element(),
                    }
                })),
        );

        let composer = self
            .prompt_queue_input
            .as_ref()
            .filter(|input| input.target == target && running)
            .map(|input| {
                let full = input.editing.is_none()
                    && queue
                        .and_then(|queue| queue.queue.as_ref())
                        .is_some_and(|q| q.prompts.len() >= MAX_QUEUED_PROMPTS);
                let stale = input
                    .editing
                    .is_some_and(|(_, expected)| Some(expected) != revision);
                let show_files = input.editing.is_none() && self.supports_prompt_files(&target);
                let show_picker = show_files && self.prompt_attachment_checkout(&target).is_some();
                let files = input.file_paths(cx);
                let valid = valid_prompt_text(input.draft.read(cx).value().as_ref())
                    && (!show_files || files.is_empty() || valid_prompt_files(&files));
                let submit_target = target.clone();
                let picker_target = target.clone();
                // While the agent works, an empty composer's button stops its turn.
                let stop = status == Some(AgentStatus::Running)
                    && input.editing.is_none()
                    && input.draft.read(cx).value().trim().is_empty();
                div().flex_none().px_3().pb_3().child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded(px(metrics::RADIUS_LG))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.surface[1])
                        .child(
                            Textarea::new(&input.draft)
                                .appearance(false)
                                .aria_label("Message the agent"),
                        )
                        .when(show_files && !show_picker, |form| {
                            form.child(
                                Textarea::new(input.files())
                                    .aria_label("Files to attach, one path per line"),
                            )
                        })
                        .when(show_picker && !files.is_empty(), |form| {
                            form.child(
                                div()
                                    .text_size(px(metrics::TEXT_XS))
                                    .text_color(theme.text_secondary)
                                    .child(files.join(", ")),
                            )
                        })
                        .when_some(input.picker_error, |form, error| {
                            form.child(
                                div()
                                    .text_size(px(metrics::TEXT_XS))
                                    .text_color(theme.activity_orange)
                                    .child(error),
                            )
                        })
                        .when(stale, |form| {
                            form.child(
                                div()
                                    .text_size(px(metrics::TEXT_XS))
                                    .text_color(theme.text_muted)
                                    .child("The queue changed. Edit the prompt again."),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .when(show_picker, |row| {
                                    row.child(bind_button_action(
                                        design::icon_button(
                                            "chat-attach-files",
                                            Glyph::Files,
                                            "Attach files",
                                        )
                                        .disabled(!enabled || input.picker_open),
                                        cx,
                                        move |view, window, cx| {
                                            view.choose_prompt_files(
                                                picker_target.clone(),
                                                window,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        },
                                    ))
                                })
                                .child(div().flex_1())
                                .when(full, |row| {
                                    row.child(
                                        div()
                                            .text_size(px(metrics::TEXT_XS))
                                            .text_color(theme.text_muted)
                                            .child("The queue is full"),
                                    )
                                })
                                .when(input.editing.is_some(), |row| {
                                    row.child(bind_button_action(
                                        design::button("chat-cancel-edit", "Cancel"),
                                        cx,
                                        |view, window, cx| {
                                            if let Some(input) = view.prompt_queue_input.as_mut() {
                                                input.reset_edit(window, cx);
                                            }
                                            cx.notify();
                                            cx.stop_propagation();
                                        },
                                    ))
                                })
                                .child(if stop {
                                    let stop_target = target.clone();
                                    bind_button_action(
                                        Button::new("chat-stop")
                                            .primary()
                                            .small()
                                            .icon(design::icon(Glyph::Square))
                                            .tooltip("Stop")
                                            .accessibility_label("Stop")
                                            .disabled(stopping),
                                        cx,
                                        move |view, _, cx| {
                                            let _ =
                                                view.requests.try_send(Request::InterruptAgent {
                                                    folder: view.folder.clone(),
                                                    target: stop_target.clone(),
                                                });
                                            cx.stop_propagation();
                                        },
                                    )
                                } else {
                                    bind_button_action(
                                        Button::new("chat-send")
                                            .primary()
                                            .small()
                                            .icon(design::icon(Glyph::ArrowUp))
                                            .tooltip(if input.editing.is_some() {
                                                "Save"
                                            } else {
                                                "Send"
                                            })
                                            .accessibility_label(if input.editing.is_some() {
                                                "Save"
                                            } else {
                                                "Send"
                                            })
                                            .disabled(
                                                !enabled
                                                    || !valid
                                                    || stale
                                                    || full
                                                    || input.picker_open,
                                            ),
                                        cx,
                                        move |view, _, cx| {
                                            if let Some(revision) =
                                                view.prompt_queue_revision(&submit_target)
                                            {
                                                view.submit_prompt_draft(
                                                    &submit_target,
                                                    revision,
                                                    cx,
                                                );
                                            }
                                            cx.stop_propagation();
                                        },
                                    )
                                }),
                        ),
                )
            });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .bg(theme.surface[0])
            .child(header)
            .when_some(notice, |body, notice| {
                let target = target.clone();
                body.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .pt_2()
                        .child(design::inline_notice(
                            format!("chat-notice-{}", panel.as_str()),
                            Tone::Warning,
                            notice,
                            cx,
                        ))
                        .child(bind_button_action(
                            design::button(format!("chat-retry-{}", panel.as_str()), "Retry"),
                            cx,
                            move |view, _, cx| {
                                view.conversation_action(&target, ConversationAction::Retry);
                                view.send_prompt_queue(&target, PromptQueueAction::Retry);
                                cx.stop_propagation();
                            },
                        )),
                )
            })
            .child(transcript)
            .children(composer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_follows_the_agent_turn() {
        assert_eq!(tail(true, Some(AgentStatus::Running)), Some(Tail::Thinking));
        assert!(matches!(
            tail(true, Some(AgentStatus::AwaitingApproval)),
            Some(Tail::Note(_))
        ));
        assert_eq!(tail(true, Some(AgentStatus::Idle)), None);
        assert_eq!(tail(true, None), None);
        assert!(matches!(tail(false, None), Some(Tail::Note(_))));
    }

    #[test]
    fn failed_prompts_say_they_may_still_be_in_the_terminal() {
        assert_eq!(queued_label(PromptState::Queued), "Queued");
        assert_eq!(queued_label(PromptState::AwaitingConsumption), "Sending");
        assert!(queued_label(PromptState::Failed).contains("terminal"));
    }
}
