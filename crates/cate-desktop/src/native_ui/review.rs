use super::{
    bind_button_action,
    canvas::WorkspaceCanvas,
    design::{self, Glyph},
    repository::file_path_label,
    review_session::{ReviewAction, ReviewCommitGroup, ReviewDisplay, ReviewOption, ReviewScreen},
};
use crate::native_ui::design::ui_px;
use cate_client::{ReviewDiffLine, ReviewDiffRow, ReviewDiffRows};
use cate_model::PanelId;
use cate_protocol::{
    agent_rpc::{EditDiffRequest, EditFile, RecordedEdit},
    repository_rpc::ChangeKind,
};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, MouseButton, Role,
    base::{Disableable, Selectable, StyledExt},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    div,
    prelude::*,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

/// What the canvas keeps for a Review panel beside its session's screen.
pub(super) struct ReviewView<'a> {
    pub display: ReviewDisplay,
    /// The open "Search files and terminals" field.
    pub search: Option<&'a Entity<InputState>>,
    /// Terminal panels a group's "Go to" button can show.
    pub terminals: &'a BTreeSet<PanelId>,
}

pub(super) fn render(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &ReviewView<'_>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let display = view.display;
    let query = view
        .search
        .map(|search| search.read(cx).value().trim().to_lowercase())
        .filter(|query| !query.is_empty());
    let query = query.as_deref();
    if screen.panel.as_ref() != Some(panel) {
        return div()
            .px_2()
            .text_sm()
            .child(if screen.available {
                "Select this panel to open Review."
            } else {
                "Workspace trust is required to review agent edits."
            })
            .into_any_element();
    }
    let theme = cx.theme();
    let (border, muted) = (theme.border, theme.muted_foreground);
    let sources = screen.sources.iter().enumerate().map(|(index, source)| {
        let id = source.id.clone();
        action(
            Button::new(format!("review-source-{index}"))
                .ghost()
                .xsmall()
                .label(source.label.clone())
                .selected(screen.source.as_ref() == Some(&id)),
            panel,
            cx,
            move || ReviewAction::Source(Some(id.clone())),
        )
    });
    let page = screen.page.as_ref();
    let status = screen.error.or_else(|| match page {
        None if screen.loading => Some("Loading agent edits…"),
        Some(page) if page.records.is_empty() => Some("No recorded agent edits."),
        _ => None,
    });
    let shown: Vec<&RecordedEdit> = page
        .into_iter()
        .flat_map(|page| &page.records)
        .chain(screen.retained_records())
        .filter(|record| {
            let source = source_label(screen, record);
            record
                .files
                .iter()
                .any(|file| file_matches(query, file, source))
        })
        .collect();
    let summary = page.filter(|page| !page.records.is_empty()).map(|_| {
        let mut paths = Vec::new();
        for file in shown.iter().flat_map(|record| &record.files) {
            if !paths.contains(&&file.changed.path) {
                paths.push(&file.changed.path);
            }
        }
        let count = |count: usize, one: &str, many: &str| {
            format!("{count} {}", if count == 1 { one } else { many })
        };
        format!(
            "{} · {}",
            count(paths.len(), "file", "files"),
            count(shown.len(), "edit", "edits")
        )
    });
    let sections = pull_request_groups(shown.into_iter());
    let records = sections.into_iter().map(|section| {
        let (key, heading) = match section.number {
            Some(number) => (number.to_string(), format!("Recorded for PR #{number}")),
            None => ("unknown".into(), "No recorded pull request".into()),
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(format!("review-pull-request-{key}"))
                    .role(Role::Label)
                    .aria_value(heading.clone())
                    .h(ui_px(28.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .text_xs()
                    .font_semibold()
                    .text_color(muted)
                    .child(heading),
            )
            .children(
                section
                    .subgroups
                    .into_iter()
                    .map(|group| render_group(panel, screen, view, query, &key, group, cx)),
            )
    });
    // Legacy ReviewToolbar: scope on the left, summary centered, actions right.
    let toolbar = div()
        .id("review-toolbar")
        .role(Role::Toolbar)
        .aria_label("Review actions")
        .flex_none()
        .min_h(ui_px(36.0))
        .px_2()
        .py_1()
        .flex()
        .items_center()
        .gap_2()
        .border_b_1()
        .border_color(border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(action(
                    Button::new("review-all-sources")
                        .ghost()
                        .xsmall()
                        .label("All Sources")
                        .selected(screen.source.is_none()),
                    panel,
                    cx,
                    || ReviewAction::Source(None),
                ))
                .children(sources),
        )
        .when_some(view.search, |bar, search| {
            let canvas = cx.entity().downgrade();
            let closing = panel.clone();
            bar.child(
                div().flex_1().min_w(ui_px(120.0)).child(
                    Input::new(search)
                        .id("review-search-query")
                        .aria_label("Search files and terminals")
                        .xsmall()
                        .cleanable(false),
                ),
            )
            .child(
                design::icon_button("review-search-close", Glyph::Close, "Close review search")
                    .on_click(move |_, _, cx| {
                        let _ = canvas.update(cx, |view, cx| {
                            view.close_review_search(&closing, cx);
                        });
                    }),
            )
        })
        .when_some(summary.filter(|_| view.search.is_none()), |bar, summary| {
            bar.child(
                div()
                    .id("review-summary")
                    .role(Role::Label)
                    .aria_value(summary.clone())
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(summary),
            )
        })
        .when(view.search.is_none(), |bar| {
            let canvas = cx.entity().downgrade();
            let opening = panel.clone();
            bar.child(
                design::icon_button("review-search", Glyph::Search, "Search files and terminals")
                    .on_click(move |_, window, cx| {
                        let _ = canvas.update(cx, |view, cx| {
                            view.open_review_search(&opening, window, cx);
                        });
                    }),
            )
        })
        .child(options_menu(display, cx))
        .child(action(
            Button::new("review-collapse-all")
                .ghost()
                .xsmall()
                .label("Collapse All")
                .disabled(screen.open.is_empty()),
            panel,
            cx,
            || ReviewAction::CollapseAll,
        ))
        .child(action(
            design::icon_button("review-refresh", Glyph::RotateCw, "Refresh Review")
                .disabled(screen.loading && page.is_none()),
            panel,
            cx,
            || ReviewAction::Refresh,
        ));
    let body = div()
        .id(format!("review-{}", panel.as_str()))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .pb_2()
        .overflow_y_scroll()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .when_some(status, |pane, status| {
            pane.child(
                div()
                    .id("review-status")
                    .role(Role::Label)
                    .aria_value(status)
                    .px_3()
                    .py_4()
                    .text_sm()
                    .text_color(muted)
                    .child(status),
            )
        })
        .children(records)
        .when_some(
            page.filter(|page| screen.newer || page.next.is_some()),
            |pane, page| {
                let newer_page = Arc::clone(page);
                let older_page = Arc::clone(page);
                pane.child(
                    div()
                        .flex()
                        .gap_1()
                        .px_2()
                        .pt_2()
                        .child(action(
                            Button::new("review-newer")
                                .ghost()
                                .small()
                                .label("Newer Edits")
                                .disabled(!screen.newer),
                            panel,
                            cx,
                            move || ReviewAction::Newer(Arc::clone(&newer_page)),
                        ))
                        .child(action(
                            Button::new("review-older")
                                .ghost()
                                .small()
                                .label("Older Edits")
                                .disabled(page.next.is_none()),
                            panel,
                            cx,
                            move || ReviewAction::Older(Arc::clone(&older_page)),
                        )),
                )
            },
        )
        .when(page.is_some_and(|page| page.truncated), |pane| {
            pane.child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(muted)
                    .child("Older edits have expired."),
            )
        });
    div()
        .id(format!("review-panel-{}", panel.as_str()))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(toolbar)
        .child(body)
        .into_any_element()
}

struct PullRequestGroup<'a> {
    number: Option<u32>,
    subgroups: Vec<Vec<&'a RecordedEdit>>,
}

