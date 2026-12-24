use super::{
    bind_button_action,
    canvas::WorkspaceCanvas,
    design::{self, Glyph, MenuButton, MenuRow},
    repository::file_path_label,
    review_session::{ReviewAction, ReviewCommitGroup, ReviewDisplay, ReviewOption, ReviewScreen},
};
use crate::native_ui::design::ui_px;
use cate_client::{ReviewDiffLine, ReviewDiffRow, ReviewDiffRows};
use cate_model::{AgentProvider, PanelId};
use cate_protocol::{
    agent_rpc::{EditDiffRequest, EditFile, EditSection, RecordedEdit},
    repository_rpc::ChangeKind,
};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, MouseButton, Role,
    base::{Disableable, Selectable, StyledExt},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    div,
    prelude::*,
};
use std::{collections::BTreeSet, ops::Range, sync::Arc};

/// What the canvas keeps for a Review panel beside its session's screen.
pub(super) struct ReviewView<'a> {
    pub display: ReviewDisplay,
    /// The agents a review can start with now.
    pub agents: Option<&'a [AgentProvider]>,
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
    let theme = cx.theme();
    let (border, muted, danger) = (theme.border, theme.muted_foreground, theme.danger);
    if screen.panel.as_ref() != Some(panel) {
        return div()
            .id("review-status")
            .role(Role::Status)
            .p_4()
            .text_xs()
            .text_color(muted)
            .child(if screen.available {
                "Loading recorded changes"
            } else {
                "Workspace trust is required to review agent edits."
            })
            .into_any_element();
    }
    let page = screen.page.as_ref();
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
    let scope = screen.source.as_ref().map(|source| {
        screen
            .sources
            .iter()
            .find(|row| row.id == *source)
            .map_or("This terminal", |row| row.label.as_str())
    });
    let summary = page.map(|_| {
        let mut paths = Vec::new();
        let mut sources = Vec::new();
        for record in &shown {
            if !sources.contains(&&record.source) {
                sources.push(&record.source);
            }
            for file in &record.files {
                if !paths.contains(&&file.changed.path) {
                    paths.push(&file.changed.path);
                }
            }
        }
        let count = |count: usize, one: &str, many: &str| {
            format!("{count} {}", if count == 1 { one } else { many })
        };
        let files = format!(
            "{} · {}",
            count(paths.len(), "file", "files"),
            count(shown.len(), "edit", "edits")
        );
        match scope {
            Some(_) => files,
            None => format!(
                "{} · {files}",
                count(sources.len(), "terminal", "terminals")
            ),
        }
    });
    let groups = groups(shown.iter().copied())
        .into_iter()
        .map(|group| render_group(panel, screen, view, query, group, cx));
    // Electron ReviewToolbar: scope on the left, summary centered, actions right.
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
                .items_center()
                .child(scope_chip(panel, screen, view, scope, cx)),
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
        .child(review_with_menu(panel, screen, view.agents, cx))
        .child(options_menu(panel, display, !screen.open.is_empty(), cx));
    let empty = (page.is_some() && screen.error.is_none() && shown.is_empty()).then(|| {
        let (title, detail) = if query.is_some() {
            (
                "No matching changes",
                "Try another file path or terminal name.",
            )
        } else if scope.is_some() {
            (
                "No matching changes",
                "Clear the review scope to see all recorded edits.",
            )
        } else {
            (
                "No recorded changes yet",
                "Recorded agent edits will appear here.",
            )
        };
        div()
            .id("review-empty")
            .role(Role::Status)
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .px_6()
            .py_8()
            .child(design::icon(Glyph::GitCompare).text_color(muted))
            .child(
                div()
                    .id("review-empty-title")
                    .role(Role::Label)
                    .aria_value(title)
                    .text_sm()
                    .font_medium()
                    .child(title),
            )
            .child(div().text_xs().text_color(muted).child(detail))
    });
    let body = div()
        .id(format!("review-{}", panel.as_str()))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .when(page.is_none() && screen.error.is_none(), |pane| {
            pane.child(
                div()
                    .id("review-status")
                    .role(Role::Status)
                    .p_4()
                    .text_xs()
                    .text_color(muted)
                    .child("Loading recorded changes"),
            )
        })
        .when_some(empty, |pane, empty| pane.child(empty))
        .children(groups);
    let history = page.filter(|page| screen.history_page > 0 || page.next.is_some());
    div()
        .id(format!("review-panel-{}", panel.as_str()))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(toolbar)
        .when_some(screen.error, |pane, error| {
            pane.child(
                div()
                    .id("review-error")
                    .role(Role::Alert)
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .text_color(danger)
                    .child(error)
                    .child(action(
                        Button::new("review-retry")
                            .link()
                            .xsmall()
                            .label("Retry")
                            .disabled(screen.loading),
                        panel,
                        cx,
                        || ReviewAction::Refresh,
                    )),
            )
        })
        .child(body)
        .when_some(history, |pane, page| {
            let newer = Arc::clone(page);
            let older = Arc::clone(page);
            pane.child(pagination(
                "edit history page",
                screen.history_page,
                None,
                page.next.is_some(),
                cx,
                (panel, move || ReviewAction::Newer(Arc::clone(&newer))),
                (panel, move || ReviewAction::Older(Arc::clone(&older))),
            ))
        })
        .into_any_element()
}

