//! "What's New" (legacy `chrome/WhatsNew`): the notes from CHANGELOG.md of
//! every release since the version last seen (the device's `ui-state.json`),
//! grouped by Keep a Changelog section. The sidebar marks unread notes.

use super::{
    WorkspacesView,
    design::{
        ActiveCateTheme,
        metrics::{TEXT_MD, TEXT_XS},
    },
    worker::Request,
};
use crate::native_ui::design::ui_px;
use gpui_kit::{AnyElement, App, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use std::sync::LazyLock;

const CHANGELOG: &str = include_str!("../../../../CHANGELOG.md");

/// One release: its version, heading and its sections' bullet items.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Release<'a> {
    pub version: &'a str,
    pub title: &'a str,
    pub sections: Vec<(&'a str, Vec<&'a str>)>,
}

/// The shipped notes, read once: the sidebar asks with every frame.
static RELEASES: LazyLock<Vec<Release<'static>>> = LazyLock::new(|| releases(CHANGELOG));

/// The released (not `Unreleased`) entries of a Keep a Changelog file,
/// newest first.
pub(super) fn releases(changelog: &str) -> Vec<Release<'_>> {
    let mut releases: Vec<Release> = Vec::new();
    let mut open = false;
    for line in changelog.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            let title = heading.trim();
            let version = title
                .strip_prefix('[')
                .and_then(|rest| rest.split_once(']'))
                .map_or(title, |(version, _)| version);
            open = !version.eq_ignore_ascii_case("unreleased");
            if open {
                releases.push(Release {
                    version,
                    title,
                    sections: Vec::new(),
                });
            }
        } else if open && let Some(release) = releases.last_mut() {
            // A `####` group keeps its heading as its own section.
            if let Some(section) = line
                .strip_prefix("### ")
                .or_else(|| line.strip_prefix("#### "))
            {
                release.sections.push((section.trim(), Vec::new()));
            } else if let Some(item) = line.strip_prefix("- ") {
                // Items before any section are the release's highlights.
                if release.sections.is_empty() {
                    release.sections.push(("Highlights", Vec::new()));
                }
                if let Some((_, items)) = release.sections.last_mut() {
                    items.push(item.trim());
                }
            }
        }
    }
    releases
}

fn position(releases: &[Release], version: &str) -> Option<usize> {
    let version = version.trim_start_matches('v');
    releases
        .iter()
        .position(|release| release.version.trim_start_matches('v') == version)
}

/// What changed since the version last seen (legacy `releasesSince`): the
/// releases newer than `seen` up to `version`; this version's own notes when
/// nothing older is known; the newest release when `version` is not listed.
pub(super) fn since<'a>(
    releases: &'a [Release<'a>],
    version: &str,
    seen: &str,
) -> &'a [Release<'a>] {
    let Some(from) = position(releases, version) else {
        return &releases[..releases.len().min(1)];
    };
    match position(releases, seen) {
        Some(to) if to > from => &releases[from..to],
        _ => &releases[from..=from],
    }
}

/// What a launch does about "What's New" (legacy `whatsNewOnLaunch`; a
/// first install shows the first-run tour instead and only notes the version,
/// and a tour in progress defers the notes).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Launch {
    /// The sidebar marks the notes as waiting.
    Pending,
    /// Note this version as seen without showing anything.
    Record,
    None,
}

pub(super) fn on_launch(
    version: &str,
    seen: &str,
    onboarding_completed: bool,
    has_notes: bool,
) -> Launch {
    if version.is_empty() || seen == version {
        Launch::None
    } else if seen.is_empty() && !onboarding_completed {
        Launch::Record
    } else if onboarding_completed && has_notes {
        Launch::Pending
    } else {
        Launch::None
    }
}

/// This build's version, as the changelog names it.
pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");

impl WorkspacesView {
    /// The launch decision for this device's saved state, once read.
    pub(super) fn whats_new_launch(&self) -> Launch {
        self.snapshot
            .ui_state
            .as_ref()
            .map_or(Launch::None, |state| {
                on_launch(
                    VERSION,
                    &state.whats_new_seen_version,
                    state.onboarding_completed,
                    position(&RELEASES, VERSION).is_some(),
                )
            })
    }

    /// Notes a first install's version without showing the notes.
    pub(super) fn record_whats_new_launch(&mut self, cx: &mut Context<Self>) {
        if self.whats_new_launch() == Launch::Record {
            self.mark_whats_new_seen(cx);
        }
    }