fn pull_request_groups<'a>(
    records: impl Iterator<Item = &'a RecordedEdit>,
) -> Vec<PullRequestGroup<'a>> {
    let mut sections: BTreeMap<_, Vec<Vec<&RecordedEdit>>> = BTreeMap::new();
    for record in records {
        let subgroups = sections.entry(record.pull_request).or_default();
        if let Some(group) = subgroups
            .iter_mut()
            .find(|group| same_commit_or_conversation(group[0], record))
        {
            group.push(record);
        } else {
            subgroups.push(vec![record]);
        }
    }
    let unknown = sections.remove(&None);
    sections
        .into_iter()
        .chain(unknown.map(|subgroups| (None, subgroups)))
        .map(|(number, subgroups)| PullRequestGroup { number, subgroups })
        .collect()
}

fn same_commit_or_conversation(left: &RecordedEdit, right: &RecordedEdit) -> bool {
    match (&left.matching_commit, &right.matching_commit) {
        (Some(left), Some(right)) => left == right,
        (None, None) => left.source == right.source && left.conversation == right.conversation,
        _ => false,
    }
}

fn render_group(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &ReviewView<'_>,
    query: Option<&str>,
    bucket: &str,
    records: Vec<&RecordedEdit>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let record = records[0];
    let source = source_label(screen, record);
    let heading = match &record.matching_commit {
        Some(commit) => format!("Verified matching commit {commit}"),
        None => format!(
            "{} · {} · {}",
            record.provider.definition().display_name,
            source,
            record.conversation
        ),
    };
    let theme = cx.theme();
    let (border, muted, surface) = (theme.border, theme.muted_foreground, theme.secondary);
    let collapsed = screen.record_collapsed(record);
    let title = div()
        .id(format!("review-group-{}", record.id))
        .role(Role::Label)
        .aria_value(heading.clone())
        .flex_1()
        .min_w_0()
        .text_xs()
        .truncate()
        .child(heading);
    // Legacy group rows: a caret toggle, then the source title.
    let header = div()
        .h(ui_px(32.0))
        .pl_1()
        .pr_3()
        .flex()
        .items_center()
        .gap_1()
        .bg(surface)
        .border_b_1()
        .border_color(border)
        .text_color(muted);
    let header = match ReviewCommitGroup::for_record(record) {
        Some(group) => {
            let commit = &group.commit;
            let verb = if collapsed { "Expand" } else { "Collapse" };
            let label = record.pull_request.map_or_else(
                || format!("{verb} commit {commit}"),
                |number| format!("{verb} commit {commit} in PR #{number}"),
            );
            header
                .child(action(
                    Button::new(format!("review-commit-{bucket}-{commit}"))
                        .ghost()
                        .xsmall()
                        .icon(design::icon(if collapsed {
                            Glyph::ChevronRight
                        } else {
                            Glyph::ChevronDown
                        }))
                        .accessibility_label(label),
                    panel,
                    cx,
                    move || ReviewAction::ToggleCommit(group.clone()),
                ))
                .child(title)
        }
        None => header.child(div().w(ui_px(22.0)).flex_none()).child(title),
    };
    // Legacy "Go to <terminal>": shows the source terminal on the canvas.
    let target = record.source.panel.clone();
    let header = header.when(view.terminals.contains(&target), |header| {
        let canvas = cx.entity().downgrade();
        header.child(
            Button::new(format!("review-go-to-{}", record.id))
                .ghost()
                .xsmall()
                .label("Go to")
                .accessibility_label(format!("Go to {source}"))
                .on_click(move |_, window, cx| {
                    let _ =
                        canvas.update(cx, |view, cx| view.go_to_review_source(&target, window, cx));
                }),
        )
    });
    div()
        .flex()
        .flex_col()
        .child(header)
        .when(!collapsed, |group| {
            group.children(
                records
                    .into_iter()
                    .map(|record| render_record(panel, screen, view.display, query, record, cx)),
            )
        })
        .into_any_element()
}