/// Electron's review scope chip: pick a source terminal, its title (or "All
/// terminals"), and a clear button while scoped.
fn scope_chip(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &ReviewView<'_>,
    scope: Option<&str>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let theme = cx.theme();
    let canvas = cx.entity().downgrade();
    let sources = Arc::clone(&screen.sources);
    let selected = screen.source.clone();
    let picking = panel.clone();
    let button = design::icon_button(
        "review-scope-pick",
        Glyph::Terminal,
        "Select source terminal",
    )
    .xsmall()
    .disabled(screen.sources.is_empty());
    let pick = MenuButton::new(
        button,
        format!("review-scope-menu-{}", panel.as_str()),
        "Select source terminal",
        move |_, _| {
            let rows = sources.iter().enumerate().map(|(index, source)| {
                let (canvas, panel, id) = (canvas.clone(), picking.clone(), source.id.clone());
                MenuRow::new(
                    format!("source-{index}"),
                    source.label.clone(),
                    move |_, _, cx| {
                        let _ = canvas.update(cx, |view, _| {
                            view.review_action(
                                panel.clone(),
                                ReviewAction::Source(Some(id.clone())),
                            );
                        });
                    },
                )
                .checked(selected.as_ref() == Some(&source.id))
            });
            vec![rows.collect()]
        },
    )
    .start();
    let label = scope.unwrap_or("All terminals").to_owned();
    let live = screen
        .source
        .as_ref()
        .map(|source| source.panel.clone())
        .filter(|target| view.terminals.contains(target));
    let title = match live {
        Some(target) => {
            let canvas = cx.entity().downgrade();
            Button::new("review-scope-label")
                .ghost()
                .xsmall()
                .label(label.clone())
                .accessibility_label(format!("Go to {label}"))
                .on_click(move |_, window, cx| {
                    let _ =
                        canvas.update(cx, |view, cx| view.go_to_review_source(&target, window, cx));
                })
                .into_any_element()
        }
        None => div()
            .id("review-scope-label")
            .role(Role::Label)
            .aria_value(label.clone())
            .min_w_0()
            .px_1p5()
            .truncate()
            .child(label.clone())
            .into_any_element(),
    };
    div()
        .min_w_0()
        .max_w_full()
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_xs()
        .child(pick)
        .child(title)
        .when(scope.is_some(), |chip| {
            chip.child(action(
                design::icon_button(
                    "review-scope-clear",
                    Glyph::Close,
                    "Show all recorded edits",
                )
                .xsmall()
                .accessibility_label(format!("Clear review scope: {label}")),
                panel,
                cx,
                || ReviewAction::Source(None),
            ))
        })
        .into_any_element()
}

