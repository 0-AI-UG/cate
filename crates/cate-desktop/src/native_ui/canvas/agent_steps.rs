//! A chat's steps: the tool calls an agent's hooks reported, shown under the
//! turn they ran in, between the replies they came between (legacy
//! `agentStepGroups`), as a collapsible row per group.

use super::WorkspaceCanvas;
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, metrics},
};
use cate_model::{AgentStep, PanelId};
use cate_protocol::agent_rpc::{ConversationMessage, ConversationRole};
use gpui_kit::{
    AnyElement, Context, IntoElement,
    component::button::{Button, ButtonVariants},
    div,
    prelude::*,
    px,
};

/// Some CLIs date prompts to the minute.
const STORE_PRECISION_MS: i64 = 60_000;

/// Steps shown together before message `before` (the message count: at
/// the end). A ghost stands for steps that ran before the runtime kept them.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StepGroup {
    pub before: usize,
    pub steps: Vec<usize>,
    pub ghost: bool,
}

fn time(iso: Option<&str>) -> Option<i64> {
    iso?.parse::<jiff::Timestamp>()
        .ok()
        .map(|time| time.as_millisecond())
}

/// A group header's count, with the calls the CLI reported failed.
fn steps_label(count: usize, failed: usize) -> String {
    let steps = if count == 1 {
        "1 step".to_owned()
    } else {
        format!("{count} steps")
    };
    if failed == 0 {
        steps
    } else {
        format!("{steps} · {failed} failed")
    }
}

pub(super) fn step_groups(
    messages: &[ConversationMessage],
    steps: &[AgentStep],
    running: bool,
    since: Option<&str>,
) -> Vec<StepGroup> {
    // Each turn's start: its prompt's time, or the turn before's when the
    // store did not record one.
    let mut turns: Vec<(usize, i64)> = Vec::new();
    let mut last = i64::MIN;
    for (index, message) in messages.iter().enumerate() {
        if message.role == ConversationRole::User {
            last = last.max(time(message.timestamp.as_deref()).unwrap_or(last));
            turns.push((index, last));
        }
    }
    if turns.is_empty() {
        return Vec::new();
    }
    let mut steps_of: Vec<Vec<usize>> = vec![Vec::new(); turns.len()];
    for (index, step) in steps.iter().enumerate() {
        let Some(at) = time(Some(&step.at)) else {
            continue;
        };
        if let Some(turn) = turns.iter().rposition(|(_, start)| *start <= at) {
            steps_of[turn].push(index);
        }
    }
    let since = time(since).unwrap_or(i64::MIN);
    let mut groups: Vec<StepGroup> = Vec::new();
    for (i, &(start_index, start_time)) in turns.iter().enumerate() {
        let end = turns.get(i + 1).map_or(messages.len(), |(index, _)| *index);
        let live = i + 1 == turns.len() && running;
        let reply = (start_index + 1..end)
            .rev()
            .find(|&index| messages[index].role == ConversationRole::Assistant);
        let fallback = if live { end } else { reply.unwrap_or(end) };
        let replies: Vec<(usize, i64)> = (start_index + 1..end)
            .filter(|&index| messages[index].role == ConversationRole::Assistant)
            .filter_map(|index| Some((index, time(messages[index].timestamp.as_deref())?)))
            .collect();
        for &step in &steps_of[i] {
            let at = time(Some(&steps[step].at)).unwrap_or(i64::MAX);
            let before = replies
                .iter()
                .find(|(_, reply)| *reply > at)
                .map_or(fallback, |(index, _)| *index);
            match groups.last_mut() {
                Some(group) if group.before == before && !group.ghost => group.steps.push(step),
                _ => groups.push(StepGroup {
                    before,
                    steps: vec![step],
                    ghost: false,
                }),
            }
        }
        if steps_of[i].is_empty()
            && !live
            && reply.is_some()
            && start_time < since.saturating_sub(STORE_PRECISION_MS)
        {
            groups.push(StepGroup {
                before: fallback,
                steps: Vec::new(),
                ghost: true,
            });
        }
    }
    groups
}

