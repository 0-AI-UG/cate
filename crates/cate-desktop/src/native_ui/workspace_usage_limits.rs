//! The overview's Limits view (legacy `UsageLimits`): the subscription
//! quota of every account the computer's agent CLIs are signed in to, as the
//! computer reads them. What is left, the pace against the clock and the
//! countdowns are judged once, when the answer arrives; they do not tick.

use super::{agent_logo, chart::agent_color};
use crate::native_ui::design::ui_px;
use crate::native_ui::design::{
    ActiveCateTheme, Tip, Tipped,
    metrics::{TEXT_MD, TEXT_XS},
};
use cate_model::AgentProvider;
use cate_protocol::{
    RpcErrorCode,
    terminal_rpc::{AccountName, AgentLimits, LimitWindow, LimitsUnavailable, ResetCredits},
};
use gpui_kit::{
    AnyElement, App, IntoElement, RenderOnce, SharedString, Window, div, img, prelude::*, relative,
};
use std::sync::Arc;

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum LimitsState {
    /// Not read since the view opened or was refreshed.
    #[default]
    Idle,
    Reading,
    Ready {
        limits: Arc<Vec<AgentLimits>>,
        /// When the answer arrived; paces and countdowns are judged then.
        checked_at_ms: i64,
    },
    Failed(RpcErrorCode),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pace {
    /// Spending faster than the window elapses.
    Ahead,
    On,
    /// Headroom left for the rest of the window.
    Under,
}

impl Pace {
    fn label(self) -> &'static str {
        match self {
            Self::Ahead => "Ahead of pace",
            Self::On => "On pace",
            Self::Under => "Under pace",
        }
    }
}

pub(super) fn remaining_percent(window: &LimitWindow) -> u8 {
    100 - window.used_percent.min(100)
}

/// Usage against the clock: within five points of even spending is on pace.
/// None when the window's length or reset is unknown.
pub(super) fn pace(window: &LimitWindow, now_ms: i64) -> Option<Pace> {
    let length = i64::from(window.window_minutes?) * MINUTE_MS;
    if length <= 0 {
        return None;
    }
    let left = window.resets_at_ms? - now_ms;
    let elapsed = ((length - left) as f64 / length as f64).clamp(0.0, 1.0);
    let gap = f64::from(window.used_percent) - elapsed * 100.0;
    Some(if gap > 5.0 {
        Pace::Ahead
    } else if gap < -5.0 {
        Pace::Under
    } else {
        Pace::On
    })
}

/// `2h 13m`, `3d 4h`, `12m`.
pub(super) fn format_duration(ms: i64) -> String {
    let ms = ms.max(0);
    let (days, hours, minutes) = (ms / DAY_MS, ms % DAY_MS / HOUR_MS, ms % HOUR_MS / MINUTE_MS);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

/// `resets in 2h 13m`, or None when the window has no reset.
pub(super) fn resets_in(window: &LimitWindow, now_ms: i64) -> Option<String> {
    let at = window.resets_at_ms?;
    Some(if at <= now_ms {
        "resets now".to_owned()
    } else {
        format!("resets in {}", format_duration(at - now_ms))
    })
}

/// `2 reset credits banked · expires in 27d 23h`.
pub(super) fn credits_summary(credits: &ResetCredits, now_ms: i64) -> String {
    if credits.available == 0 {
        return "No reset credits banked".to_owned();
    }
    let noun = if credits.available == 1 {
        "reset credit"
    } else {
        "reset credits"
    };
    match credits.next_expires_at_ms {
        Some(at) => format!(
            "{} {noun} banked · expires in {}",
            credits.available,
            format_duration(at - now_ms)
        ),
        None => format!("{} {noun} banked", credits.available),
    }
}

/// `Tue, Dec 2, 3:00 PM` in the local time zone (legacy `upcoming`).
pub(super) fn upcoming(at_ms: i64) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(at_ms).ok()?;
    Some(
        at.to_zoned(jiff::tz::TimeZone::system())
            .strftime("%a, %b %-d, %-I:%M %p")
            .to_string(),
    )
}