/// Electron `Pagination`: previous and next icons around "page / count".
fn pagination(
    label: &str,
    page: usize,
    count: Option<usize>,
    has_next: bool,
    cx: &Context<WorkspaceCanvas>,
    previous: (&PanelId, impl Fn() -> ReviewAction + 'static),
    next: (&PanelId, impl Fn() -> ReviewAction + 'static),
) -> AnyElement {
    let theme = cx.theme();
    let shown = match count {
        Some(count) => format!("{} / {count}", page + 1),
        None => (page + 1).to_string(),
    };
    div()
        .id(format!("review-{}", label.replace(' ', "-")))
        .role(Role::Navigation)
        .aria_label(label.to_owned())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap_3()
        .px_2()
        .py_1()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_xs()
        .child(action(
            design::icon_button(
                format!("review-previous-{label}"),
                Glyph::ChevronLeft,
                format!("Previous {label}"),
            )
            .xsmall()
            .disabled(page == 0),
            previous.0,
            cx,
            previous.1,
        ))
        .child(div().child(shown))
        .child(action(
            design::icon_button(
                format!("review-next-{label}"),
                Glyph::ChevronRight,
                format!("Next {label}"),
            )
            .xsmall()
            .disabled(!has_next),
            next.0,
            cx,
            next.1,
        ))
        .into_any_element()
}

/// Records in history order, each joined to the first group sharing its pull
/// request and its matching commit (or, uncommitted, its source and
/// conversation).
fn groups<'a>(records: impl Iterator<Item = &'a RecordedEdit>) -> Vec<Vec<&'a RecordedEdit>> {
    let mut groups: Vec<Vec<&RecordedEdit>> = Vec::new();
    for record in records {
        if let Some(group) = groups.iter_mut().find(|group| {
            group[0].pull_request == record.pull_request
                && same_commit_or_conversation(group[0], record)
        }) {
            group.push(record);
        } else {
            groups.push(vec![record]);
        }
    }
    groups
}

fn same_commit_or_conversation(left: &RecordedEdit, right: &RecordedEdit) -> bool {
    match (left.commit(), right.commit()) {
        (Some(left), Some(right)) => left.id == right.id,
        (None, None) => left.source == right.source && left.conversation == right.conversation,
        _ => false,
    }
}

fn render_group(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &ReviewView<'_>,
    query: Option<&str>,
    records: Vec<&RecordedEdit>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let record = records[0];
    let source = source_label(screen, record).to_owned();
    let theme = cx.theme();
    let (border, muted, surface) = (theme.border, theme.muted_foreground, theme.secondary);
    let collapsed = screen.record_collapsed(record);
    // Electron ReviewTree group rows: a caret, the terminal title (a Go to
    // button while the terminal is open), then the short commit and PR.
    let target = record.source.panel.clone();
    let title = if view.terminals.contains(&target) {
        let canvas = cx.entity().downgrade();
        Button::new(format!("review-go-to-{}", record.id))
            .ghost()
            .xsmall()
            .label(source.clone())
            .accessibility_label(format!("Go to {source}"))
            .on_click(move |_, window, cx| {
                let _ = canvas.update(cx, |view, cx| view.go_to_review_source(&target, window, cx));
            })
            .into_any_element()
    } else {
        div()
            .id(format!("review-group-{}", record.id))
            .role(Role::Label)
            .aria_value(source.clone())
            .px_1()
            .truncate()
            .child(source.clone())
            .into_any_element()
    };
    let commit = ReviewCommitGroup::for_record(record);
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
        .text_xs()
        .text_color(muted);
    let header = match commit.clone() {
        Some(group) => {
            let verb = if collapsed { "Expand" } else { "Collapse" };
            let label = record.pull_request.map_or_else(
                || format!("{verb} commit {}", group.commit),
                |number| format!("{verb} commit {} in PR #{number}", group.commit),
            );
            header.child(action(
                Button::new(format!(
                    "review-commit-{}-{}",
                    record.pull_request.unwrap_or_default(),
                    group.commit
                ))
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
        }
        None => header.child(div().w(ui_px(22.0)).flex_none()),
    };
    let header = header
        .child(div().flex_1().min_w_0().flex().items_center().child(title))
        .when_some(commit, |header, group| {
            let short: String = group.commit.chars().take(7).collect();
            header.child(
                div()
                    .id(format!("review-commit-hash-{}", record.id))
                    .role(Role::Label)
                    .aria_value(short.clone())
                    .flex_none()
                    .child(short),
            )
        })
        .when_some(record.pull_request, |header, number| {
            let label = format!("PR #{number}");
            header.child(
                div()
                    .id(format!("review-pull-request-{}", record.id))
                    .role(Role::Label)
                    .aria_value(label.clone())
                    .flex_none()
                    .child(label),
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
                page: 0,
            };
            let open = screen.open_file(&request);
            let label = file_path_label(&request.path);
            let shown = match &file.changed.previous_path {
                Some(from) => format!("{} → {label}", file_path_label(from)),
                None => label.clone(),
            };
            let small = |text: String| {
                div()
                    .flex_none()
                    .max_w(ui_px(128.0))
                    .truncate()
                    .text_size(ui_px(10.0))
                    .text_color(muted)
                    .child(text)
            };
            let state = file.commit.is_some() || file.uncommitted;
            let state = state.then(|| small(edit_state(file)));
            let captured = record.created_at.and_then(edit_time).map(small);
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
                .children(state)
                .children(captured)
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .child(change_letter(file.changed.kind)),
                )
                .children(
                    file.additions
                        .map(|lines| line_count("+", lines.into(), theme.success)),
                )
                .children(
                    file.deletions
                        .map(|lines| line_count("−", lines.into(), theme.danger)),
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
                            .child("Loading recorded diff…")
                            .into_any_element(),
                    })
                })
        });
    div().flex().flex_col().children(files).into_any_element()
}

