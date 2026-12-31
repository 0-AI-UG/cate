use super::{
    StatefulButton,
    agent_spawn::agent_logo,
    bind_button_action,
    canvas::WorkspaceCanvas,
    design::{self, ActiveCateTheme, Glyph, MenuButton, MenuRow, Tipped},
    repository::file_path_label,
    review_session::{
        DiffState, OpenDiff, ReviewAction, ReviewDisplay, ReviewOption, ReviewScreen,
    },
    review_tree::{FileEdit, Row, RowKey, RowKind, Tree, TreeKey},
};
use crate::native_ui::design::ui_px;
use cate_client::{ReviewDiffLine, ReviewDiffRow, ReviewDiffRows, review_hunks};
use cate_model::{AgentProvider, PanelId};
use cate_protocol::agent_rpc::{EditCoverage, EditFile, RecordedEdit};
use gpui_kit::{
    AccessibleAction, AnyElement, App, Context, Entity, FocusHandle, IntoElement, KeyBinding,
    KeyDownEvent, ListState, MouseButton, Role, actions,
    base::{Disableable, StyledExt, TextSelection},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputState},
        spinner::Spinner,
    },
    div, img, list,
    prelude::*,
    px,
};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

mod selection;

/// What the canvas keeps for a Review panel beside its session's screen.
pub(super) struct ReviewView<'a> {
    /// Inside a Canvas node, where the bar is lower.
    pub compact: bool,
    pub display: ReviewDisplay,
    /// The agents a review can start with now.
    pub agents: Option<&'a [AgentProvider]>,
    /// The open "Search files and terminals" field.
    pub search: Option<&'a Entity<InputState>>,
    /// The open terminals and the names on their tabs.
    pub terminals: &'a BTreeMap<PanelId, String>,
    /// The canvas area it is of, as its scope says it.
    pub area: Option<String>,
    /// What matches the search, and how far its rows are scrolled.
    pub tree: &'a Tree,
    pub list: &'a ListState,
    pub focus: &'a FocusHandle,
}

/// The text the search field asks for, when it asks for one.
pub(super) fn query(search: Option<&Entity<InputState>>, cx: &App) -> Option<String> {
    search
        .map(|search| search.read(cx).value().trim().to_lowercase())
        .filter(|query| !query.is_empty())
}

actions!(
    cate_review,
    [
        NextRow,
        PreviousRow,
        FirstRow,
        LastRow,
        OpenRow,
        CloseRow,
        PressRow,
        RefreshReview
    ]
);

const TREE_CONTEXT: &str = "CateReviewTree";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", NextRow, Some(TREE_CONTEXT)),
        KeyBinding::new("up", PreviousRow, Some(TREE_CONTEXT)),
        KeyBinding::new("home", FirstRow, Some(TREE_CONTEXT)),
        KeyBinding::new("end", LastRow, Some(TREE_CONTEXT)),
        KeyBinding::new("right", OpenRow, Some(TREE_CONTEXT)),
        KeyBinding::new("left", CloseRow, Some(TREE_CONTEXT)),
        KeyBinding::new("enter", PressRow, Some(TREE_CONTEXT)),
        KeyBinding::new("space", PressRow, Some(TREE_CONTEXT)),
    ]);
}

/// Hands an action of the keys to the tree of `panel`.
fn on_tree_key<A: gpui_kit::Action>(
    panel: &PanelId,
    key: TreeKey,
    cx: &Context<WorkspaceCanvas>,
) -> impl Fn(&A, &mut gpui_kit::Window, &mut App) + 'static {
    let panel = panel.clone();
    cx.listener(move |view, _: &A, _, cx| view.review_key(&panel, key, cx))
}

