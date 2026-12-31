//! The commits of the Repository dialog: message, author and time.

use super::{
    RepositoryAction, RepositoryPane, bind_button_action, chrome,
    design::{self, Glyph, Tipped},
};
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use cate_protocol::repository_rpc::{HistoryCommit, HistoryPage};
use gpui_kit::{AnyElement, Context, FontWeight, IntoElement, base::Disableable, div, prelude::*};
use std::sync::Arc;

/// How long ago a commit was made (Electron `relativeTime`).
fn age(commit_seconds: i64, now: jiff::Timestamp) -> String {
    let minutes = (now.as_second() - commit_seconds) / 60;
    match (minutes, minutes / 60, minutes / 60 / 24) {
        (..1, _, _) => "just now".into(),
        (..60, _, _) => format!("{minutes}m ago"),
        (_, hours @ ..24, _) => format!("{hours}h ago"),
        (_, _, days @ ..30) => format!("{days}d ago"),
        _ => jiff::Timestamp::from_second(commit_seconds).map_or_else(
            |_| String::new(),
            |at| {
                at.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%-m/%-d/%Y")
                    .to_string()
            },
        ),
    }
}

impl RepositoryPane {
    pub(super) fn commit_list(&self, history: &Arc<HistoryPage>, cx: &Context<Self>) -> AnyElement {
        let now = jiff::Timestamp::now();
        let rows = history.commits.iter().enumerate().map(|(index, commit)| {
            let last = index + 1 == history.commits.len();
            self.commit_row(history, commit, now, last, cx)
        });
        div()
            .id("repository-comparison-sources")
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(rows)
            .when(history.commits.is_empty(), |list| {
                list.child(div().p_6().text_size(ui_px(13.0)).child("No commits"))
            })
            .into_any_element()
    }

    fn commit_row(
        &self,
        history: &Arc<HistoryPage>,
        commit: &HistoryCommit,
        now: jiff::Timestamp,
        last: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let hash = commit.hash.clone();
        let short: String = hash.chars().take(7).collect();
        let made = age(commit.author_seconds, now);
        let button = chrome::row(format!("repository-commit-{hash}"), theme.hover, cx)
            .w_full()
            .h(ui_px(61.0))
            .px_4()
            .rounded(gpui_kit::px(0.0))
            .when(!last, |row| {
                row.border_b(crate::native_ui::design::HAIRLINE)
            })
            .border_color(theme.border_subtle)
            .accessibility_label(commit.title.clone())
            .tip(format!("{short}, {}, {made}", commit.author_name))
            .child(
                div()
                    .flex()
                    .items_start()
                    .w_full()
                    .min_w_0()
                    .gap_3()
                    .child(
                        design::icon(Glyph::History)
                            .size(ui_px(11.0))
                            .flex_none()
                            .mt_0p5()
                            .text_color(theme.text_muted),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(ui_px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .child(commit.title.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_3()
                                    .text_size(ui_px(12.0))
                                    .text_color(theme.text_muted)
                                    .child(div().flex_none().font_family("Menlo").child(short))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(commit.author_name.clone()),
                                    )
                                    .child(div().flex_none().child(made)),
                            ),
                    ),
            );
        if commit.shallow {
            return button.disabled(true).into_any_element();
        }
        let checkout = self.snapshot.checkout.clone();
        let history = Arc::clone(history);
        bind_button_action(button, cx, move |view, _, cx| {
            (view.on_action)(RepositoryAction::CompareCommit {
                checkout: checkout.clone(),
                history: Arc::clone(&history),
                hash: hash.clone(),
            });
            cx.stop_propagation();
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::age;

    #[test]
    fn a_commit_says_how_long_ago_it_was_made() {
        const HOUR: i64 = 3_600;
        let now = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        for (ago, text) in [
            (-600, "just now"),
            (59, "just now"),
            (60, "1m ago"),
            (HOUR - 1, "59m ago"),
            (HOUR, "1h ago"),
            (24 * HOUR, "1d ago"),
            (30 * 24 * HOUR - 1, "29d ago"),
        ] {
            assert_eq!(age(now.as_second() - ago, now), text);
        }
        let earlier = age(now.as_second() - 40 * 24 * HOUR, now);
        assert!(earlier.ends_with("/2026"), "{earlier}");
    }
}