/// The name a record's source terminal goes by in this panel.
fn source_label<'a>(screen: &'a ReviewScreen, record: &'a RecordedEdit) -> &'a str {
    screen
        .sources
        .iter()
        .find(|source| source.id == record.source)
        .map_or(record.source.panel.as_str(), |source| source.label.as_str())
}

/// Legacy review search: a lowercase query matches a file's path, its
/// previous path or its source terminal's name.
fn file_matches(query: Option<&str>, file: &EditFile, source: &str) -> bool {
    let Some(query) = query else {
        return true;
    };
    let matches = |text: &str| text.to_lowercase().contains(query);
    matches(&file_path_label(&file.changed.path))
        || file
            .changed
            .previous_path
            .as_ref()
            .is_some_and(|path| matches(&file_path_label(path)))
        || matches(source)
}

fn change_letter(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => "A",
        ChangeKind::Deleted => "D",
        ChangeKind::Modified => "M",
        ChangeKind::Renamed => "R",
        ChangeKind::TypeChanged => "T",
        ChangeKind::Conflicted => "C",
    }
}

fn render_record(
    panel: &PanelId,
    screen: &ReviewScreen,
    display: ReviewDisplay,
    query: Option<&str>,
    record: &RecordedEdit,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let theme = cx.theme();
    let (border, muted) = (theme.border, theme.muted_foreground);
    let source = source_label(screen, record);
    let files = record
        .files
        .iter()
        .enumerate()
        .filter(|(_, file)| file_matches(query, file, source))
        .map(|(index, file)| {
            let request = EditDiffRequest {
                record: record.id,
                path: file.changed.path.clone(),
            };
            let open = screen.open_file(&request);
            let label = file_path_label(&request.path);
            let shown = match &file.changed.previous_path {
                Some(from) => format!("{} → {label}", file_path_label(from)),
                None => label.clone(),
            };
            // Legacy file rows: caret, mono path and change letter; an open
            // row stacks its diff below.
            let row = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    design::icon(if open.is_some() {
                        Glyph::ChevronDown
                    } else {
                        Glyph::ChevronRight
                    })
                    .xsmall()
                    .flex_none()
                    .text_color(muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_family("Menlo")
                        .child(shown),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .child(change_letter(file.changed.kind)),
                );
            div()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(border)
                .child(action(
                    Button::new(format!("review-file-{}-{index}", record.id))
                        .ghost()
                        .small()
                        .w_full()
                        .pl_4()
                        .accessibility_label(label)
                        .selected(open.is_some())
                        .child(row),
                    panel,
                    cx,
                    move || ReviewAction::File(request.clone()),
                ))
                .when_some(open, |card, open| {
                    card.child(match &open.diff {
                        Some(diff) => render_diff(panel, open.page, diff, display, cx),
                        None => div()
                            .px_4()
                            .py_2()
                            .text_sm()
                            .text_color(muted)
                            .child("Loading captured diff…")
                            .into_any_element(),
                    })
                })
        });
    div().flex().flex_col().children(files).into_any_element()
}