/// Where Git has the change: `hash · message`, or not in a commit.
fn edit_state(file: &EditFile) -> String {
    match &file.commit {
        Some(commit) => {
            let short = commit.id.get(..7).unwrap_or(&commit.id);
            match &commit.message {
                Some(message) => format!("{short} · {message}"),
                None => short.to_owned(),
            }
        }
        None if file.uncommitted => "Uncommitted edit".into(),
        None => "Recorded edit".into(),
    }
}

/// A short date and time in the time zone of this Mac.
fn edit_time(at: i64) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(at).ok()?;
    let at = at.to_zoned(jiff::tz::TimeZone::system());
    Some(at.strftime("%-m/%-d/%y, %-I:%M %p").to_string())
}

fn line_count(sign: &str, lines: u64, color: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .flex_none()
        .text_size(ui_px(10.0))
        .text_color(color)
        .child(format!("{sign}{lines}"))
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
            .child("No patch was reported for this file.")
            .into_any_element();
    };
    let Ok(rows) = ReviewDiffRows::new(fragment) else {
        return div()
            .px_4()
            .py_2()
            .text_sm()
            .text_color(muted)
            .child("Could not load this recorded edit.")
            .into_any_element();
    };
    let border = cx.theme().border;
    let colors = LineColors {
        muted,
        removed: cx.theme().danger.opacity(0.12),
        added: cx.theme().success.opacity(0.12),
        word: cx.theme().foreground.opacity(0.15),
    };
    let mut lines = Vec::new();
    for (header, rows) in hunks(rows.page(0).rows, &diff.sections) {
        lines.extend(header.map(|header| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .border_y_1()
                .border_color(border)
                .bg(cx.theme().secondary)
                .text_color(muted)
                .child(header)
        }));
        for block in &diff_blocks(&rows) {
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
    }
    let rows = lines.into_iter();
    let from = page;
    let previous = from.saturating_sub(1);
    let next = from + 1;
    let pages = diff.pages as usize;
    div()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(border)
        .child(
            div()
                .id(("review-diff", Arc::as_ptr(diff) as usize))
                .flex()
                .flex_col()
                .when(!display.wrap, |rows| rows.overflow_x_scroll())
                .children(rows),
        )
        .when(pages > 1, |view| {
            let previous_diff = Arc::clone(diff);
            let next_diff = Arc::clone(diff);
            view.child(pagination(
                "diff page",
                from,
                Some(pages),
                next < pages,
                cx,
                (panel, move || ReviewAction::Rows {
                    diff: Arc::clone(&previous_diff),
                    from,
                    to: previous,
                }),
                (panel, move || ReviewAction::Rows {
                    diff: Arc::clone(&next_diff),
                    from,
                    to: next,
                }),
            ))
        })
        .into_any_element()
}