    /// Opens (or closes) the notes; opening counts as seen, and keeps the
    /// version seen before so the notes since then show.
    pub(super) fn toggle_whats_new(&mut self, cx: &mut Context<Self>) {
        self.whats_new_open = !self.whats_new_open;
        if self.whats_new_open {
            self.whats_new_since = self
                .snapshot
                .ui_state
                .as_ref()
                .map(|state| state.whats_new_seen_version.clone())
                .unwrap_or_default();
            self.mark_whats_new_seen(cx);
        }
        cx.notify();
    }

    fn mark_whats_new_seen(&mut self, cx: &mut Context<Self>) {
        if let Some(mut state) = self.snapshot.ui_state.clone()
            && state.whats_new_seen_version != VERSION
        {
            state.whats_new_seen_version = VERSION.into();
            self.request(Request::SaveUiState(state), cx);
        }
    }

    /// The overlay's title: "since" a version when several releases show.
    pub(super) fn whats_new_title(&self) -> String {
        let all = &*RELEASES;
        if since(all, VERSION, &self.whats_new_since).len() > 1 {
            format!("What's New since {}", self.whats_new_since)
        } else {
            "What's New".into()
        }
    }
}

/// The notes of the releases since `seen`, newest first.
pub(super) fn render(seen: &str, cx: &App) -> AnyElement {
    let theme = cx.cate().app.clone();
    let all = &*RELEASES;
    let shown = since(all, VERSION, seen);
    if shown.is_empty() {
        return div()
            .text_color(theme.text_muted)
            .child("No release notes yet.")
            .into_any_element();
    }
    div()
        .pt_3()
        .flex()
        .flex_col()
        .gap_10()
        .children(
            shown
                .iter()
                .enumerate()
                .map(|(index, release)| render_release(release, index == 0, cx)),
        )
        .into_any_element()
}