/// The bar's hover details (legacy `WindowDetails`): the plan, what is
/// left, the reset date with its countdown, and banked reset credits.
pub(super) fn window_details(
    account: &AgentLimits,
    window: &LimitWindow,
    now_ms: i64,
) -> (Vec<(&'static str, String)>, Option<String>) {
    let mut rows = Vec::new();
    if let Some(plan) = &account.plan {
        rows.push(("Plan", plan.clone()));
    }
    rows.push(("Left", format!("{}%", remaining_percent(window))));
    if let Some(date) = window.resets_at_ms.and_then(upcoming) {
        let countdown = resets_in(window, now_ms)
            .map(|text| format!(" · {}", text.replace("resets in ", "in ")))
            .unwrap_or_default();
        rows.push(("Resets", format!("{date}{countdown}")));
    }
    let credits = account
        .reset_credits
        .as_ref()
        .filter(|credits| credits.available > 0)
        .map(|credits| credits_summary(credits, now_ms));
    (rows, credits)
}

/// The accounts with windows to draw, and one line per probe that failed.
/// Accounts that can never report (API keys) are left out.
pub(super) fn split(limits: &[AgentLimits]) -> (Vec<&AgentLimits>, Vec<String>) {
    let mut accounts = Vec::new();
    let mut notices = Vec::new();
    for entry in limits {
        let name = entry.provider.definition().display_name;
        match entry.unavailable {
            Some(LimitsUnavailable::Unsupported) => {}
            Some(LimitsUnavailable::ProbeFailed) => {
                notices.push(format!("{name}: Could not read limits."))
            }
            None if entry.windows.is_empty() => {
                notices.push(format!("{name}: No limits reported."))
            }
            None => accounts.push(entry),
        }
    }
    (accounts, notices)
}

pub(super) fn status(state: &LimitsState) -> Option<&'static str> {
    match state {
        LimitsState::Idle | LimitsState::Reading | LimitsState::Ready { .. } => None,
        LimitsState::Failed(RpcErrorCode::Unauthorized) => {
            Some("Workspace trust is required to read limits.")
        }
        LimitsState::Failed(RpcErrorCode::MethodNotFound | RpcErrorCode::Incompatible) => {
            Some("This computer does not report limits.")
        }
        LimitsState::Failed(_) => Some("Could not read limits. Refresh to try again."),
    }
}