/// Legacy "Review with…": the picked agent reviews the shown scope in a new
/// terminal or one that is already open.
fn review_with_menu(
    panel: &PanelId,
    screen: &ReviewScreen,
    agents: Option<&[AgentProvider]>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let canvas = cx.entity().downgrade();
    let recorded = screen
        .page
        .as_ref()
        .is_some_and(|page| !page.records.is_empty());
    let (panel, source) = (panel.clone(), screen.source.clone());
    let choices = agents.map(<[_]>::to_vec).unwrap_or_default();
    let button = design::icon_button("review-with", Glyph::Terminal, "Review with…")
        .disabled(agents.is_none() || !recorded || screen.error.is_some());
    MenuButton::new(
        button,
        format!("review-with-menu-{}", panel.as_str()),
        "Review with…",
        move |_, _| {
            if choices.is_empty() {
                return vec![vec![MenuRow::note("No agent CLI has Cate integration on")]];
            }
            let rows = choices.iter().map(|&provider| {
                let (canvas, panel, source) = (canvas.clone(), panel.clone(), source.clone());
                let name = provider.definition().display_name;
                MenuRow::new(
                    provider.as_str(),
                    format!("Review with {name}"),
                    move |_, window, cx| {
                        let _ = canvas.update(cx, |view, cx| {
                            view.review_with_agent(&panel, provider, source.clone(), window, cx);
                        });
                    },
                )
            });
            vec![rows.collect()]
        },
    )
    .into_any_element()
}

/// Electron "More review options": the display toggles, checked when on,
/// then "Collapse all files".
fn options_menu(
    panel: &PanelId,
    display: ReviewDisplay,
    expanded: bool,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let canvas = cx.entity().downgrade();
    let panel = panel.clone();
    let button = design::icon_button("review-options", Glyph::Ellipsis, "More review options");
    MenuButton::new(
        button,
        format!("review-options-menu-{}", panel.as_str()),
        "More review options",
        move |_, _| {
            let options = [
                (ReviewOption::Split, "Side-by-side diff"),
                (ReviewOption::WordDiff, "Word differences"),
                (ReviewOption::Wrap, "Wrap lines"),
            ];
            let options = options.map(|(option, label)| {
                let (canvas, panel) = (canvas.clone(), panel.clone());
                MenuRow::new(label, label, move |_, _, cx| {
                    let _ = canvas.update(cx, |view, cx| {
                        view.toggle_review_display(&panel, option, cx);
                    });
                })
                .checked(option.get(display))
            });
            let (canvas, panel) = (canvas.clone(), panel.clone());
            let collapse = MenuRow::new("collapse", "Collapse all files", move |_, _, cx| {
                let _ = canvas.update(cx, |view, _| {
                    view.review_action(panel.clone(), ReviewAction::CollapseAll);
                });
            })
            .enabled(expanded);
            vec![options.into(), vec![collapse]]
        },
    )
    .into_any_element()
}