/// Which tools ran, most used first: "Bash ×5 · Read ×3".
pub(super) fn tools_summary<'a>(tools: impl Iterator<Item = &'a str>) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for tool in tools {
        match counts.iter_mut().find(|(name, _)| *name == tool) {
            Some((_, count)) => *count += 1,
            None => counts.push((tool, 1)),
        }
    }
    // Stable: equal counts keep first-seen order.
    counts.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
    counts
        .iter()
        .map(|(tool, count)| {
            if *count > 1 {
                format!("{tool} ×{count}")
            } else {
                (*tool).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

impl WorkspaceCanvas {
    pub(super) fn render_step_group(
        &self,
        panel: &PanelId,
        group: &StepGroup,
        steps: &[AgentStep],
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        if group.ghost {
            return div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(metrics::RADIUS_LG))
                .border_1()
                .border_dashed()
                .border_color(theme.border_subtle)
                .text_size(px(metrics::TEXT_XS))
                .text_color(theme.text_muted)
                .child(design::icon(Glyph::Wrench).size(px(12.0)))
                .child("Earlier steps")
                .into_any_element();
        }
        let key = (panel.clone(), group.before);
        let open = self.open_steps.contains(&key);
        let count = group.steps.len();
        let failed = group.steps.iter().filter(|&&i| steps[i].failed).count();
        let header = bind_button_action(
            Button::new(format!("chat-steps-{}-{}", panel.as_str(), group.before))
                .ghost()
                .w_full()
                .accessibility_label(if open { "Hide steps" } else { "Show steps" })
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(design::icon(Glyph::Wrench).size(px(12.0)))
                        .child(
                            div()
                                .text_size(px(metrics::TEXT_MD))
                                .text_color(if failed == 0 {
                                    theme.text_primary
                                } else {
                                    theme.git_deleted
                                })
                                .child(steps_label(count, failed)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(metrics::TEXT_XS))
                                .text_color(theme.text_muted)
                                .child(tools_summary(
                                    group.steps.iter().map(|&i| steps[i].tool.as_str()),
                                )),
                        )
                        .child(design::icon(if open {
                            Glyph::ChevronDown
                        } else {
                            Glyph::ChevronRight
                        })),
                ),
            cx,
            move |view, _, cx| {
                if !view.open_steps.remove(&key) {
                    view.open_steps.insert(key.clone());
                }
                cx.stop_propagation();
                cx.notify();
            },
        );
        div()
            .flex()
            .flex_col()
            .rounded(px(metrics::RADIUS_LG))
            .bg(theme.surface[1])
            .child(header)
            .when(open, |body| {
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px_3()
                        .pb_3()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .children(group.steps.iter().map(|&i| {
                            let step = &steps[i];
                            div()
                                .flex()
                                .gap_2()
                                .text_size(px(metrics::TEXT_XS))
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(if step.failed {
                                            theme.git_deleted
                                        } else {
                                            theme.text_primary
                                        })
                                        .child(step.tool.clone()),
                                )
                                .when(step.failed, |row| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .text_color(theme.git_deleted)
                                            .child("Failed"),
                                    )
                                })
                                .children(step.subject.clone().map(|subject| {
                                    div()
                                        .min_w_0()
                                        .font_family("monospace")
                                        .text_color(theme.text_secondary)
                                        .child(subject)
                                }))
                        })),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: ConversationRole, at: &str) -> ConversationMessage {
        ConversationMessage {
            role,
            text: "text".into(),
            timestamp: Some(at.into()),
            truncated: false,
        }
    }

    #[test]
    fn group_headers_count_failed_calls() {
        assert_eq!(steps_label(1, 0), "1 step");
        assert_eq!(steps_label(3, 0), "3 steps");
        assert_eq!(steps_label(3, 1), "3 steps · 1 failed");
    }

    fn step(tool: &str, at: &str) -> AgentStep {
        AgentStep {
            tool: tool.into(),
            subject: None,
            at: at.into(),
            failed: false,
        }
    }

    use ConversationRole::{Assistant, User};

    #[test]
    fn steps_sit_between_the_replies_they_came_between() {
        let messages = [
            message(User, "2026-11-30T10:00:00.000Z"),
            message(Assistant, "2026-11-30T10:00:05.000Z"),
            message(Assistant, "2026-11-30T10:00:20.000Z"),
            message(User, "2026-11-30T10:01:00.000Z"),
        ];
        let steps = [
            step("Read", "2026-11-30T10:00:02.000Z"),
            step("Bash", "2026-11-30T10:00:10.000Z"),
            step("Edit", "2026-11-30T10:00:11.000Z"),
            step("Bash", "2026-11-30T10:01:05.000Z"),
        ];
        let groups = step_groups(&messages, &steps, true, Some("2026-11-30T09:00:00.000Z"));
        assert_eq!(
            groups,
            [
                StepGroup {
                    before: 1,
                    steps: vec![0],
                    ghost: false
                },
                StepGroup {
                    before: 2,
                    steps: vec![1, 2],
                    ghost: false
                },
                // The running turn's steps show at the end.
                StepGroup {
                    before: 4,
                    steps: vec![3],
                    ghost: false
                },
            ]
        );
    }

    #[test]
    fn answered_turns_before_steps_were_kept_show_a_ghost() {
        let messages = [
            message(User, "2026-11-30T08:00:00.000Z"),
            message(Assistant, "2026-11-30T08:00:30.000Z"),
        ];
        let groups = step_groups(&messages, &[], false, Some("2026-11-30T10:00:00.000Z"));
        assert_eq!(
            groups,
            [StepGroup {
                before: 1,
                steps: vec![],
                ghost: true
            }]
        );
        // A turn within the store's minute precision of `since` is not one.
        assert!(step_groups(&messages, &[], false, Some("2026-11-30T08:00:30.000Z")).is_empty());
    }

    #[test]
    fn summary_lists_most_used_tools_first() {
        assert_eq!(
            tools_summary(["Read", "Bash", "Bash", "Edit"].into_iter()),
            "Bash ×2 · Read · Edit"
        );
    }
}

#[cfg(test)]
mod legacy_contract_tests;