/// One release (legacy `ReleaseNotes`): its version, date, then each
/// section under a colored dot with its items as a bulleted list.
fn render_release(release: &Release, first: bool, cx: &App) -> AnyElement {
    let theme = cx.cate().app.clone();
    let current = release.version.trim_start_matches('v') == VERSION;
    div()
        .flex()
        .flex_col()
        .when(!first, |section| {
            section
                .pt_8()
                .border_t(crate::native_ui::design::HAIRLINE)
                .border_color(theme.border_subtle)
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_size(ui_px(18.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(format!("Cate {}", release.version)),
                )
                .when(current, |row| {
                    row.child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_full()
                            .bg(theme.surface[3])
                            .text_size(ui_px(11.0))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .child("This version"),
                    )
                }),
        )
        .children(release.title.split_once(" - ").map(|(_, date)| {
            div()
                .mt_1()
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .child(date.trim().to_owned())
        }))
        .children(release.sections.iter().map(|(section, items)| {
            let marker = match *section {
                "Added" => theme.git_added,
                "Changed" => theme.git_modified,
                "Fixed" => theme.accent,
                "Removed" => theme.git_deleted,
                _ => theme.text_muted,
            };
            div()
                .mt_6()
                .flex()
                .flex_col()
                .child(
                    div()
                        .pb_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .border_b(crate::native_ui::design::HAIRLINE)
                        .border_color(theme.border_subtle)
                        .text_size(ui_px(15.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(div().flex_none().size_2().rounded_full().bg(marker))
                        .child((*section).to_owned()),
                )
                .child(
                    div()
                        .mt_5()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(items.iter().map(|item| {
                            div()
                                .flex()
                                .items_start()
                                .child(
                                    div()
                                        .flex_none()
                                        .w_5()
                                        .pl(ui_px(6.0))
                                        .text_size(ui_px(TEXT_MD))
                                        .line_height(ui_px(21.0))
                                        .text_color(theme.text_muted)
                                        .child("•"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(ui_px(TEXT_MD))
                                        .line_height(ui_px(21.0))
                                        .text_color(theme.text_secondary)
                                        .child(inline(item, theme.text_primary)),
                                )
                        })),
                )
        }))
        .into_any_element()
}

/// A changelog line's inline Markdown (legacy `Inline`): bold and code
/// stand out, links show their text.
fn inline(text: &str, strong: gpui_kit::Hsla) -> gpui_kit::StyledText {
    let (plain, spans) = inline_spans(text);
    let highlights = spans.into_iter().map(|(range, code)| {
        let style = if code {
            gpui_kit::HighlightStyle {
                color: Some(strong),
                ..Default::default()
            }
        } else {
            gpui_kit::HighlightStyle {
                color: Some(strong),
                font_weight: Some(gpui_kit::FontWeight::MEDIUM),
                ..Default::default()
            }
        };
        (range, style)
    });
    gpui_kit::StyledText::new(plain.clone()).with_highlights(highlights.collect::<Vec<_>>())
}

/// The line without Markdown markers, and the byte ranges that were bold
/// (`false`) or code (`true`).
fn inline_spans(text: &str) -> (String, Vec<(std::ops::Range<usize>, bool)>) {
    let mut plain = String::with_capacity(text.len());
    let mut spans = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let closing = |marker: &str| rest.get(marker.len()..)?.find(marker);
        if rest.starts_with("**")
            && let Some(end) = closing("**").filter(|end| *end > 0)
        {
            let start = plain.len();
            plain.push_str(&rest[2..2 + end]);
            spans.push((start..plain.len(), false));
            rest = &rest[end + 4..];
        } else if rest.starts_with('`')
            && let Some(end) = closing("`").filter(|end| *end > 0)
        {
            let start = plain.len();
            plain.push_str(&rest[1..1 + end]);
            spans.push((start..plain.len(), true));
            rest = &rest[end + 2..];
        } else if rest.starts_with('[')
            && let Some(close) = rest.find("](")
            && let Some(end) = rest[close..].find(')')
        {
            plain.push_str(&rest[1..close]);
            rest = &rest[close + end + 1..];
        } else {
            let next = rest.chars().next().expect("non-empty");
            plain.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    (plain, spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTES: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- draft\n\n\
        ## [2.1.0] - 2026-11-20\n\n### Added\n\n- One\n- Two\n\n### Fixed\n\n- Three\n\n\
        ## [2.0.1]\n\n### Fixed\n\n- Patch\n\n## [2.0.0]\n\n### Added\n\n- Old\n";

    #[test]
    fn releases_skip_unreleased_notes_and_keep_their_sections() {
        let all = releases(NOTES);
        assert_eq!(
            all[0],
            Release {
                version: "2.1.0",
                title: "[2.1.0] - 2026-11-20",
                sections: vec![("Added", vec!["One", "Two"]), ("Fixed", vec!["Three"])],
            }
        );
        assert_eq!(
            all.iter()
                .map(|release| release.version)
                .collect::<Vec<_>>(),
            ["2.1.0", "2.0.1", "2.0.0"]
        );
        assert!(releases(&CHANGELOG[..0]).is_empty());
        assert!(!releases(CHANGELOG).is_empty());
    }

    #[test]
    fn the_shipped_changelog_has_notes_for_this_version() {
        let all = releases(CHANGELOG);
        let notes = since(&all, VERSION, "");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].version, VERSION);
        assert!(notes[0].sections.iter().any(|(_, items)| !items.is_empty()));
    }

    #[test]
    fn notes_since_the_seen_version_follow_the_legacy_rules() {
        let all = releases(NOTES);
        let versions = |shown: &[Release]| {
            shown
                .iter()
                .map(|r| r.version.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(versions(since(&all, "2.1.0", "2.0.0")), ["2.1.0", "2.0.1"]);
        assert_eq!(versions(since(&all, "v2.1.0", "")), ["2.1.0"]);
        assert_eq!(versions(since(&all, "2.0.1", "2.1.0")), ["2.0.1"]);
        assert_eq!(versions(since(&all, "9.9.9", "2.0.0")), ["2.1.0"]);
    }

    #[test]
    fn inline_markdown_keeps_bold_code_and_link_text() {
        let (plain, spans) = inline_spans("**Canvas**: keep `grid` cached, see [docs](https://x).");
        assert_eq!(plain, "Canvas: keep grid cached, see docs.");
        assert_eq!(spans, [(0..6, false), (13..17, true)]);
        assert_eq!(inline_spans("a ** b").0, "a ** b");
    }

    #[test]
    fn a_launch_marks_new_notes_and_only_records_a_first_install() {
        assert_eq!(on_launch("2.1.0", "", false, true), Launch::Record);
        assert_eq!(on_launch("2.1.0", "2.0.0", true, true), Launch::Pending);
        assert_eq!(on_launch("2.1.0", "2.0.0", true, false), Launch::None);
        assert_eq!(on_launch("2.1.0", "2.1.0", true, true), Launch::None);
        assert_eq!(on_launch("", "2.0.0", true, true), Launch::None);
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_whats_new.rs"]
mod phase2_desktop_app;