/// The rows of each hunk, their lines numbered as in the file, below a header
/// with its place. A fragment has no place: it is one hunk without a header,
/// and its lines get number zero, which is not shown.
fn hunks<'a>(
    rows: Vec<ReviewDiffRow<'a>>,
    sections: &[EditSection],
) -> Vec<(Option<String>, Vec<ReviewDiffRow<'a>>)> {
    let mut hunks: Vec<(Option<&EditSection>, Vec<ReviewDiffRow<'a>>)> = Vec::new();
    let (mut old, mut new) = (0, 0);
    let mut sections = sections.iter().peekable();
    for mut row in rows {
        // `old` and `new` count the lines above this row.
        let section = sections.next_if(|next| (next.old, next.new) == (old, new));
        if section.is_some() || hunks.is_empty() {
            hunks.push((section, Vec::new()));
        }
        let (section, rows) = hunks.last_mut().expect("a hunk was pushed");
        if let Some(line) = &mut row.old {
            line.number = section.map_or(0, |section| {
                (section.old_start + old - section.old) as usize
            });
            old += 1;
        }
        if let Some(line) = &mut row.new {
            line.number = section.map_or(0, |section| {
                (section.new_start + new - section.new) as usize
            });
            new += 1;
        }
        rows.push(row);
    }
    let headed = hunks.into_iter().map(|(section, rows)| {
        let header = section.map(|section| {
            let old = rows.iter().filter(|row| row.old.is_some()).count();
            let new = rows.iter().filter(|row| row.new.is_some()).count();
            format!(
                "@@ -{},{old} +{},{new} @@",
                section.old_start, section.new_start
            )
        });
        (header, rows)
    });
    headed.collect()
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
            .children(
                number
                    .filter(|number| *number > 0)
                    .map(|number| number.to_string()),
            )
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
    use crate::native_ui::review_session::ReviewDisplays;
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
    fn hunks_take_their_header_and_line_numbers_from_their_place() {
        let line = |number| {
            Some(ReviewDiffLine {
                number,
                text: "x\n",
            })
        };
        let row = |old, new| ReviewDiffRow { old, new };
        // One added line of a first hunk, then a changed one of a second.
        let rows = vec![
            row(None, line(1)),
            row(line(1), None),
            row(None, line(2)),
            row(line(2), line(3)),
        ];
        let section = |old, new, old_start, new_start| EditSection {
            old,
            new,
            old_start,
            new_start,
        };
        assert_eq!(
            hunks(rows.clone(), &[section(0, 0, 7, 8), section(0, 1, 40, 41)]),
            [
                (Some("@@ -7,0 +8,1 @@".into()), vec![row(None, line(8))]),
                (
                    Some("@@ -40,2 +41,2 @@".into()),
                    vec![
                        row(line(40), None),
                        row(None, line(41)),
                        row(line(41), line(42)),
                    ]
                ),
            ]
        );
        let fragment = hunks(rows, &[]);
        assert_eq!(fragment.len(), 1);
        assert!(fragment[0].0.is_none());
        assert_eq!(fragment[0].1[3], row(line(0), line(0)));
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
            additions: None,
            deletions: None,
            commit: None,
            uncommitted: false,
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
            provider: AgentProvider::Codex.into(),
            conversation: "Implement authentication".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            created_at: None,
            files: vec![EditFile {
                changed: ChangedFile {
                    path: FilePath::Utf8("src/auth.rs".into()),
                    previous_path: None,
                    kind: ChangeKind::Modified,
                },
                coverage: EditCoverage::Fragment,
                additions: None,
                deletions: None,
                commit: None,
                uncommitted: false,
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
    fn two_review_panels_keep_different_displays() {
        let [first, second] = ["first", "second"].map(|id| PanelId::new(id).unwrap());
        let mut displays = ReviewDisplays::default();
        displays.toggle(&first, ReviewOption::Split);
        displays.toggle(&second, ReviewOption::Wrap);
        displays.toggle(&second, ReviewOption::WordDiff);
        assert_eq!(
            displays.get(&first),
            ReviewDisplay {
                split: true,
                word_diff: true,
                wrap: false,
            }
        );
        assert_eq!(
            displays.get(&second),
            ReviewDisplay {
                split: false,
                word_diff: false,
                wrap: true,
            }
        );
        let untouched = PanelId::new("third").unwrap();
        assert_eq!(displays.get(&untouched), ReviewDisplay::default());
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

    fn committed(id: Option<&str>) -> Vec<EditFile> {
        vec![EditFile {
            changed: cate_protocol::repository_rpc::ChangedFile {
                path: cate_protocol::file_rpc::FilePath::Utf8("fixture.txt".into()),
                previous_path: None,
                kind: ChangeKind::Modified,
            },
            coverage: cate_protocol::agent_rpc::EditCoverage::Fragment,
            additions: None,
            deletions: None,
            commit: id.map(|id| cate_protocol::agent_rpc::EditCommit {
                id: id.into(),
                message: None,
                date: None,
            }),
            uncommitted: false,
        }]
    }

    #[test]
    fn review_groups_join_records_of_one_pull_request_and_commit_in_history_order() {
        let fixture = RecordedEdit {
            id: 7,
            source: SessionId {
                epoch: EpochId::new("review-grouping").unwrap(),
                panel: PanelId::new("source").unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "first".into(),
            turn: None,
            pull_request: Some(42),
            source_title: None,
            created_at: None,
            files: committed(Some("0123456789abcdef0123456789abcdef01234567")),
        };
        let edit = |id, pull_request, matching_commit: Option<&str>| RecordedEdit {
            id,
            pull_request,
            files: committed(matching_commit),
            ..fixture.clone()
        };
        let commit = Some("0123456789abcdef0123456789abcdef01234567");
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
        let groups: Vec<Vec<u64>> = groups(records.iter())
            .into_iter()
            .map(|group| group.into_iter().map(|record| record.id).collect())
            .collect();
        assert_eq!(groups, [vec![7, 3], vec![6], vec![5], vec![4], vec![2, 1]]);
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
            provider: AgentProvider::Codex.into(),
            conversation: "first conversation".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            created_at: None,
            files: committed(None),
        };
        let committed = RecordedEdit {
            id: 2,
            files: committed(Some("0123456789abcdef0123456789abcdef01234567")),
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
        assert_eq!(
            groups([&uncommitted, &committed, &another_source].into_iter()),
            [vec![&uncommitted], vec![&committed, &another_source]]
        );
    }
}