fn window_card(account: &AgentLimits, window: &LimitWindow, now_ms: i64, cx: &App) -> AnyElement {
    let theme = cx.cate().app.clone();
    let color = agent_color(account.provider, cx);
    let remaining = remaining_percent(window);
    let refill = 100 - remaining;
    let resets = resets_in(window, now_ms);
    let credits = account.reset_credits.as_ref().filter(|c| c.available > 0);
    let label = format!(
        "{}, {}: {remaining}% left{}{}",
        account.provider.definition().display_name,
        window.label,
        resets
            .as_ref()
            .map(|text| format!(", {text}"))
            .unwrap_or_default(),
        pace(window, now_ms)
            .map(|pace| format!(", {}", pace.label().to_lowercase()))
            .unwrap_or_default(),
    );
    let refill_line = window.resets_at_ms.filter(|_| refill > 0).map(|at| {
        let when = if at <= now_ms {
            "now".to_owned()
        } else {
            format!("in {}", format_duration(at - now_ms))
        };
        format!("↻ +{refill}% {when}")
    });
    let summary = div()
        .flex()
        .flex_col()
        .gap_1()
        .w(ui_px(176.0))
        .flex_none()
        .child(
            div()
                .text_size(ui_px(TEXT_MD))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(window.label.clone()),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .text_size(ui_px(28.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(format!("{remaining}%")),
                )
                .child(
                    div()
                        .text_size(ui_px(TEXT_MD))
                        .text_color(theme.text_muted)
                        .child("left"),
                ),
        )
        .children(pace(window, now_ms).map(|pace| {
            div()
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .child(pace.label())
        }))
        .children(refill_line.map(|line| {
            div()
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .child(line)
        }));
    let badge = [
        resets.map(|text| text.replace("resets in ", "↻ ")),
        credits.map(|credits| format!("{} banked", credits.available)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let (detail_rows, detail_credits) = window_details(account, window, now_ms);
    let details_title = account.provider.definition().display_name;
    let bar =
        div()
            .id(SharedString::from(format!(
                "usage-limit-bar-{}-{}",
                account.provider.as_str(),
                window.id
            )))
            .relative()
            .flex_1()
            .min_w_0()
            .h(ui_px(32.0))
            .rounded(ui_px(6.0))
            .overflow_hidden()
            .bg(theme.surface[3])
            .tip(Tip::new(details_title).content(move |_, cx| {
                details_card(details_title, &detail_rows, detail_credits.as_deref(), cx)
                    .into_any_element()
            }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(relative(f32::from(remaining) / 100.0))
                    .bg(color.opacity(0.35)),
            )
            // The spent share is hatched: it is what the countdown restores.
            .when(remaining < 100 && window.resets_at_ms.is_some(), |bar| {
                bar.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(relative(f32::from(100 - remaining) / 100.0))
                        .bg(gpui_kit::pattern_slash(color.opacity(0.2), 1.0, 4.0)),
                )
            })
            .child(
                div()
                    .relative()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .text_size(ui_px(TEXT_XS))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .child(account.plan.clone().unwrap_or_else(|| {
                                account.provider.definition().display_name.into()
                            })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(format!("{remaining}%")),
                    )
                    .child(div().flex_1())
                    .when(!badge.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px(ui_px(6.0))
                                .rounded(ui_px(4.0))
                                .bg(theme.canvas.opacity(0.85))
                                .child(badge),
                        )
                    }),
            );
    div()
        .id(SharedString::from(format!(
            "usage-limit-{}-{}",
            account.provider.as_str(),
            window.id
        )))
        .role(gpui_kit::Role::Group)
        .aria_label(SharedString::from(label))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_6()
        .p_4()
        .rounded(ui_px(8.0))
        .border(crate::native_ui::design::HAIRLINE)
        .border_color(theme.border_subtle)
        .child(summary)
        .child(bar)
        .into_any_element()
}

/// The account's email, hidden until the person asks.
#[derive(IntoElement)]
struct AccountEmail {
    provider: AgentProvider,
    name: AccountName,
}

impl RenderOnce for AccountEmail {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = SharedString::from(format!("usage-account-{}", self.provider.as_str()));
        let shown = window.use_keyed_state(id.clone(), cx, |_, _| false);
        let (text, label) = if *shown.read(cx) {
            let name = self.name.as_str().to_owned();
            (name.clone(), name)
        } else {
            let label = "Toggle account email visibility".to_owned();
            ("\u{2022}".repeat(12), label)
        };
        div()
            .id(id)
            .role(gpui_kit::Role::Button)
            .aria_label(label)
            .cursor_pointer()
            .text_size(ui_px(TEXT_XS))
            .text_color(cx.cate().app.text_muted)
            .child(text)
            .on_click(move |_, _, cx| {
                shown.update(cx, |shown, cx| {
                    *shown = !*shown;
                    cx.notify();
                })
            })
    }
}