fn render_diff(
    panel: &PanelId,
    page: usize,
    diff: &Arc<cate_protocol::agent_rpc::EditDiff>,
    display: ReviewDisplay,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let Some(fragment) = &diff.fragment else {
        return div()
            .px_4()
            .py_2()
            .text_sm()
            .text_color(muted)
            .child("This edit has no captured text.")
            .into_any_element();
    };
    let Ok(rows) = ReviewDiffRows::new(fragment) else {
        return div()
            .px_4()
            .py_2()
            .text_sm()
            .text_color(muted)
            .child("The captured diff could not be displayed.")
            .into_any_element();
    };
    let page = rows.page(page);
    let border = cx.theme().border;
    let colors = LineColors {
        muted,
        removed: cx.theme().danger.opacity(0.12),
        added: cx.theme().success.opacity(0.12),
        word: cx.theme().foreground.opacity(0.15),
    };
    let blocks = diff_blocks(&page.rows);
    let mut lines = Vec::new();
    for block in &blocks {
        match block {
            DiffBlock::Context(old, new) if display.split => lines.push(
                split_row(
                    shown(Some(*old), None, Sign::Context, None),
                    shown(Some(*new), None, Sign::Context, None),
                    display,
                    &colors,
                )
                .border_color(border),
            ),
            DiffBlock::Context(old, new) => lines.push(unified_line(
                shown(Some(*old), Some(*new), Sign::Context, None),
                display,
                &colors,
            )),
            DiffBlock::Change { removed, added } if display.split => {
                for index in 0..removed.len().max(added.len()) {
                    let (old, new) = (removed.get(index), added.get(index));
                    fn line<'a>(
                        line: Option<&ReviewDiffLine<'a>>,
                        other: Option<&ReviewDiffLine<'a>>,
                        sign: Sign,
                    ) -> ShownLine<'a> {
                        shown(line.copied(), None, sign, other.map(|other| other.text))
                    }
                    lines.push(
                        split_row(
                            line(old, new, Sign::Removed),
                            line(new, old, Sign::Added),
                            display,
                            &colors,
                        )
                        .border_color(border),
                    );
                }
            }
            DiffBlock::Change { removed, added } => {
                for (index, line) in removed.iter().enumerate() {
                    let other = added.get(index).map(|other| other.text);
                    lines.push(unified_line(
                        shown(Some(*line), None, Sign::Removed, other),
                        display,
                        &colors,
                    ));
                }
                for (index, line) in added.iter().enumerate() {
                    let other = removed.get(index).map(|other| other.text);
                    lines.push(unified_line(
                        shown(None, Some(*line), Sign::Added, other),
                        display,
                        &colors,
                    ));
                }
            }
        }
    }
    let rows = lines.into_iter();
    let from = page.page;
    let previous = from.saturating_sub(1);
    let next = from + 1;
    div()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(border)
        .when(display.split, |view| {
            view.child(
                div()
                    .flex()
                    .text_xs()
                    .text_color(muted)
                    .child(div().flex_1().px_2().child("Before"))
                    .child(div().flex_1().px_2().child("After")),
            )
        })
        .child(
            div()
                .id(("review-diff", Arc::as_ptr(diff) as usize))
                .flex()
                .flex_col()
                .when(!display.wrap, |rows| rows.overflow_x_scroll())
                .children(rows),
        )
        .when(page.page_count > 1, |view| {
            let previous_diff = Arc::clone(diff);
            let next_diff = Arc::clone(diff);
            view.child(
                div()
                    .flex()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .child(action(
                        Button::new("review-previous-rows")
                            .ghost()
                            .xsmall()
                            .label("Previous Diff Page")
                            .disabled(from == 0),
                        panel,
                        cx,
                        move || ReviewAction::Rows {
                            diff: Arc::clone(&previous_diff),
                            from,
                            to: previous,
                        },
                    ))
                    .child(action(
                        Button::new("review-next-rows")
                            .ghost()
                            .xsmall()
                            .label("Next Diff Page")
                            .disabled(next >= page.page_count),
                        panel,
                        cx,
                        move || ReviewAction::Rows {
                            diff: Arc::clone(&next_diff),
                            from,
                            to: next,
                        },
                    )),
            )
        })
        .into_any_element()
}