pub(super) fn render(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &ReviewView<'_>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let display = view.display;
    let theme = cx.theme();
    let (border, muted, danger) = (theme.border, theme.muted_foreground, theme.danger);
    let secondary = cx.cate().app.text_secondary;
    if screen.panel.as_ref() != Some(panel) {
        return div()
            .id("review-status")
            .role(Role::Status)
            .p_4()
            .text_xs()
            .text_color(muted)
            .child("Workspace trust is required to review agent edits.")
            .into_any_element();
    }
    let scope = screen.source.as_ref().map(|source| {
        let listed = || screen.sources.iter().find(|row| row.panel == *source);
        match view.terminals.get(source) {
            Some(title) => title.as_str(),
            None => listed().map_or("This terminal", |row| row.label.as_str()),
        }
    });
    let summary = (screen.loaded && !screen.loading).then(|| {
        let count = |count: usize, one: &str, many: &str| {
            format!("{count} {}", if count == 1 { one } else { many })
        };
        let files = format!(
            "{} · {}",
            count(view.tree.files, "file", "files"),
            count(view.tree.edits, "edit", "edits")
        );
        match scope {
            Some(_) => files,
            None => format!(
                "{} · {files}",
                count(view.tree.terminals, "terminal", "terminals")
            ),
        }
    });
    // Electron ReviewToolbar: scope on the left, summary centered, actions right.
    let toolbar = div()
        .id("review-toolbar")
        .role(Role::Toolbar)
        .aria_label("Review actions")
        .flex_none()
        .min_h(ui_px(if view.compact { 26.0 } else { 36.0 }))
        .px(ui_px(if view.compact { 2.0 } else { 6.0 }))
        .bg(cx.cate().app.surface[1])
        .flex()
        .items_center()
        .gap_2()
        .border_b(crate::native_ui::design::HAIRLINE)
        .border_color(border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(scope_chip(
                    panel,
                    screen,
                    view,
                    scope.or(view.area.as_deref()),
                    cx,
                )),
        )
        .when_some(view.search, |bar, search| {
            let canvas = cx.entity().downgrade();
            let (closing, escaping) = (panel.clone(), panel.clone());
            bar.child(
                div()
                    .flex_1()
                    .min_w(ui_px(120.0))
                    .capture_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            view.close_review_search(&escaping, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        Input::new(search)
                            .id("review-search-query")
                            .aria_label("Search files and terminals")
                            .xsmall()
                            .cleanable(false),
                    ),
            )
            .child(
                design::icon_button("review-search-close", Glyph::Close, "Close review search")
                    .on_click(move |_, window, cx| {
                        let _ = canvas.update(cx, |view, cx| {
                            view.close_review_search(&closing, window, cx);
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
        .when(screen.loading && view.search.is_none(), |bar| {
            bar.child(
                div()
                    .id("review-loading")
                    .role(Role::Status)
                    .aria_label("Loading changes")
                    .flex_none()
                    .child(Spinner::new().with_size(px(14.0))),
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
        .child(options_menu(
            panel,
            display,
            screen.folds.any_file_open(),
            cx,
        ));
    let empty =
        (screen.loaded && !screen.loading && screen.error.is_none() && view.tree.rows.is_empty())
            .then(|| {
                let (title, detail) = if view
                    .search
                    .is_some_and(|search| !search.read(cx).value().trim().is_empty())
                {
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
                    .child(
                        design::icon(Glyph::GitCompare)
                            .size(ui_px(28.0))
                            .mb_1()
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .id("review-empty-title")
                            .role(Role::Label)
                            .aria_value(title)
                            .text_sm()
                            .font_medium()
                            .text_color(secondary)
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w(ui_px(384.0))
                            .text_center()
                            .text_xs()
                            .text_color(muted)
                            .child(detail),
                    )
            });
    let body = div()
        .id(format!("review-{}", panel.as_str()))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .when(screen.loading && view.tree.rows.is_empty(), |pane| {
            pane.child(
                div()
                    .id("review-status")
                    .role(Role::Status)
                    .aria_label("Loading recorded changes")
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().with_size(px(18.0)).color(muted)),
            )
        })
        .when_some(empty, |pane, empty| pane.child(empty))
        .when(!view.tree.rows.is_empty() && screen.loading, |pane| {
            pane.child(
                div()
                    .id("review-status")
                    .role(Role::Status)
                    .aria_label("Loading agent changes")
                    .flex_none()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(muted)
                    .child("Loading agent changes"),
            )
        })
        .when(!view.tree.rows.is_empty(), |pane| {
            let shown = panel.clone();
            pane.child(
                div()
                    .id(format!("review-tree-{}", panel.as_str()))
                    .role(Role::Group)
                    .aria_label("Recorded changes")
                    .track_focus(view.focus)
                    .key_context(TREE_CONTEXT)
                    .on_action(on_tree_key::<NextRow>(panel, TreeKey::Next, cx))
                    .on_action(on_tree_key::<PreviousRow>(panel, TreeKey::Previous, cx))
                    .on_action(on_tree_key::<FirstRow>(panel, TreeKey::First, cx))
                    .on_action(on_tree_key::<LastRow>(panel, TreeKey::Last, cx))
                    .on_action(on_tree_key::<OpenRow>(panel, TreeKey::Open, cx))
                    .on_action(on_tree_key::<CloseRow>(panel, TreeKey::Close, cx))
                    .on_action(on_tree_key::<PressRow>(panel, TreeKey::Press, cx))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        list(
                            view.list.clone(),
                            cx.processor(move |view: &mut WorkspaceCanvas, index, window, cx| {
                                view.render_review_row(&shown, index, window, cx)
                            }),
                        )
                        .flex_1()
                        .min_h_0(),
                    ),
            )
        });
    div()
        .id(format!("review-panel-{}", panel.as_str()))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        // A press on the diff's text goes on to the window's text selection.
        .on_mouse_down(MouseButton::Left, |event, window, cx| {
            if !TextSelection::is_selectable_at(event.position, window, cx) {
                cx.stop_propagation()
            }
        })
        .on_click(|_, _, cx| cx.stop_propagation())
        .on_action({
            let panel = panel.clone();
            cx.listener(move |view, _: &RefreshReview, _, _| {
                view.review_action(panel.clone(), ReviewAction::Refresh);
            })
        })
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
        .into_any_element()
}

/// Electron's review scope chip: the terminal whose edits show and a clear
/// button, or a button that picks one by pointing at it.
fn scope_chip(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &ReviewView<'_>,
    scope: Option<&str>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let theme = cx.theme();
    let Some(scope) = scope else {
        let picking = panel.clone();
        return bind_button_action(
            Button::new("review-scope-pick")
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(cx.cate().app.surface[2])
                        .foreground(cx.cate().app.text_secondary)
                        .hover(cx.cate().app.surface[3])
                        .active(cx.cate().app.surface[3]),
                )
                .border(crate::native_ui::design::HAIRLINE)
                .border_color(cx.cate().app.border_subtle)
                .h(ui_px(22.0))
                .rounded(gpui_kit::px(6.5))
                .px_2()
                .text_size(ui_px(12.0))
                .icon(design::icon(Glyph::Crosshair))
                .label("All terminals")
                .accessibility_label("Select source panel on canvas")
                .tip("Select source panel on canvas")
                .disabled(screen.loading || view.terminals.is_empty()),
            cx,
            move |view, window, cx| view.pick_review_source(&picking, window, cx),
        )
        .into_any_element();
    };
    let label = scope.to_owned();
    let live = screen
        .source
        .clone()
        .filter(|target| view.terminals.contains_key(target));
    // An open terminal shows its agent itself.
    let closed_logo = screen
        .shown()
        .next()
        .and_then(|edit| edit.provider.supported())
        .map(|provider| {
            div()
                .id("review-scope-agent")
                .role(Role::Image)
                .aria_label(provider.definition().display_name)
                .flex_none()
                .child(img(agent_logo(provider)).size(ui_px(13.0)))
        });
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
            .min_w_0()
            .px_1p5()
            .flex()
            .items_center()
            .gap_1p5()
            .children(closed_logo)
            .child(
                div()
                    .id("review-scope-label")
                    .role(Role::Label)
                    .aria_value(label.clone())
                    .min_w_0()
                    .truncate()
                    .child(label.clone()),
            )
            .into_any_element(),
    };
    div()
        .min_w_0()
        .max_w_full()
        .flex()
        .items_center()
        .rounded_md()
        .border(crate::native_ui::design::HAIRLINE)
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_xs()
        .child(title)
        .child(action(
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
        .into_any_element()
}

/// Electron `Pagination`: previous and next icons around "page / count".
fn pagination(
    label: &str,
    page: usize,
    count: usize,
    has_next: bool,
    cx: &Context<WorkspaceCanvas>,
    previous: (&PanelId, impl Fn() -> ReviewAction + 'static),
    next: (&PanelId, impl Fn() -> ReviewAction + 'static),
) -> AnyElement {
    let theme = cx.theme();
    let shown = format!("{} / {count}", page + 1);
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
        .border_t(crate::native_ui::design::HAIRLINE)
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

/// One row of the tree, with its diff below while it is open.
pub(super) fn render_row(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &RowView<'_>,
    row: &Row,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let (newest, files) = match &row.kind {
        RowKind::Terminal { newest, files } => (newest, *files),
        RowKind::File { edits, .. } => return render_file(panel, screen, view, row, &edits[0], cx),
        RowKind::Edit { edit, .. } => return render_file(panel, screen, view, row, edit, cx),
    };
    let theme = cx.theme();
    let title = title(view.terminals, screen, newest).to_owned();
    let target = newest.source.panel.clone();
    let logo = newest
        .provider
        .supported()
        .map(|provider| img(agent_logo(provider)).size(ui_px(14.0)).flex_none());
    let name = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1p5()
        .children(logo)
        .child(div().min_w_0().truncate().child(title.clone()));
    let name = if view.terminals.contains_key(&target) {
        let label = format!("Go to {title}");
        bind_button_action(
            Button::new(format!("review-go-to-{}", target.as_str()))
                .ghost()
                .xsmall()
                .accessibility_label(label.clone())
                .tip(label)
                .child(name),
            cx,
            move |view, window, cx| {
                view.go_to_review_source(&target, window, cx);
                cx.stop_propagation();
            },
        )
        .into_any_element()
    } else {
        div()
            .id(format!("review-group-{}", target.as_str()))
            .role(Role::Label)
            .aria_value(title.clone())
            .min_w_0()
            .px_1()
            .child(name)
            .into_any_element()
    };
    let mut toggle = toggle(
        Button::new(format!("review-toggle-{}", row.key.id()))
            .ghost()
            .xsmall()
            .icon(caret(row.open)),
        &title,
        panel,
        row,
        cx,
    );
    if view.active {
        toggle = StatefulButton(toggle).aria_active_descendant().0;
    }
    div()
        .w_full()
        .h(ui_px(32.0))
        .pl_1()
        .pr_3()
        .flex()
        .items_center()
        .gap_1()
        .bg(cx.cate().app.surface[1])
        .border_b(crate::native_ui::design::HAIRLINE)
        .border_color(theme.border)
        .text_xs()
        .text_color(cx.cate().app.text_secondary)
        .when(view.active, |header| {
            header.bg(cx.cate().app.text_primary.opacity(0.07))
        })
        .child(toggle)
        .child(div().flex_1().min_w_0().flex().items_center().child(name))
        .child(small(if files == 1 {
            "1 file".to_owned()
        } else {
            format!("{files} files")
        }))
        .into_any_element()
}

/// What a row needs from the canvas.
pub(super) struct RowView<'a> {
    pub display: ReviewDisplay,
    pub terminals: &'a BTreeMap<PanelId, String>,
    /// The row takes the keys now.
    pub active: bool,
}

/// The name a record's terminal goes by: the one on its tab while it is open.
pub(super) fn title<'a>(
    terminals: &'a BTreeMap<PanelId, String>,
    screen: &'a ReviewScreen,
    record: &'a RecordedEdit,
) -> &'a str {
    let open = terminals.get(&record.source.panel);
    open.map_or_else(|| screen.title(record), String::as_str)
}

fn caret(open: bool) -> gpui_kit::component::Icon {
    design::icon(if open {
        Glyph::ChevronDown
    } else {
        Glyph::ChevronRight
    })
}

fn small(text: String) -> gpui_kit::Div {
    div().flex_none().text_size(ui_px(10.0)).child(text)
}

/// `button` opens or closes `row`, which goes by `name`.
fn toggle(
    button: Button,
    name: &str,
    panel: &PanelId,
    row: &Row,
    cx: &Context<WorkspaceCanvas>,
) -> Button {
    let verb = if row.open { "Collapse" } else { "Expand" };
    let key = row.key.clone();
    let panel = panel.clone();
    let name = format!("{verb} {name}");
    bind_button_action(
        button.accessibility_label(name.clone()).tip(name),
        cx,
        move |view, window, cx| {
            view.press_review_row(&panel, &key, window, cx);
            cx.stop_propagation();
        },
    )
}

/// A file or one of its edits; `edit` is that edit or the file's newest.
fn render_file(
    panel: &PanelId,
    screen: &ReviewScreen,
    view: &RowView<'_>,
    row: &Row,
    edit: &FileEdit,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let file = edit.file();
    let path = file_path_label(&file.changed.path);
    let shown = row.edit().is_some();
    let scoped = screen.source.is_some();
    let (index, counts) = match &row.kind {
        RowKind::Edit { index, .. } => (
            Some(*index),
            (file.additions.map(u64::from), file.deletions.map(u64::from)),
        ),
        RowKind::File {
            additions,
            deletions,
            ..
        } => (None, (*additions, *deletions)),
        RowKind::Terminal { .. } => unreachable!("a terminal is no file"),
    };
    let name = match index {
        Some(index) => format!("edit {} for {path}", index + 1),
        None => path.clone(),
    };
    let label = match &file.changed.previous_path {
        _ if index.is_some() => match &edit.record.tool {
            Some(tool) => format!("{tool} · {}", edit_state(file)),
            None => edit_state(file),
        },
        Some(from) if shown => format!("{} → {path}", file_path_label(from)),
        _ => path,
    };
    let state = (index.is_none() && shown)
        .then(|| match &file.commit {
            Some(commit) => Some(short_commit(&commit.id).to_owned()),
            None => file.uncommitted.then(|| "Uncommitted".to_owned()),
        })
        .flatten();
    let pull_request = shown
        .then_some(edit.record.pull_request)
        .flatten()
        .map(|number| {
            small(format!("PR #{number}"))
                .id(format!("review-pull-request-{}", row.key.id()))
                .tip("Pull request associated at capture")
        });
    let date = index.and(edit.record.created_at).and_then(edit_time);
    let edits = match &row.kind {
        RowKind::File { edits, .. } if !shown => Some(format!("{} edits", edits.len())),
        _ => None,
    };
    let lines = [
        (counts.0.map(|lines| format!("+{lines}")), theme.success),
        (counts.1.map(|lines| format!("−{lines}")), theme.danger),
    ];
    let details: Vec<&str> = [index.map(|_| &label), state.as_ref(), date.as_ref()]
        .into_iter()
        .chain([edits.as_ref(), lines[0].0.as_ref(), lines[1].0.as_ref()])
        .flatten()
        .map(String::as_str)
        .collect();
    let details = details.join(" ");
    let state = state.map(|text| {
        div()
            .id(format!("review-state-{}", row.key.id()))
            .flex_none()
            .max_w(ui_px(128.0))
            .truncate()
            .text_size(ui_px(10.0))
            .child(text)
            .tip(edit_state(file))
    });
    let fragment = (shown && file.coverage == EditCoverage::Fragment).then(|| {
        div()
            .id(format!("review-fragment-{}", row.key.id()))
            .flex_none()
            .child(design::icon(Glyph::Info).size(ui_px(12.0)))
            .tip("Reported edit fragment; full-file context and line numbers are unavailable.")
    });
    let ambiguous = (shown && file.ambiguous).then(|| {
        div()
            .id(format!("review-ambiguous-{}", row.key.id()))
            .flex_none()
            .child(design::icon(Glyph::Info).size(ui_px(12.0)))
            .tip("Another agent was also running a tool when this was written; it is listed for both.")
    });
    let line = div()
        .size_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .text_color(muted)
        .child(caret(row.open).xsmall().flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(ui_px(11.0))
                .text_color(theme.foreground)
                .when(index.is_none(), |label| label.font_family("Menlo"))
                .child(label),
        )
        .children(state)
        .children(pull_request)
        .children(date.map(small))
        .children(edits.map(small))
        .children(
            lines
                .into_iter()
                .filter_map(|(lines, color)| lines.map(|lines| small(lines).text_color(color))),
        )
        .children(fragment)
        .children(ambiguous);
    let indent = match (index.is_some(), scoped) {
        (true, true) => 28.0,
        (true, false) => 40.0,
        (false, true) => 12.0,
        (false, false) => 24.0,
    };
    let toggle = {
        let (panel, key) = (panel.clone(), row.key.clone());
        let press = cx.listener(move |view, _: &(), window, cx| {
            view.press_review_row(&panel, &key, window, cx);
            cx.stop_propagation();
        });
        std::rc::Rc::new(press)
    };
    let pressed = toggle.clone();
    let verb = if row.open { "Collapse" } else { "Expand" };
    let button = div()
        .id(format!("review-toggle-{}", row.key.id()))
        .role(Role::Button)
        .aria_label(format!("{verb} {name}"))
        .aria_value(details)
        .aria_expanded(row.open)
        .w_full()
        .h(ui_px(32.0))
        .pl(ui_px(indent))
        .pr_3()
        .bg(if row.open {
            cx.cate().app.surface[2]
        } else {
            cx.cate().app.surface[0]
        })
        .hover({
            let hover = cx.cate().app.hover;
            move |row| row.bg(hover)
        })
        .when(view.active, |row| {
            row.bg(cx.cate().app.text_primary.opacity(0.07))
                .aria_active_descendant()
        })
        .on_click(move |_, window, cx| toggle(&(), window, cx))
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
            pressed(&(), window, cx);
        })
        .child(line);
    div()
        .w_full()
        .flex()
        .flex_col()
        .border_b(crate::native_ui::design::HAIRLINE)
        .border_color(theme.border)
        .child(button)
        .when(row.open_edit().is_some(), |card| {
            let diff = screen.diffs.get(&edit.key());
            card.child(render_body(panel, edit, diff, view.display, cx))
        })
        .into_any_element()
}

/// The diff of an open edit, or why there is none yet.
fn render_body(
    panel: &PanelId,
    edit: &FileEdit,
    diff: Option<&OpenDiff>,
    display: ReviewDisplay,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let theme = cx.theme();
    let key = edit.key();
    match diff.map(|diff| &diff.state) {
        Some(DiffState::Shown(diff)) => render_diff(panel, key, diff, display, cx),
        Some(DiffState::Failed) => div()
            .id(format!("review-failed-{}", key.id()))
            .role(Role::Alert)
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .gap_1()
            .text_xs()
            .text_color(theme.danger)
            .child("Could not load this recorded edit.")
            .child(action(
                Button::new(format!("review-reload-{}", key.id()))
                    .link()
                    .xsmall()
                    .label("Retry"),
                panel,
                cx,
                move || ReviewAction::Reload(key.clone()),
            ))
            .into_any_element(),
        Some(DiffState::Loading) | None => div()
            .px_3()
            .py_3()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Loading recorded diff")
            .into_any_element(),
    }
}

/// Legacy review search: a lowercase query matches a file's path, its
/// previous path or its source terminal's name.
pub(super) fn file_matches(query: Option<&str>, file: &EditFile, source: &str) -> bool {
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

/// Where Git has the change: `hash · message`, or not in a commit.
fn edit_state(file: &EditFile) -> String {
    match &file.commit {
        Some(commit) => {
            let short = short_commit(&commit.id);
            match &commit.message {
                Some(message) => format!("{short} · {message}"),
                None => short.to_owned(),
            }
        }
        None if file.uncommitted => "Uncommitted edit".into(),
        None => "Recorded edit".into(),
    }
}

fn short_commit(id: &str) -> &str {
    id.get(..7).unwrap_or(id)
}

/// A short date and time in the time zone of this Mac.
fn edit_time(at: i64) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(at).ok()?;
    let at = at.to_zoned(jiff::tz::TimeZone::system());
    Some(at.strftime("%-m/%-d/%y, %-I:%M %p").to_string())
}

fn render_diff(
    panel: &PanelId,
    edit: RowKey,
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
    let mut texts = Vec::new();
    for (header, rows) in review_hunks(rows.page(0).rows, &diff.sections) {
        lines.extend(header.map(|header| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .border_y(crate::native_ui::design::HAIRLINE)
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
                        &mut texts,
                    )
                    .border_color(border),
                ),
                DiffBlock::Context(old, new) => lines.push(unified_line(
                    shown(Some(*old), Some(*new), Sign::Context, None),
                    display,
                    &colors,
                    &mut texts,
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
                                &mut texts,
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
                            &mut texts,
                        ));
                    }
                    for (index, line) in added.iter().enumerate() {
                        let other = removed.get(index).map(|other| other.text);
                        lines.push(unified_line(
                            shown(None, Some(*line), Sign::Added, other),
                            display,
                            &colors,
                            &mut texts,
                        ));
                    }
                }
            }
        }
    }
    let page = diff.page as usize;
    let pages = diff.pages as usize;
    div()
        .flex()
        .flex_col()
        .child(selection::SelectableDiff {
            id: ("review-diff-text", Arc::as_ptr(diff) as usize).into(),
            split: display.split,
            lines: texts,
            content: div()
                .id(("review-diff", Arc::as_ptr(diff) as usize))
                .flex()
                .flex_col()
                .when(!display.wrap, |rows| rows.overflow_x_scroll())
                .children(lines)
                .into_any_element(),
        })
        .when(pages > 1, |view| {
            let turn = |page: usize| {
                let edit = edit.clone();
                move || ReviewAction::DiffPage {
                    edit: edit.clone(),
                    page: page as u32,
                }
            };
            view.child(pagination(
                "diff page",
                page,
                pages,
                page + 1 < pages,
                cx,
                (panel, turn(page.saturating_sub(1))),
                (panel, turn(page + 1)),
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
    let recorded = screen.shown().next().is_some();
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

fn line_body(
    line: &ShownLine<'_>,
    display: ReviewDisplay,
    colors: &LineColors,
    texts: &mut Vec<selection::Line>,
    side: usize,
) -> gpui_kit::Div {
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
    let text = gpui_kit::SharedString::from(line.text.unwrap_or_default().to_owned());
    let highlight = line
        .other
        .filter(|_| display.word_diff && line.sign != Sign::Context)
        .and_then(|other| changed_middle(&text, other));
    let styled = gpui_kit::StyledText::new(text.clone()).with_highlights(highlight.map(|range| {
        (
            range,
            gpui_kit::HighlightStyle {
                background_color: Some(colors.word),
                ..Default::default()
            },
        )
    }));
    if line.text.is_some() {
        texts.push(selection::Line {
            side,
            text,
            layout: styled.layout().clone(),
        });
    }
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

fn unified_line(
    line: ShownLine<'_>,
    display: ReviewDisplay,
    colors: &LineColors,
    texts: &mut Vec<selection::Line>,
) -> gpui_kit::Div {
    line_body(&line, display, colors, texts, 0).flex_none()
}

fn split_row(
    old: ShownLine<'_>,
    new: ShownLine<'_>,
    display: ReviewDisplay,
    colors: &LineColors,
    texts: &mut Vec<selection::Line>,
) -> gpui_kit::Div {
    let mut side = |line: ShownLine<'_>, index: usize| {
        let number = line.old.or(line.new);
        let line = ShownLine {
            old: number,
            new: None,
            ..line
        };
        if line.text.is_none() {
            div().flex_1().min_w_0().min_h(ui_px(20.0))
        } else {
            line_body(&line, display, colors, texts, index)
                .flex_1()
                .min_w_0()
        }
    };
    div()
        .flex()
        .flex_none()
        .child(side(old, 0).border_r(crate::native_ui::design::HAIRLINE))
        .child(side(new, 1))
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
    use cate_protocol::{
        agent_rpc::{EditSection, RecordedEdit},
        repository_rpc::ChangeKind,
        terminal_rpc::SessionId,
    };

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
            review_hunks(rows.clone(), &[section(0, 0, 7, 8), section(0, 1, 40, 41)]),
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
        let fragment = review_hunks(rows, &[]);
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
            ambiguous: false,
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
    fn an_open_terminal_goes_by_its_title_and_a_closed_one_by_the_recorded_title() {
        use super::super::review_session::ReviewSource;
        let edit = |source: &str, title: Option<&str>| RecordedEdit {
            id: 1,
            source: SessionId {
                epoch: EpochId::new("review-source-labels").unwrap(),
                panel: PanelId::new(source).unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "Implement authentication".into(),
            turn: None,
            tool: None,
            pull_request: None,
            source_title: title.map(str::to_owned),
            created_at: None,
            files: Vec::new(),
        };
        let mut screen = ReviewScreen::idle(true);
        screen.sources = Arc::new(vec![ReviewSource {
            panel: PanelId::new("open").unwrap(),
            label: "Implement auth".into(),
        }]);
        assert_eq!(screen.title(&edit("open", Some("Codex"))), "Implement auth");
        assert_eq!(screen.title(&edit("closed", Some("Fix it"))), "Fix it");
        assert_eq!(screen.title(&edit("closed", None)), "Closed terminal");
        let tabs = BTreeMap::from([(PanelId::new("open").unwrap(), "Claude Code".to_owned())]);
        assert_eq!(title(&tabs, &screen, &edit("open", None)), "Claude Code");
        assert_eq!(
            title(&tabs, &screen, &edit("closed", Some("Fix it"))),
            "Fix it"
        );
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
}