/// The details a bar shows on hover: the account, then label/value rows.
fn details_card(
    title: &'static str,
    rows: &[(&'static str, String)],
    credits: Option<&str>,
    cx: &App,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .py_1()
        .w(ui_px(272.0))
        .text_size(ui_px(TEXT_XS))
        .child(
            div()
                .text_size(ui_px(TEXT_MD))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(title),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .pt_2()
                .border_t(crate::native_ui::design::HAIRLINE)
                .border_color(theme.border_subtle)
                .children(rows.iter().map(|(label, value)| {
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .w(ui_px(72.0))
                                .flex_none()
                                .text_color(theme.text_muted)
                                .child(*label),
                        )
                        .child(div().min_w_0().child(value.clone()))
                })),
        )
        .children(credits.map(|credits| {
            div()
                .pt_2()
                .border_t(crate::native_ui::design::HAIRLINE)
                .border_color(theme.border_subtle)
                .text_color(theme.text_muted)
                .child(credits.to_owned())
        }))
        .into_any_element()
}

pub(super) fn render(state: &LimitsState, cx: &App) -> AnyElement {
    let theme = cx.cate().app.clone();
    let muted = |text: &'static str| {
        div()
            .text_size(ui_px(TEXT_MD))
            .text_color(theme.text_muted)
            .child(text)
            .into_any_element()
    };
    let (limits, now_ms) = match state {
        LimitsState::Idle | LimitsState::Reading => {
            return super::loading("usage-limits-loading", "Loading limits", cx);
        }
        LimitsState::Ready {
            limits,
            checked_at_ms,
        } => (limits, *checked_at_ms),
        state => return muted(status(state).unwrap_or_default()),
    };
    let (accounts, notices) = split(limits);
    div()
        .id("usage-limits")
        .aria_label("Subscription limits")
        .flex()
        .flex_col()
        .gap_8()
        .when(accounts.is_empty(), |column| {
            column.child(muted(
                "No agent on this computer reports subscription limits.",
            ))
        })
        .children(accounts.into_iter().map(|account| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(ui_px(14.0))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .child(
                            img(agent_logo(account.provider))
                                .size(ui_px(16.0))
                                .flex_none(),
                        )
                        .child(account.provider.definition().display_name)
                        .children(account.account.clone().map(|name| AccountEmail {
                            provider: account.provider,
                            name,
                        })),
                )
                .children(
                    account
                        .windows
                        .iter()
                        .map(|window| window_card(account, window, now_ms, cx)),
                )
                .children(account.reset_credits.as_ref().map(|credits| {
                    div()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(credits_summary(credits, now_ms))
                }))
        }))
        .when(!notices.is_empty(), |column| {
            column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .children(notices),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::AgentProvider;
    use cate_protocol::terminal_rpc::LimitWindowKind;

    fn window(used_percent: u8, resets_at_ms: Option<i64>) -> LimitWindow {
        LimitWindow {
            id: "five_hour".into(),
            kind: LimitWindowKind::Session,
            label: "Session".into(),
            used_percent,
            resets_at_ms,
            window_minutes: Some(300),
        }
    }

    #[test]
    fn pace_compares_usage_with_the_elapsed_window() {
        let now = 1_000 * DAY_MS;
        // Half the five hours elapsed.
        let half = Some(now + 150 * MINUTE_MS);
        assert_eq!(pace(&window(50, half), now), Some(Pace::On));
        assert_eq!(pace(&window(54, half), now), Some(Pace::On));
        assert_eq!(pace(&window(56, half), now), Some(Pace::Ahead));
        assert_eq!(pace(&window(44, half), now), Some(Pace::Under));
        assert_eq!(pace(&window(50, None), now), None);
        let mut endless = window(50, half);
        endless.window_minutes = None;
        assert_eq!(pace(&endless, now), None);
        // A reset already passed counts as a fully elapsed window.
        assert_eq!(pace(&window(100, Some(now - 1)), now), Some(Pace::On));
        assert_eq!(remaining_percent(&window(12, None)), 88);
    }

    #[test]
    fn countdowns_and_credits_read_like_legacy() {
        assert_eq!(format_duration(2 * HOUR_MS + 13 * MINUTE_MS), "2h 13m");
        assert_eq!(format_duration(3 * DAY_MS + 4 * HOUR_MS + 59_000), "3d 4h");
        assert_eq!(format_duration(12 * MINUTE_MS + 59_999), "12m");
        assert_eq!(format_duration(-5), "0m");
        let now = 50 * DAY_MS;
        assert_eq!(
            resets_in(&window(1, Some(now + 90 * MINUTE_MS)), now).as_deref(),
            Some("resets in 1h 30m")
        );
        assert_eq!(
            resets_in(&window(1, Some(now)), now).as_deref(),
            Some("resets now")
        );
        assert_eq!(resets_in(&window(1, None), now), None);
        let credits = |available, next_expires_at_ms| ResetCredits {
            available,
            next_expires_at_ms,
        };
        assert_eq!(
            credits_summary(&credits(2, Some(now + 27 * DAY_MS + 23 * HOUR_MS)), now),
            "2 reset credits banked · expires in 27d 23h"
        );
        assert_eq!(
            credits_summary(&credits(1, None), now),
            "1 reset credit banked"
        );
        assert_eq!(
            credits_summary(&credits(0, None), now),
            "No reset credits banked"
        );
    }

    #[test]
    fn hover_details_list_plan_left_reset_and_banked_credits() {
        let now = jiff::Timestamp::from_second(1_800_000_000)
            .unwrap()
            .as_millisecond();
        let mut account = AgentLimits {
            account: None,
            provider: AgentProvider::Codex,
            plan: Some("Plus".into()),
            windows: Vec::new(),
            reset_credits: Some(ResetCredits {
                available: 2,
                next_expires_at_ms: None,
            }),
            unavailable: None,
        };
        let reset = now + 2 * HOUR_MS + 13 * MINUTE_MS;
        let (rows, credits) = window_details(&account, &window(25, Some(reset)), now);
        assert_eq!(rows[0], ("Plan", "Plus".to_owned()));
        assert_eq!(rows[1], ("Left", "75%".to_owned()));
        assert_eq!(rows[2].0, "Resets");
        let date = upcoming(reset).unwrap();
        assert_eq!(rows[2].1, format!("{date} · in 2h 13m"));
        // A weekday, month, day and a 12-hour time, like legacy's Intl format.
        assert!(
            date.split(", ").count() == 3 && (date.ends_with(" AM") || date.ends_with(" PM")),
            "{date}"
        );
        assert_eq!(credits.as_deref(), Some("2 reset credits banked"));
        account.plan = None;
        account.reset_credits = None;
        let (rows, credits) = window_details(&account, &window(25, None), now);
        assert_eq!(rows, [("Left", "75%".to_owned())]);
        assert_eq!(credits, None);
    }

    #[test]
    fn accounts_without_windows_become_notices_or_drop_out() {
        let entry = |provider, windows: Vec<LimitWindow>, unavailable| AgentLimits {
            account: None,
            provider,
            plan: None,
            windows,
            reset_credits: None,
            unavailable,
        };
        let limits = [
            entry(
                AgentProvider::ClaudeCode,
                Vec::new(),
                Some(LimitsUnavailable::Unsupported),
            ),
            entry(AgentProvider::Codex, vec![window(5, None)], None),
        ];
        let (accounts, notices) = split(&limits);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].provider, AgentProvider::Codex);
        assert!(notices.is_empty());
        let limits = [
            entry(
                AgentProvider::ClaudeCode,
                Vec::new(),
                Some(LimitsUnavailable::ProbeFailed),
            ),
            entry(AgentProvider::Codex, Vec::new(), None),
        ];
        let (accounts, notices) = split(&limits);
        assert!(accounts.is_empty());
        assert_eq!(
            notices,
            [
                "Claude Code: Could not read limits.",
                "Codex: No limits reported."
            ]
        );
    }

    #[test]
    fn native_limit_report_projects_session_and_weekly_pace_and_only_the_failed_probe() {
        let now = 1_000 * DAY_MS;
        let claude = AgentLimits {
            account: None,
            provider: AgentProvider::ClaudeCode,
            plan: Some("Claude fixture".into()),
            windows: vec![
                window(80, Some(now + 4 * HOUR_MS)),
                LimitWindow {
                    id: "weekly".into(),
                    kind: LimitWindowKind::Weekly,
                    label: "Weekly".into(),
                    used_percent: 10,
                    resets_at_ms: Some(now + 7 * DAY_MS / 2),
                    window_minutes: Some(7 * 24 * 60),
                },
            ],
            reset_credits: None,
            unavailable: None,
        };
        let codex = AgentLimits {
            account: None,
            provider: AgentProvider::Codex,
            plan: None,
            windows: vec![],
            reset_credits: None,
            unavailable: Some(LimitsUnavailable::ProbeFailed),
        };
        let report = [claude.clone(), codex.clone()];
        assert!(cate_protocol::terminal_rpc::valid_agent_limits(&report));
        let (accounts, notices) = split(&report);
        assert_eq!(accounts, [&claude]);
        let windows: Vec<_> = accounts[0]
            .windows
            .iter()
            .map(|window| (window.kind, remaining_percent(window), pace(window, now)))
            .collect();
        assert_eq!(
            windows,
            [
                (LimitWindowKind::Session, 20, Some(Pace::Ahead)),
                (LimitWindowKind::Weekly, 90, Some(Pace::Under)),
            ]
        );
        assert_eq!(notices, ["Codex: Could not read limits."]);
        let unsupported = [
            claude,
            AgentLimits {
                account: None,
                unavailable: Some(LimitsUnavailable::Unsupported),
                ..codex
            },
        ];
        assert!(cate_protocol::terminal_rpc::valid_agent_limits(
            &unsupported
        ));
        let (accounts, notices) = split(&unsupported);
        assert_eq!(accounts, [&unsupported[0]]);
        assert!(notices.is_empty());
    }
}