/// Legacy "More review options": the display toggles, checked when on.
fn options_menu(display: ReviewDisplay, cx: &Context<WorkspaceCanvas>) -> AnyElement {
    let canvas = cx.entity().downgrade();
    design::icon_button("review-options", Glyph::Settings2, "More review options")
        .dropdown_menu(move |mut menu, _, _| {
            for (option, label) in [
                (ReviewOption::Split, "Side-by-side diff"),
                (ReviewOption::WordDiff, "Word differences"),
                (ReviewOption::Wrap, "Wrap lines"),
            ] {
                let canvas = canvas.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(option.get(display))
                        .on_click(move |_, _, cx| {
                            let _ = canvas.update(cx, |view, _| {
                                view.save_review_display(option.toggled(display));
                            });
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

/// Legacy `pairLines`: context rows, and each run of removed rows with the
/// added run after it (paired index by index for word differences).
#[derive(Debug, PartialEq, Eq)]
enum DiffBlock<'a> {
    Context(ReviewDiffLine<'a>, ReviewDiffLine<'a>),
    Change {
        removed: Vec<ReviewDiffLine<'a>>,
        added: Vec<ReviewDiffLine<'a>>,
    },
}

fn diff_blocks<'a>(rows: &[ReviewDiffRow<'a>]) -> Vec<DiffBlock<'a>> {
    let mut blocks = Vec::new();
    for row in rows {
        match (row.old, row.new) {
            (Some(old), Some(new)) => blocks.push(DiffBlock::Context(old, new)),
            (old, new) => {
                let open = match blocks.last_mut() {
                    // A removed row after added rows starts a new run.
                    Some(DiffBlock::Change { added, .. }) if old.is_none() || added.is_empty() => {
                        blocks.last_mut()
                    }
                    _ => None,
                };
                let open = match open {
                    Some(block) => block,
                    None => {
                        blocks.push(DiffBlock::Change {
                            removed: Vec::new(),
                            added: Vec::new(),
                        });
                        blocks.last_mut().expect("pushed block")
                    }
                };
                let DiffBlock::Change { removed, added } = open else {
                    unreachable!("change block");
                };
                removed.extend(old);
                added.extend(new);
            }
        }
    }
    blocks
}

/// Legacy `wordHighlight`: the changed middle of `text` after the prefix and
/// suffix it shares with its paired line.
fn changed_middle(text: &str, other: &str) -> Option<Range<usize>> {
    if text == other {
        return None;
    }
    let start: usize = text
        .chars()
        .zip(other.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let end: usize = text[start..]
        .chars()
        .rev()
        .zip(other[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let range = start..text.len() - end;
    (!range.is_empty()).then_some(range)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sign {
    Context,
    Removed,
    Added,
}

struct ShownLine<'a> {
    old: Option<usize>,
    new: Option<usize>,
    sign: Sign,
    text: Option<&'a str>,
    other: Option<&'a str>,
}

fn shown<'a>(
    line: Option<ReviewDiffLine<'a>>,
    added: Option<ReviewDiffLine<'a>>,
    sign: Sign,
    other: Option<&'a str>,
) -> ShownLine<'a> {
    let (old, new) = match sign {
        Sign::Added => (None, line.or(added)),
        Sign::Removed => (line, None),
        Sign::Context => (line, added),
    };
    ShownLine {
        old: old.map(|line| line.number),
        new: new.map(|line| line.number),
        sign,
        text: line.or(added).map(|line| line_text(line.text)),
        other: other.map(line_text),
    }
}

fn line_text(text: &str) -> &str {
    text.strip_suffix('\n')
        .map_or(text, |text| text.strip_suffix('\r').unwrap_or(text))
}

struct LineColors {
    muted: gpui_kit::Hsla,
    removed: gpui_kit::Hsla,
    added: gpui_kit::Hsla,
    word: gpui_kit::Hsla,
}

fn line_body(line: &ShownLine<'_>, display: ReviewDisplay, colors: &LineColors) -> gpui_kit::Div {
    let number = |number: Option<usize>| {
        div()
            .w(ui_px(44.0))
            .flex_none()
            .px_1()
            .text_right()
            .text_color(colors.muted)
            .child(number.map(|number| number.to_string()).unwrap_or_default())
    };
    let sign = match line.sign {
        Sign::Context => " ",
        Sign::Removed => "-",
        Sign::Added => "+",
    };
    let text = line.text.unwrap_or_default().to_owned();
    let highlight = line
        .other
        .filter(|_| display.word_diff && line.sign != Sign::Context)
        .and_then(|other| changed_middle(&text, other));
    let styled = gpui_kit::StyledText::new(text).with_highlights(highlight.map(|range| {
        (
            range,
            gpui_kit::HighlightStyle {
                background_color: Some(colors.word),
                ..Default::default()
            },
        )
    }));
    div()
        .flex()
        .min_h(ui_px(20.0))
        .when(line.sign == Sign::Removed, |row| row.bg(colors.removed))
        .when(line.sign == Sign::Added, |row| row.bg(colors.added))
        .child(number(line.old))
        .when(!display.split, |row| row.child(number(line.new)))
        .child(
            div()
                .w(ui_px(14.0))
                .flex_none()
                .text_color(colors.muted)
                .child(sign),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pr_2()
                .when(!display.wrap, |text| text.whitespace_nowrap())
                .when(line.text.is_some(), |text| text.child(styled)),
        )
}

fn unified_line(line: ShownLine<'_>, display: ReviewDisplay, colors: &LineColors) -> gpui_kit::Div {
    line_body(&line, display, colors).flex_none()
}

fn split_row(
    old: ShownLine<'_>,
    new: ShownLine<'_>,
    display: ReviewDisplay,
    colors: &LineColors,
) -> gpui_kit::Div {
    let side = |line: ShownLine<'_>| {
        let number = line.old.or(line.new);
        let line = ShownLine {
            old: number,
            new: None,
            ..line
        };
        if line.text.is_none() {
            div().flex_1().min_w_0().min_h(ui_px(20.0))
        } else {
            line_body(&line, display, colors).flex_1().min_w_0()
        }
    };
    div()
        .flex()
        .flex_none()
        .child(side(old).border_r_1())
        .child(side(new))
}

fn action(
    button: Button,
    panel: &PanelId,
    cx: &Context<WorkspaceCanvas>,
    action: impl Fn() -> ReviewAction + 'static,
) -> Button {
    let panel = panel.clone();
    bind_button_action(button, cx, move |view, _, cx| {
        view.review_action(panel.clone(), action());
        cx.stop_propagation();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AgentProvider, EpochId};
    use cate_protocol::terminal_rpc::SessionId;

    #[test]
    fn diff_blocks_pair_removed_runs_with_the_added_run_after_them() {
        let line = |number, text| ReviewDiffLine { number, text };
        let row = |old: Option<ReviewDiffLine<'static>>, new| ReviewDiffRow { old, new };
        let rows = [
            row(Some(line(1, "same\n")), Some(line(1, "same\n"))),
            row(Some(line(2, "old a\n")), None),
            row(Some(line(3, "old b\n")), None),
            row(None, Some(line(2, "new a\n"))),
            row(None, Some(line(3, "added\n"))),
            row(None, Some(line(4, "more\n"))),
            row(Some(line(4, "gone\n")), None),
        ];
        assert_eq!(
            diff_blocks(&rows),
            vec![
                DiffBlock::Context(line(1, "same\n"), line(1, "same\n")),
                DiffBlock::Change {
                    removed: vec![line(2, "old a\n"), line(3, "old b\n")],
                    added: vec![line(2, "new a\n"), line(3, "added\n"), line(4, "more\n")],
                },
                DiffBlock::Change {
                    removed: vec![line(4, "gone\n")],
                    added: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn word_differences_mark_the_changed_middle_on_char_boundaries() {
        assert_eq!(changed_middle("let a = 1;", "let a = 2;"), Some(8..9));
        assert_eq!(changed_middle("grüße 1", "grüße 22"), Some(8..9));
        assert_eq!(changed_middle("same", "same"), None);
        assert_eq!(changed_middle("abc", "abxc"), None);
        assert_eq!(changed_middle("abxc", "abc"), Some(2..3));
        assert_eq!(line_text("text\r\n"), "text");
    }

    #[test]
    fn review_search_matches_paths_previous_paths_and_source_names() {
        use cate_protocol::{agent_rpc::EditCoverage, repository_rpc::ChangedFile};
        let file = EditFile {
            changed: ChangedFile {
                path: cate_protocol::file_rpc::FilePath::Utf8("src/Main.rs".into()),
                previous_path: Some(cate_protocol::file_rpc::FilePath::Utf8("old/lib.rs".into())),
                kind: ChangeKind::Renamed,
            },
            coverage: EditCoverage::Fragment,
        };
        assert!(file_matches(None, &file, "Terminal 1"));
        assert!(file_matches(Some("main"), &file, "Terminal 1"));
        assert!(file_matches(Some("old/"), &file, "Terminal 1"));
        assert!(file_matches(Some("terminal 1"), &file, "Terminal 1"));
        assert!(!file_matches(Some("readme"), &file, "Terminal 1"));
    }

    #[test]
    fn review_source_names_distinguish_selected_and_closed_generations_of_the_same_panel() {
        use super::super::review_session::ReviewSource;
        use cate_protocol::{
            agent_rpc::EditCoverage, file_rpc::FilePath, repository_rpc::ChangedFile,
        };

        let live = SessionId {
            epoch: EpochId::new("review-source-labels").unwrap(),
            panel: PanelId::new("authentication").unwrap(),
            generation: 2,
        };
        let closed = SessionId {
            generation: 1,
            ..live.clone()
        };
        let edit = |id, source: SessionId| RecordedEdit {
            id,
            source,
            provider: AgentProvider::Codex,
            conversation: "Implement authentication".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            matching_commit: None,
            files: vec![EditFile {
                changed: ChangedFile {
                    path: FilePath::Utf8("src/auth.rs".into()),
                    previous_path: None,
                    kind: ChangeKind::Modified,
                },
                coverage: EditCoverage::Fragment,
            }],
        };
        let selected = edit(2, live.clone());
        let earlier = edit(1, closed.clone());
        let mut screen = ReviewScreen::idle(true);
        screen.source = Some(live.clone());
        screen.sources = Arc::new(vec![
            ReviewSource {
                id: closed,
                label: "Earlier session".into(),
            },
            ReviewSource {
                id: live,
                label: "Implement auth".into(),
            },
        ]);

        let selected_label = source_label(&screen, &selected);
        let earlier_label = source_label(&screen, &earlier);
        assert_eq!(selected_label, "Implement auth");
        assert_eq!(earlier_label, "Earlier session");
        assert!(file_matches(
            Some("implement auth"),
            &selected.files[0],
            selected_label
        ));
        assert!(!file_matches(
            Some("earlier session"),
            &selected.files[0],
            selected_label
        ));
        assert!(file_matches(
            Some("earlier session"),
            &earlier.files[0],
            earlier_label
        ));
    }

    #[test]
    fn review_display_defaults_and_toggles_like_legacy() {
        let display = ReviewDisplay::default();
        assert!(!display.split && display.word_diff && !display.wrap);
        let display = ReviewOption::WordDiff.toggled(ReviewOption::Split.toggled(display));
        assert!(ReviewOption::Split.get(display) && !ReviewOption::WordDiff.get(display));
        assert!(!ReviewOption::Wrap.get(display));
    }

    #[test]
    fn the_review_wrap_menu_action_toggles_only_its_checked_state() {
        let options = ReviewDisplay {
            split: true,
            word_diff: false,
            wrap: true,
        };
        assert!(ReviewOption::Wrap.get(options));
        let next = ReviewOption::Wrap.toggled(options);
        assert!(!ReviewOption::Wrap.get(next));
        assert!(ReviewOption::Split.get(next));
        assert!(!ReviewOption::WordDiff.get(next));
        assert_eq!(ReviewOption::Wrap.toggled(next), options);
    }

    #[test]
    fn captured_pull_request_groups_commits_and_explicit_unknown_edits() {
        let fixture = RecordedEdit {
            id: 7,
            source: SessionId {
                epoch: EpochId::new("review-grouping").unwrap(),
                panel: PanelId::new("source").unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex,
            conversation: "first".into(),
            turn: None,
            pull_request: Some(42),
            source_title: None,
            matching_commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
            files: Vec::new(),
        };
        let edit = |id, pull_request, matching_commit: Option<&str>| RecordedEdit {
            id,
            pull_request,
            matching_commit: matching_commit.map(str::to_owned),
            ..fixture.clone()
        };
        let commit = fixture.matching_commit.as_deref();
        let records = [
            fixture.clone(),
            edit(6, None, commit),
            edit(
                5,
                Some(42),
                Some("fedcba9876543210fedcba9876543210fedcba98"),
            ),
            edit(4, Some(41), commit),
            edit(3, Some(42), commit),
            edit(2, Some(42), None),
            edit(1, Some(42), None),
        ];
        let sections: Vec<_> = pull_request_groups(records.iter())
            .into_iter()
            .map(|section| {
                (
                    section.number,
                    section
                        .subgroups
                        .into_iter()
                        .map(|group| {
                            group
                                .into_iter()
                                .map(|record| record.id)
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            sections,
            vec![
                (Some(41), vec![vec![4]]),
                (Some(42), vec![vec![7, 3], vec![5], vec![2, 1]]),
                (None, vec![vec![6]]),
            ]
        );
    }

    #[test]
    fn current_review_groups_matching_commits_beside_uncommitted_edits() {
        let source = SessionId {
            epoch: EpochId::new("review-current-groups").unwrap(),
            panel: PanelId::new("source-one").unwrap(),
            generation: 1,
        };
        let uncommitted = RecordedEdit {
            id: 1,
            source,
            provider: AgentProvider::Codex,
            conversation: "first conversation".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            matching_commit: None,
            files: Vec::new(),
        };
        let committed = RecordedEdit {
            id: 2,
            matching_commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
            ..uncommitted.clone()
        };
        let another_source = RecordedEdit {
            id: 3,
            source: SessionId {
                panel: PanelId::new("source-two").unwrap(),
                ..committed.source.clone()
            },
            conversation: "another conversation".into(),
            ..committed.clone()
        };
        let sections = pull_request_groups([&uncommitted, &committed, &another_source].into_iter());
        let [ordinary] = sections.as_slice() else {
            panic!("the records share one Review section")
        };
        assert_eq!(ordinary.number, None);
        assert_eq!(
            ordinary.subgroups,
            [vec![&uncommitted], vec![&committed, &another_source]]
        );
    }
}
