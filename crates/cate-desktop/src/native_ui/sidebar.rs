//! The left sidebar (legacy `app/sidebar`): resizable and hideable, with the
//! Cate header, the agent threads, the workspace list with every open
//! workspace expanded into its panel tree, and the utilities bar
//! (Repository, Usage, Settings, What's New, update) at the bottom.

use super::{
    WorkspacesView,
    agent_spawn::agent_logo,
    agent_threads::{self, ThreadAction},
    app_updates, bind_button_action,
    design::{
        self, ActiveCateTheme, At, Glyph, Tip, Tipped,
        metrics::{HEADER_HEIGHT, RADIUS, ROW_HEIGHT, TEXT_MD, toggle_inset},
        resize_line,
    },
    repository::RepositoryTab,
    repository_session::RepositoryScreen,
    shell::{EmptyOverlay, SettingsPage, drag_window},
    sidebar_menu::{MenuTarget, working_directory},
    sidebar_panels::{OpenPanels, PanelMark, folded_icons},
    worker::{RepositoryIntent, Request, Screen},
    workspace_label,
    workspace_sections::{Section, groups, window_connection},
    workspace_usage::UsageIntent,
};
use crate::native_ui::design::ui_px;
use cate_desktop::DesktopWorkspace;
use cate_model::{Document, PanelId, PanelKind, Placement, WindowId, WorktreeStatus};
use cate_protocol::terminal_rpc::ForegroundProgram;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, Bounds, ClickEvent, Context, DragMoveEvent,
    ElementId, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Render,
    SharedString, Styled, Window,
    base::animation::cubic_bezier,
    canvas,
    component::{
        ActiveTheme, Disableable, Selectable, Sizable,
        button::{ButtonCustomVariant, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    div, img, linear_color_stop, linear_gradient,
    prelude::*,
    px,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

/// How long a peek outlasts the pointer leaving a thread, for it to reach the
/// next one (Electron `PEEK_LEAVE_MS`).
const PEEK_LEAVE: Duration = Duration::from_millis(150);

fn row_group(index: usize) -> SharedString {
    format!("sidebar-workspace-{index}").into()
}

/// Opens the row's menu under itself; seen while the row is hovered or the
/// menu is open. It keeps its width, so hovering never moves what is beside it.
fn more_button(
    index: usize,
    workspace: &DesktopWorkspace,
    open: bool,
    cx: &Context<WorkspacesView>,
) -> impl IntoElement + use<> {
    let place = Rc::new(Cell::new(Bounds::default()));
    let drawn = Rc::clone(&place);
    let workspace = workspace.clone();
    let clear = gpui_kit::transparent_black();
    div()
        .id(("sidebar-workspace-more-place", index))
        .relative()
        .flex_none()
        .opacity(if open { 1.0 } else { 0.0 })
        .when(!open, |button| {
            button
                .group_hover(row_group(index), |button| button.opacity(0.8))
                .hover(|button| button.opacity(1.0))
        })
        .child(
            canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
                .absolute()
                .size_full(),
        )
        .child(bind_button_action(
            design::muted_button(
                ("sidebar-workspace-more", index),
                format!("sidebar-workspace-more-{index}"),
                Glyph::Ellipsis,
                14.0,
                "Workspace actions",
                cx,
            )
            .custom(
                ButtonCustomVariant::new(cx)
                    .foreground(cx.cate().app.text_secondary)
                    .hover(clear)
                    .active(clear),
            )
            .size(ui_px(20.0)),
            cx,
            move |view, window, cx| {
                view.open_sidebar_menu(
                    MenuTarget::Workspace(workspace.clone()),
                    At::Button(place.get()),
                    window,
                    cx,
                )
            },
        ))
}

/// Legacy `transition-[width] duration-200 ease-in-out`.
const SLIDE: Duration = Duration::from_millis(200);

#[derive(Clone, Copy)]
pub(super) struct Slide {
    since: Instant,
    /// How much of the sidebar showed as it began, from none to all.
    from: f32,
}

impl Slide {
    fn shown(self, hidden: bool, passed: Duration) -> f32 {
        let to = f32::from(u8::from(!hidden));
        let passed = (passed.as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
        self.from + (to - self.from) * cubic_bezier(0.4, 0.0, 0.2, 1.0)(passed)
    }
}

pub(super) const MIN_WIDTH: f32 = 220.0;
/// The legacy header mark: a 28px square around the wordmark's 389 x 224 box,
/// whose upper 20 units are air.
const LOGO_BOX: f32 = 28.0;
const LOGO_HEIGHT: f32 = LOGO_BOX * 204.0 / 389.0;
const LOGO_TOP: f32 = LOGO_BOX * 20.0 / 389.0;
/// Panel rows (legacy `rounded-lg`).
const RADIUS_LG_ROW: f32 = 8.0;
pub(super) const MAX_WIDTH: f32 = 400.0;
/// Legacy default (`Sidebar` `defaultWidth`).
pub(super) const DEFAULT_WIDTH: f32 = 280.0;

/// The drag payload of the sidebar's resize edge.
pub(super) struct SidebarResize;

impl Render for SidebarResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The width the resize edge asks for at `x`, within the legacy bounds.
pub(super) fn resized_width(x: f32) -> f32 {
    x.clamp(MIN_WIDTH, MAX_WIDTH)
}

/// One row of a workspace's panel tree (legacy `panelTree`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TreeRow {
    pub panel: PanelId,
    pub title: String,
    pub kind: PanelKind,
    /// 0 for canvases and window-level panels, 1 for panels on a canvas.
    pub depth: u8,
}

/// A canvas row's collapse key (legacy `canvasKey`), scoped to its
/// workspace so two workspaces never share a row's state.
pub(super) fn canvas_collapse_key(workspace: &DesktopWorkspace, canvas: &PanelId) -> String {
    format!("{}:canvas:{}", workspace_label(workspace), canvas.as_str())
}

/// The "Needs attention" section's collapse key, kept with the tree's.
const ATTENTION_KEY: &str = "attention";

/// `rows` without the panels of a collapsed canvas, each with its canvas
/// disclosure: `Some(collapsed)` for a canvas row with panels on it.
pub(super) fn disclosed_rows(
    rows: Vec<TreeRow>,
    collapsed: impl Fn(&PanelId) -> bool,
) -> Vec<(TreeRow, Option<bool>)> {
    let mut out: Vec<(TreeRow, Option<bool>)> = Vec::new();
    let mut hiding = false;
    for row in rows {
        if row.depth == 0 {
            hiding = row.kind == PanelKind::Canvas && collapsed(&row.panel);
            out.push((row, None));
            continue;
        }
        if let Some((parent, disclosure)) = out.iter_mut().rev().find(|(row, _)| row.depth == 0)
            && parent.kind == PanelKind::Canvas
        {
            *disclosure = Some(hiding);
        }
        if !hiding {
            out.push((row, None));
        }
    }
    out
}

/// The program in the foreground of a terminal panel, if the runtime said.
pub(super) type Programs<'a> = &'a dyn Fn(&PanelId) -> Option<ForegroundProgram>;

/// A row's title: a terminal's tab title (its caption, else the program in
/// its foreground), else the panel's title or its kind.
fn row_title(
    document: &Document,
    panel: &PanelId,
    programs: Programs,
) -> Option<(String, PanelKind)> {
    let record = document.panels.get(panel)?;
    let title = if record.kind == PanelKind::Terminal {
        let stored = Some(record.title.as_str()).filter(|title| !title.trim().is_empty());
        super::canvas::terminal_tab_title(stored.unwrap_or_default(), programs(panel).as_ref())
            .into_owned()
    } else if record.title.trim().is_empty() {
        match record.kind {
            PanelKind::Terminal => "Terminal",
            PanelKind::Editor => "Editor",
            PanelKind::Browser => "Browser",
            PanelKind::Review => "Review",
            PanelKind::Canvas => "Canvas",
            PanelKind::Surface => "Panel",
        }
        .to_owned()
    } else {
        record.title.clone()
    };
    Some((title, record.kind))
}

/// The panel tree (legacy `workspacePanelTree`): the main window's dock in
/// order, then every detached window's (`detached` rows); a canvas panel is
/// followed by the panels on its canvas, nested one level. Within a group,
/// panels of the same worktree stay together: the primary checkout (`root`)
/// and unassigned panels first, then each other ready worktree.
pub(super) fn panel_tree(document: &Document, root: Option<&str>, programs: Programs) -> PanelTree {
    let Ok(placements) = document.placements() else {
        return PanelTree::default();
    };
    let ready: Vec<_> = document
        .worktrees
        .iter()
        .filter(|(_, worktree)| worktree.status == WorktreeStatus::Ready)
        .collect();
    let primary = root.and_then(|root| {
        ready
            .iter()
            .find(|(_, worktree)| worktree.path.trim_end_matches('/') == root.trim_end_matches('/'))
            .map(|(id, _)| *id)
    });
    let others: Vec<_> = ready
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| Some(*id) != primary)
        .collect();
    let rank = |panel: &PanelId| match document.panels.get(panel).and_then(|p| p.worktree.as_ref())
    {
        None => 0,
        Some(id) if Some(id) == primary => 0,
        Some(id) => others
            .iter()
            .position(|other| *other == id)
            .map_or(others.len() + 1, |index| index + 1),
    };
    // Stable: document order holds within a worktree.
    let by_worktree = |panels: &mut Vec<&PanelId>| panels.sort_by_key(|panel| rank(panel));
    let mut windows: Vec<_> = document.windows.keys().collect();
    let main = WindowId::main();
    windows.sort_by_key(|window| **window != main);
    let mut tree = PanelTree::default();
    for window in windows {
        let mut top: Vec<_> = placements
            .iter()
            .filter_map(|(panel, placement)| match placement {
                Placement::Window { window: on, index } if on == window => Some((*index, panel)),
                _ => None,
            })
            .collect();
        top.sort();
        let rows = if *window == main {
            &mut tree.main
        } else {
            &mut tree.detached
        };
        let mut top: Vec<_> = top.into_iter().map(|(_, panel)| panel).collect();
        by_worktree(&mut top);
        for panel in top {
            let Some((title, kind)) = row_title(document, panel, programs) else {
                continue;
            };
            let canvas = document.panels[panel].canvas.clone();
            rows.push(TreeRow {
                panel: panel.clone(),
                title,
                kind,
                depth: 0,
            });
            let Some(canvas) = canvas else {
                continue;
            };
            let mut children: Vec<_> = placements
                .iter()
                .filter_map(|(child, placement)| match placement {
                    Placement::Canvas {
                        canvas: on,
                        node,
                        stack,
                        index,
                    } if *on == canvas => {
                        let creation = document.canvases.get(on)?.nodes.get(node)?.creation;
                        Some(((creation, node.clone(), stack.clone(), *index), child))
                    }
                    _ => None,
                })
                .collect();
            children.sort();
            let mut children: Vec<_> = children.into_iter().map(|(_, child)| child).collect();
            by_worktree(&mut children);
            rows.extend(children.into_iter().filter_map(|child| {
                let (title, kind) = row_title(document, child, programs)?;
                Some(TreeRow {
                    panel: child.clone(),
                    title,
                    kind,
                    depth: 1,
                })
            }));
        }
    }
    tree
}

/// The sidebar's panel rows: the main window's, then other windows'.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PanelTree {
    pub main: Vec<TreeRow>,
    /// Panels in detached windows, under "Other windows".
    pub detached: Vec<TreeRow>,
}

impl PanelTree {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.main.is_empty() && self.detached.is_empty()
    }
}

/// The panel's kind, or the logo of the agent that runs there.
fn panel_icon(kind: PanelKind, mark: &PanelMark) -> AnyElement {
    match mark.agent {
        Some(provider) => img(agent_logo(provider))
            .id("sidebar-panel-agent")
            .role(gpui_kit::Role::Image)
            .aria_label(provider.definition().display_name)
            .size(ui_px(11.0))
            .flex_none()
            .into_any_element(),
        None => design::icon(design::panel_glyph(kind))
            .size(ui_px(11.0))
            .into_any_element(),
    }
}

fn workspace_glyph(theme: &design::Palette) -> gpui_kit::Div {
    div()
        .size(ui_px(20.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            design::icon(Glyph::Folder)
                .size(ui_px(15.0))
                .text_color(theme.text_muted),
        )
}

/// A workspace's row and what it shows below, lit while the pointer is over
/// it, its menu is open or it is one of several selected.
fn workspace_card(
    row: AnyElement,
    expanded: Option<AnyElement>,
    lit: bool,
    under: gpui_kit::Hsla,
) -> AnyElement {
    div()
        .when(lit, |card| card.bg(under))
        .hover(move |card| card.bg(under))
        .flex()
        .flex_col()
        .my_1()
        .pb_1()
        .rounded(ui_px(RADIUS))
        .child(row)
        .children(expanded)
        .into_any_element()
}

impl WorkspacesView {
    /// Closes the workspace view covering the canvas, if any.
    pub(super) fn show_canvas(&mut self, folder: &DesktopWorkspace, cx: &mut Context<Self>) {
        let Screen::Workspace { repository, .. } = &self.snapshot.screen else {
            return;
        };
        if matches!(repository, RepositoryScreen::Open(_)) {
            self.request(
                Request::Repository {
                    folder: folder.clone(),
                    intent: RepositoryIntent::Close,
                },
                cx,
            );
        }
    }

    /// Shows the canvas and selects the node holding `panel`.
    pub(super) fn reveal_panel(
        &mut self,
        folder: &DesktopWorkspace,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_canvas(folder, cx);
        if let Some((_, canvas)) = &self.canvas {
            canvas.update(cx, |canvas, cx| canvas.reveal_panel(panel, window, cx));
        }
    }

    /// Shows another workspace in place of what the window shows.
    pub(super) fn switch_workspace(&mut self, workspace: DesktopWorkspace, cx: &mut Context<Self>) {
        self.thread_switch = None;
        self.thread_navigation = None;
        self.thread_peek = None;
        self.thread_peek_end = None;
        self.thread_peek_return = None;
        self.request(Request::OpenSaved(workspace), cx);
    }

    /// The rows of an open workspace's panels; none while it has none or is
    /// not connected.
    fn tree_rows(&self, folder: &DesktopWorkspace, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(open) = OpenPanels::of(&self.snapshot, folder) else {
            return Vec::new();
        };
        let theme = cx.cate().app.clone();
        let tree = open.tree();
        let collapsed_keys = self
            .snapshot
            .ui_state
            .as_ref()
            .map(|state| state.sidebar_tree_collapsed.as_slice())
            .unwrap_or_default();
        let collapsed =
            |panel: &PanelId| collapsed_keys.contains(&canvas_collapse_key(folder, panel));
        let row = |(row, disclosure): (TreeRow, Option<bool>)| {
            let folder = folder.clone();
            let toggled = canvas_collapse_key(&folder, &row.panel);
            let panel = row.panel.clone();
            let (menu_folder, menu_panel) = (folder.clone(), row.panel.clone());
            let (close_folder, close_panel) = (folder.clone(), row.panel.clone());
            let (title_folder, title_panel) = (folder.clone(), row.panel.clone());
            let is_canvas = row.kind == PanelKind::Canvas;
            let mark = open.mark(&row.panel);
            // Softened toward the text color, as in the panel's tab.
            let tint = mark
                .worktree
                .as_deref()
                .and_then(|key| cx.cate().worktree_color(key))
                .map(|tint| super::canvas::mix(tint, theme.text_primary, 0.6));
            let rename = (self.workspace_on_canvas() == Some(&folder))
                .then(|| self.render_panel_rename(&row.panel, cx))
                .flatten();
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "sidebar-panel-{}-{}",
                    workspace_label(&folder),
                    row.panel.as_str()
                ))))
                .role(gpui_kit::Role::Button)
                .aria_label(SharedString::from(format!("Reveal {}", row.title)))
                .h(ui_px(ROW_HEIGHT))
                .mx(ui_px(6.0))
                .my(ui_px(2.0))
                .pl(ui_px(
                    28.0 + 12.0 * f32::from(row.depth)
                        - if disclosure.is_some() { 16.0 } else { 0.0 },
                ))
                .pr_2()
                .flex()
                .items_center()
                .gap(ui_px(6.0))
                .rounded(ui_px(RADIUS_LG_ROW))
                .text_size(ui_px(TEXT_MD))
                .text_color(theme.text_muted)
                .hover(|row| row.bg(theme.hover).text_color(theme.text_primary))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, window, cx| {
                    let reveal = ThreadAction::Reveal(folder.clone(), panel.clone());
                    view.thread_action(reveal, window, cx)
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let menu = ThreadAction::PanelMenu(
                            menu_folder.clone(),
                            menu_panel.clone(),
                            event.position,
                        );
                        view.thread_action(menu, window, cx)
                    }),
                )
                // Legacy: a middle click closes, on release like a tab's.
                .when(!is_canvas, |row| {
                    row.on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                        .on_mouse_up(
                            MouseButton::Middle,
                            cx.listener(move |view, _, window, cx| {
                                cx.stop_propagation();
                                let close = ThreadAction::Card(
                                    close_folder.clone(),
                                    close_panel.clone(),
                                    agent_threads::CardAction::Close,
                                );
                                view.thread_action(close, window, cx)
                            }),
                        )
                })
                .tip(Tip::new(row.title.clone()).right())
                .children(disclosure.map(|collapsed| {
                    div()
                        .id("sidebar-canvas-disclosure")
                        .role(gpui_kit::Role::Button)
                        .aria_label(if collapsed {
                            "Expand canvas"
                        } else {
                            "Collapse canvas"
                        })
                        .aria_expanded(!collapsed)
                        .flex_none()
                        .size(ui_px(10.0))
                        // Legacy `transition-transform`: it turns open and shut.
                        .child(
                            design::icon(Glyph::ChevronRight)
                                .size(ui_px(10.0))
                                .with_animation(
                                    ("sidebar-disclosure-turn", usize::from(collapsed)),
                                    Animation::new(Duration::from_millis(150)),
                                    move |chevron, passed| {
                                        let turned = if collapsed { 1.0 - passed } else { passed };
                                        chevron.rotate(gpui_kit::percentage(turned * 0.25))
                                    },
                                ),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.toggle_tree_collapsed(&toggled, cx);
                        }))
                }))
                .child(panel_icon(row.kind, &mark))
                .child(rename.unwrap_or_else(|| {
                    let title = div()
                        .id("sidebar-panel-title")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when_some(tint, |title, tint| title.text_color(tint))
                        .when(!is_canvas, |title| {
                            title.on_click(cx.listener(
                                move |view, event: &ClickEvent, window, cx| {
                                    if event.click_count() < 2 {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    let rename = ThreadAction::RenamePanel(
                                        title_folder.clone(),
                                        title_panel.clone(),
                                    );
                                    view.thread_action(rename, window, cx)
                                },
                            ))
                        })
                        .child(design::Shimmering {
                            key: format!("sidebar-working-{}", row.panel.as_str()).into(),
                            busy: mark.busy,
                            text: row.title.into(),
                        });
                    super::canvas::agent_title(
                        div().flex().flex_1().min_w_0().child(title),
                        &row.panel,
                        (false, mark.busy),
                        cx,
                    )
                }))
                .into_any_element()
        };
        let mut rows: Vec<AnyElement> = disclosed_rows(tree.main, collapsed)
            .into_iter()
            .map(&row)
            .collect();
        if !tree.detached.is_empty() {
            rows.push(
                div()
                    .h(ui_px(24.0))
                    .pl(ui_px(28.0))
                    .flex()
                    .items_center()
                    .text_size(ui_px(11.0))
                    .text_color(theme.text_muted.opacity(0.7))
                    .child("Other windows")
                    .into_any_element(),
            );
            rows.extend(
                disclosed_rows(tree.detached, collapsed)
                    .into_iter()
                    .map(&row),
            );
        }
        rows
    }

    fn workspace_row(
        &self,
        index: usize,
        workspace: &DesktopWorkspace,
        current: bool,
        in_use: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let label = workspace_label(workspace);
        let target = workspace.clone();
        let menu_target = workspace.clone();
        let dropped = workspace.clone();
        let folded = self.folded(workspace);
        let selected = !current && self.sidebar_selection.contains(workspace);
        let drop_line = theme.accent.opacity(0.6);
        let drag = super::sidebar_selection::WorkspaceDrag {
            workspace: workspace.clone(),
            label: self.snapshot.history.name(workspace),
        };
        div()
            .id(("sidebar-workspace", index))
            .group(row_group(index))
            .role(gpui_kit::Role::Button)
            .aria_label(SharedString::from(label.clone()))
            .aria_selected(current)
            .h(ui_px(36.0))
            .flex()
            .items_center()
            .gap(ui_px(6.0))
            .px_1()
            .rounded(ui_px(RADIUS))
            .text_size(ui_px(TEXT_MD))
            .text_color(if current || selected {
                theme.text_primary
            } else {
                theme.text_secondary
            })
            .when(!current, |row| row.cursor_pointer())
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                view.click_workspace_row(target.clone(), event.modifiers(), window, cx)
            }))
            // Rows reorder by dragging while nothing is multi-selected.
            .when(self.sidebar_selection.len() < 2, |row| {
                row.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
            })
            .drag_over::<super::sidebar_selection::WorkspaceDrag>({
                // Rows drag only within their computer.
                let computer = workspace.computer_key();
                move |row, drag, _, _| {
                    if drag.workspace.computer_key() == computer {
                        row.border_t_2().border_color(drop_line)
                    } else {
                        row
                    }
                }
            })
            .on_drop(cx.listener(
                move |view, drag: &super::sidebar_selection::WorkspaceDrag, _, cx| {
                    view.drop_workspace_row(&drag.workspace, &dropped, cx)
                },
            ))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.open_sidebar_menu(
                        MenuTarget::Workspace(menu_target.clone()),
                        At::Pointer(event.position),
                        window,
                        cx,
                    )
                }),
            )
            .when_some(folded, |row, folded| row.aria_expanded(!folded))
            .child(match folded {
                None => workspace_glyph(&theme).into_any_element(),
                Some(folded) => {
                    let workspace = workspace.clone();
                    div()
                        .id(("sidebar-workspace-fold", index))
                        .role(gpui_kit::Role::Button)
                        .aria_label(if folded {
                            "Expand workspace"
                        } else {
                            "Collapse workspace"
                        })
                        .flex_none()
                        .cursor_pointer()
                        .child(workspace_glyph(&theme))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.toggle_folded(&workspace, cx);
                        }))
                        .into_any_element()
                }
            })
            .child(
                self.render_workspace_rename(workspace, cx)
                    .unwrap_or_else(|| {
                        let name = self.snapshot.history.name(workspace);
                        let renamed = workspace.clone();
                        div()
                            .id(("sidebar-workspace-name", index))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.text_secondary)
                            .when(!in_use, |name| name.opacity(0.7))
                            .when(current, |name| name.cursor_text())
                            .tip(if current {
                                "Rename workspace".into()
                            } else {
                                working_directory(workspace)
                                    .filter(|_| self.is_open(workspace))
                                    .unwrap_or_else(|| name.clone())
                            })
                            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                                let modifiers = event.modifiers();
                                let selecting =
                                    modifiers.shift || modifiers.platform || modifiers.control;
                                if selecting
                                    || (!current && event.click_count() < 2)
                                    || !view.snapshot.history.changeable(&renamed)
                                {
                                    return;
                                }
                                cx.stop_propagation();
                                view.sidebar_selection.clear();
                                view.begin_workspace_rename(renamed.clone(), window, cx);
                            }))
                            .child(name)
                            .into_any_element()
                    }),
            )
            .children(self.row_status(workspace, cx))
            .children(self.presence_spot(workspace, cx))
            .child(more_button(
                index,
                workspace,
                self.sidebar_lit.as_ref() == Some(workspace),
                cx,
            ))
            .into_any_element()
    }

    /// Whether this window has the workspace open, shown or kept.
    pub(super) fn is_open(&self, workspace: &DesktopWorkspace) -> bool {
        let mut kept = self.snapshot.kept.values();
        self.workspace_on_canvas() == Some(workspace)
            || kept.any(|kept| kept.workspace == *workspace)
    }

    /// Who else is in a workspace, as its computer says.
    fn presence_spot(
        &self,
        workspace: &DesktopWorkspace,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let there: Vec<_> = self
            .snapshot
            .history
            .devices(workspace)
            .iter()
            .map(|device| (device.name.clone(), true))
            .collect();
        (!there.is_empty()).then(|| {
            super::presence_chrome::visitors(
                SharedString::from(format!("visitors-{}", workspace_label(workspace))),
                "Also here",
                &there,
                cx,
            )
        })
    }

    /// Who can reach this computer and who is connected to it, which opens
    /// Share. Not beside a workspace of another computer.
    fn share_computer_button(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if let Screen::Workspace { folder, .. } = &self.snapshot.screen
            && folder.computer_key() != cate_client::THIS_COMPUTER
        {
            return None;
        }
        let this = (self.snapshot.history.sidebar.iter())
            .find(|one| one.computer.kind == cate_client::ComputerKind::This)
            .map(|one| &one.computer);
        let connected: Vec<_> = this
            .into_iter()
            .flat_map(|computer| &computer.devices)
            .map(|device| (device.name.clone(), true))
            .collect();
        let button = super::presence_chrome::share_computer(
            this.and_then(|computer| computer.network),
            &connected,
            cx,
        );
        Some(
            div()
                .relative()
                .flex_none()
                .child(button)
                .children(self.tour.track_share())
                .into_any_element(),
        )
    }

    /// The left sidebar, beside every screen.
    pub(super) fn set_sidebar_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        if self.sidebar_hidden == hidden {
            return;
        }
        // One turned back halfway leaves from where it is.
        let from = match self.sidebar_slide {
            Some(slide) => slide.shown(self.sidebar_hidden, slide.since.elapsed()),
            None => f32::from(u8::from(!self.sidebar_hidden)),
        };
        self.sidebar_hidden = hidden;
        self.sidebar_slide = (!cx.reduce_motion()).then(|| Slide {
            since: Instant::now(),
            from,
        });
        cx.notify();
    }

    /// The sidebar's place in the window: its width slides as legacy's did.
    pub(super) fn sidebar_column(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.sidebar_slide = self
            .sidebar_slide
            .filter(|slide| slide.since.elapsed() < SLIDE);
        self.sidebar_lit = design::menu_shows("sidebar-row-menu", window, cx)
            .then(|| self.sidebar_menu_for.clone())
            .flatten();
        let Some(slide) = self.sidebar_slide else {
            return self.sidebar_shown().then(|| self.sidebar_view(cx));
        };
        if matches!(self.snapshot.screen, super::Screen::Unavailable) {
            return None;
        }
        window.request_animation_frame();
        let shown = slide.shown(self.sidebar_hidden, slide.since.elapsed());
        Some(
            div()
                .h_full()
                .flex_none()
                .flex()
                .overflow_hidden()
                .w(px(self.sidebar_width * shown))
                .child(self.sidebar_view(cx))
                .into_any_element(),
        )
    }

    pub(super) fn sidebar(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let shown = self.shown_workspace();
        // Legacy `DEFAULT_OVERLAY_BUTTONS`: Repository, then Usage.
        let repository = match &self.snapshot.screen {
            Screen::Workspace {
                folder, repository, ..
            } if !matches!(repository, RepositoryScreen::Unavailable) => {
                let folder = folder.clone();
                Some(bind_button_action(
                    design::muted_icon_button(
                        "workspace-repository",
                        Glyph::GitPullRequest,
                        "Repository",
                        cx,
                    ),
                    cx,
                    move |view, _, cx| {
                        view.open_repository(&folder, RepositoryTab::SourceControl, cx)
                    },
                ))
            }
            _ => None,
        };
        let usage = {
            bind_button_action(
                design::muted_icon_button(
                    "workspace-historical-usage",
                    Glyph::ChartNoAxes,
                    "Usage",
                    cx,
                ),
                cx,
                move |view, _, cx| {
                    let Some(folder) = view.workspace_on_canvas().cloned() else {
                        view.toggle_empty_overlay(EmptyOverlay::Usage, cx);
                        return;
                    };
                    view.request(
                        Request::HistoricalUsage {
                            folder,
                            intent: UsageIntent::Toggle,
                        },
                        cx,
                    )
                },
            )
        };
        let settings_shown = self.settings_page.is_some();
        let settings = bind_button_action(
            design::muted_icon_button("workspace-settings", Glyph::Settings, "Settings", cx)
                .selected(settings_shown),
            cx,
            |view, _, cx| {
                let shown = view.settings_page.is_some();
                let page = (!shown).then(|| view.first_settings_page());
                view.show_settings(page, cx);
            },
        );
        // Unread notes after an update tint the button (legacy `pending`).
        let unread = self.whats_new_launch() == super::whats_new::Launch::Pending;
        let whats_new = bind_button_action(
            match unread {
                true => design::icon_button("whats-new", Glyph::FileText, "What's New")
                    .map(design::wide_glyph)
                    .icon(design::icon(Glyph::FileText).text_color(cx.cate().app.accent)),
                false => design::muted_icon_button("whats-new", Glyph::FileText, "What's New", cx),
            }
            .selected(self.whats_new_open),
            cx,
            |view, _, cx| view.toggle_whats_new(cx),
        );
        let update = design::Tone::Muted.of(
            self.update_button(unread, cx).unwrap_or_else(|| {
                design::icon_button(
                    "sidebar-update",
                    Glyph::RefreshCw,
                    "Updates unavailable in this build",
                )
                .map(design::wide_glyph)
            }),
            cx,
        );
        let listed = &self.snapshot.history.listed;
        let query = self.sidebar_query(cx);
        let mut workspaces: Vec<AnyElement> = Vec::new();
        let matches = |workspace: &DesktopWorkspace| {
            agent_threads::matches_search(&query, &[&self.snapshot.history.name(workspace)])
        };
        let groups = groups(
            &self.snapshot.history,
            |workspace| window_connection(&self.snapshot.screen, &self.snapshot.kept, workspace),
            std::time::Instant::now(),
        );
        for mut group in groups {
            let empty = group.rows.is_empty();
            group.rows.retain(|index| matches(&listed[*index]));
            // While searching, a group without a match is not there.
            if group.rows.is_empty() && (!empty || !query.trim().is_empty()) {
                continue;
            }
            let reached = group.section != Section::NotConnected;
            let mut rows: Vec<AnyElement> = Vec::new();
            if !self.section_collapsed(&group.section) {
                for index in &group.rows {
                    let workspace = &listed[*index];
                    let current = Some(workspace) == shown;
                    let row = self.workspace_row(*index, workspace, current, reached, cx);
                    let expanded = self.below_row(workspace, cx);
                    let lit = self.sidebar_lit.as_ref() == Some(workspace)
                        || (!current && self.sidebar_selection.contains(workspace));
                    let under = theme.surface[2].opacity(0.5);
                    rows.push(workspace_card(row, expanded, lit, under));
                }
            }
            workspaces.push(self.section(&group, rows, cx));
        }
        // Until the list is read there is nothing to say about it.
        let empty = shown.is_none()
            && listed.is_empty()
            && !matches!(self.snapshot.screen, Screen::Starting);
        let empty = empty.then(|| {
            div()
                .px_4()
                .py_8()
                .text_center()
                .text_size(ui_px(design::metrics::TEXT_XS))
                .text_color(theme.text_muted)
                .child("No workspaces yet")
        });
        let search = self
            .sidebar_search
            .as_ref()
            .filter(|_| !listed.is_empty() || shown.is_some());
        let projects = div()
            .flex()
            .flex_col()
            .children(empty)
            .children(workspaces)
            .into_any_element();
        // Threads of every open workspace (legacy `ThreadList`), above
        // the projects.
        let entity = cx.entity().downgrade();
        let open: Vec<_> = self
            .threads
            .in_order(listed)
            .map(|(workspace, read)| {
                let current = Some(workspace) == shown;
                agent_threads::OpenThreads {
                    workspace,
                    name: self.snapshot.history.name(workspace).into(),
                    read,
                    focused: current
                        .then(|| self.canvas.as_ref()?.1.read(cx).focused_panel())
                        .flatten(),
                    renaming: current.then(|| self.card_rename()).flatten(),
                }
            })
            .collect();
        let content = agent_threads::render(
            &open,
            &query,
            self.attention_collapsed(),
            projects,
            move |action, window, cx| {
                let _ = entity.update(cx, |view, cx| view.thread_action(action, window, cx));
            },
            cx,
        );
        div()
            .id("app-sidebar")
            .relative()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            // Legacy: surface-1 mixed with transparent at the tint.
            .bg(theme.surface[1])
            .border_r(crate::native_ui::design::HAIRLINE)
            .border_color(theme.border_subtle)
            .text_color(theme.text_secondary)
            .child(
                div()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .pl(px(toggle_inset(self.fullscreen)))
                    .pr_2()
                    .child(bind_button_action(
                        design::muted_icon_button(
                            "hide-sidebar",
                            Glyph::PanelLeft,
                            "Hide Sidebar",
                            cx,
                        ),
                        cx,
                        |view, _, cx| {
                            view.set_sidebar_hidden(true, cx);
                        },
                    ))
                    // Legacy `SidebarSectionHeader large`: the wordmark sits
                    // in the header bar beside the hide button.
                    .child(
                        div()
                            .ml_2()
                            .size(ui_px(LOGO_BOX))
                            .flex_none()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .mt(ui_px(LOGO_TOP))
                                    .child(design::logo(LOGO_HEIGHT, theme.text_primary)),
                            ),
                    )
                    .child(div().flex_1().h_full().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, event: &MouseDownEvent, window, _| {
                            drag_window(event, window)
                        }),
                    ))
                    // Legacy `openWorkspace` plus: toggles the picker below it.
                    .child(
                        div().flex().flex_col().child(
                            div().relative().child(bind_button_action(
                                design::icon_button(
                                    "open-workspace",
                                    Glyph::Plus,
                                    "Open Workspace…",
                                )
                                .map(design::wide_glyph)
                                .selected(self.workspace_picker_open),
                                cx,
                                |view, window, cx| view.toggle_workspace_picker(window, cx),
                            )),
                        ),
                    ),
            )
            .children(search.map(|search| {
                div().flex_none().px_2().pt_1().pb_1().child(
                    // Legacy `SearchField` here is `h-7`: a faint fill under
                    // the pointer, a firmer one while it is being typed in.
                    div()
                        .h(ui_px(28.0))
                        .rounded_md()
                        .flex()
                        .items_center()
                        .map(|field| match self.search_focused {
                            true => field.bg(theme.text_primary.opacity(0.07)),
                            false => {
                                let under = theme.text_primary.opacity(0.05);
                                field.hover(move |field| field.bg(under))
                            }
                        })
                        .child(
                            Input::new(search)
                                .small()
                                .text_size(ui_px(13.0))
                                .appearance(false)
                                .cleanable(true)
                                // Legacy puts the glyph 4.5px in, 8px before the text.
                                .prefix(
                                    div().ml(ui_px(-3.5)).mr(ui_px(3.5)).child(
                                        design::icon(Glyph::Search)
                                            .size(ui_px(14.0))
                                            .text_color(theme.text_muted),
                                    ),
                                )
                                .aria_label("Search"),
                        ),
                )
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("sidebar-workspaces")
                            .track_focus(&self.sidebar_focus)
                            .on_key_down(cx.listener(
                                |view, event: &gpui_kit::KeyDownEvent, window, cx| {
                                    if view.delete_key_in_sidebar(event, window, cx) {
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_2()
                            // Clear of the buttons that float over its end.
                            .pb(px(80.0))
                            .child(content),
                    )
                    // Rows scrolling up fade out under the search field.
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(ui_px(12.0))
                            .bg(linear_gradient(
                                180.0,
                                linear_color_stop(theme.surface[1], 0.0),
                                linear_color_stop(theme.surface[1].opacity(0.0), 1.0),
                            )),
                    )
                    // The list scrolls behind the buttons and fades out, no
                    // hard edge; only the buttons take the pointer.
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .pt(ui_px(64.0))
                            .pb_2()
                            .bg(linear_gradient(
                                0.0,
                                linear_color_stop(theme.surface[1], 0.25),
                                linear_color_stop(theme.surface[1].opacity(0.0), 1.0),
                            ))
                            .children(repository.map(|button| div().occlude().child(button)))
                            .child(div().occlude().child(usage))
                            .children(
                                self.share_computer_button(cx)
                                    .map(|button| div().occlude().child(button)),
                            )
                            .child(div().occlude().child(settings))
                            .child(div().flex_1())
                            .child(div().occlude().child(whats_new))
                            .child(div().occlude().child(update)),
                    ),
            )
            .child(
                div()
                    .id("sidebar-resize")
                    .absolute()
                    .top_0()
                    .right(ui_px(-2.0))
                    .w(ui_px(8.0))
                    .h_full()
                    .cursor_col_resize()
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        view.sidebar_edge_hovered = *over;
                        cx.notify();
                    }))
                    .on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| SidebarResize))
                    // Legacy `Splitter`: a line that comes in after a moment.
                    .children(self.sidebar_edge_hovered.then(|| {
                        resize_line(true, theme.accent)
                            .absolute()
                            .top_0()
                            .right(ui_px(2.0))
                            .h_full()
                            .with_animation(
                                "sidebar-resize-line",
                                Animation::new(Duration::from_millis(300)),
                                |line, passed| line.opacity(((passed - 0.5) * 2.0).max(0.0)),
                            )
                    })),
            )
            .into_any_element()
    }

    /// Whether an open workspace's panels are folded; None when there are none
    /// to show.
    fn folded(&self, workspace: &DesktopWorkspace) -> Option<bool> {
        let tree = OpenPanels::of(&self.snapshot, workspace)?.tree();
        (!tree.main.is_empty() || !tree.detached.is_empty())
            .then(|| self.folded_workspaces.contains(workspace))
    }

    fn toggle_folded(&mut self, workspace: &DesktopWorkspace, cx: &mut Context<Self>) {
        let folded = self.folded_workspaces.len();
        self.folded_workspaces.retain(|other| other != workspace);
        if self.folded_workspaces.len() == folded {
            self.folded_workspaces.push(workspace.clone());
        }
        cx.notify();
    }

    /// What an open workspace shows under its row: its panel tree, or its
    /// panels as icons while it is folded.
    fn below_row(&self, workspace: &DesktopWorkspace, cx: &Context<Self>) -> Option<AnyElement> {
        if self.folded(workspace)? {
            self.panel_icons(workspace, cx)
        } else {
            self.expanded(workspace, cx)
        }
    }

    fn panel_icons(&self, workspace: &DesktopWorkspace, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.cate().app.clone();
        let open = OpenPanels::of(&self.snapshot, workspace)?;
        let tree = open.tree();
        let (icons, more) = folded_icons(&tree);
        let count = tree.main.len() + tree.detached.len();
        let icons = icons.iter().map(|row| {
            let (folder, panel) = (workspace.clone(), row.panel.clone());
            let mark = open.mark(&row.panel);
            let button = div()
                .id(SharedString::from(format!(
                    "sidebar-icon-{}",
                    row.panel.as_str()
                )))
                .role(gpui_kit::Role::Button)
                .aria_label(SharedString::from(format!("Reveal {}", row.title)))
                .size(ui_px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(ui_px(RADIUS))
                .cursor_pointer()
                .when(mark.agent.is_none(), |icon| icon.opacity(0.8))
                .hover(|icon| {
                    icon.opacity(1.0)
                        .bg(theme.hover)
                        .text_color(theme.text_primary)
                })
                .tip(row.title.clone())
                .on_click(cx.listener(move |view, _, window, cx| {
                    let reveal = ThreadAction::Reveal(folder.clone(), panel.clone());
                    view.thread_action(reveal, window, cx)
                }))
                .child(design::Pulsing {
                    key: format!("sidebar-working-{}", row.panel.as_str()).into(),
                    busy: mark.busy,
                    icon: panel_icon(row.kind, &mark),
                });
            super::canvas::agent_title(
                div().flex_none().child(button),
                &row.panel,
                (false, mark.busy),
                cx,
            )
        });
        Some(
            div()
                .id(SharedString::from(format!(
                    "sidebar-icons-{}",
                    workspace_label(workspace)
                )))
                .role(gpui_kit::Role::Group)
                .aria_label(SharedString::from(format!("{count} panels")))
                .flex()
                .items_center()
                .gap(ui_px(2.0))
                .pl(ui_px(7.0))
                .pr(ui_px(10.0))
                .pb(ui_px(6.0))
                .text_color(theme.text_muted)
                .children(icons)
                .when(more > 0, |icons| {
                    icons.child(div().text_size(ui_px(11.0)).child(format!("+{more}")))
                })
                .into_any_element(),
        )
    }

    /// An open workspace's panel tree, under its row.
    fn expanded(&self, folder: &DesktopWorkspace, cx: &Context<Self>) -> Option<AnyElement> {
        // Legacy rows hang directly under the workspace row, without a
        // heading.
        let rows = self.tree_rows(folder, cx);
        let name = self.snapshot.history.name(folder);
        (!rows.is_empty()).then(|| {
            div()
                .id(SharedString::from(format!(
                    "sidebar-panels-{}",
                    workspace_label(folder)
                )))
                .role(gpui_kit::Role::Group)
                .aria_label(SharedString::from(format!("Panels of {name}")))
                .pb_1()
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element()
        })
    }

    /// Follows the resize edge while it is dragged.
    pub(super) fn drag_sidebar(
        &mut self,
        event: &DragMoveEvent<SidebarResize>,
        cx: &mut Context<Self>,
    ) {
        let x: Pixels = event.event.position.x;
        let width = resized_width(f32::from(x));
        if (width - self.sidebar_width).abs() >= 0.5 {
            self.sidebar_width = width;
            cx.notify();
        }
    }

    pub(super) fn thread_action(
        &mut self,
        action: agent_threads::ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use agent_threads::{CardAction, ThreadPeek, ThreadSwitch};
        match &action {
            ThreadAction::Peek(workspace, panel) => {
                self.thread_peek_end = None;
                let previous = self.thread_peek.take();
                if self.thread_peek_return.is_none()
                    && let Some((origin, canvas)) = self.canvas.as_ref()
                    && origin != workspace
                {
                    let state = canvas.update(cx, |canvas, cx| canvas.record_peek_return(cx));
                    self.thread_peek_return = Some((origin.clone(), state));
                } else if previous
                    .as_ref()
                    .is_some_and(|peek| &peek.workspace != workspace)
                    && let Some((_, canvas)) = &self.canvas
                {
                    canvas.update(cx, |canvas, cx| canvas.end_peek(cx));
                }
                self.thread_peek = Some(ThreadPeek::replace(
                    previous,
                    self.shown_workspace(),
                    workspace.clone(),
                    panel.clone(),
                ));
            }
            ThreadAction::EndPeek => {}
            // The card may go away under the pointer, which then never leaves it.
            ThreadAction::Menu(..) => self.end_thread_peek(cx),
            ThreadAction::Dismiss(workspace, panel) => {
                self.end_thread_peek(cx);
                self.threads.dismiss(workspace, panel);
                cx.notify();
            }
            ThreadAction::Reveal(workspace, _)
            | ThreadAction::AgentSettings(workspace)
            | ThreadAction::PanelMenu(workspace, ..)
            | ThreadAction::RenamePanel(workspace, _)
            | ThreadAction::Row(workspace, _)
            | ThreadAction::Card(workspace, ..) => {
                // An explicit choice takes over the temporary presentation.
                self.thread_navigation = None;
                self.thread_peek_end = None;
                self.thread_peek = None;
                if self
                    .thread_peek_return
                    .as_ref()
                    .is_some_and(|(origin, _)| origin != workspace)
                {
                    self.thread_peek_return = None;
                }
            }
            ThreadAction::ToggleAttention => {}
        }
        if let Some(switch) =
            ThreadSwitch::needed(&action, &self.snapshot.screen, self.thread_switch.as_ref())
        {
            let target = switch.workspace().clone();
            if matches!(action, ThreadAction::Row(..)) {
                // The row's workspace may not be open yet.
                self.switch_workspace(target, cx);
                self.thread_switch = Some(switch);
                return;
            }
            self.thread_switch = Some(switch);
            self.show_thread_workspace(target, cx);
            return;
        }
        match action {
            ThreadAction::Reveal(workspace, panel) => {
                self.thread_switch = None;
                self.reveal_panel(&workspace, &panel, window, cx);
            }
            ThreadAction::Peek(_, panel) => {
                self.thread_switch = None;
                self.thread_navigation = None;
                if let Some((_, canvas)) = &self.canvas {
                    canvas.update(cx, |canvas, cx| canvas.peek_panel(&panel, window, cx));
                }
            }
            // The pointer may be on its way to the next thread.
            ThreadAction::EndPeek => {
                let leave = cx.background_executor().timer(PEEK_LEAVE);
                self.thread_peek_end = Some(cx.spawn(async move |view, cx| {
                    leave.await;
                    let _ = view.update(cx, |view, cx| view.end_thread_peek(cx));
                }));
            }
            ThreadAction::AgentSettings(_) => {
                self.thread_switch = None;
                self.show_settings(Some(SettingsPage::Agents), cx);
            }
            ThreadAction::Row(workspace, action) => {
                self.thread_switch = None;
                self.run_row_action(&workspace, action, window, cx);
            }
            ThreadAction::Menu(workspace, panel, at) => {
                self.open_card_menu(&workspace, &panel, at, window, cx);
            }
            ThreadAction::PanelMenu(_, panel, at) => {
                self.thread_switch = None;
                self.open_sidebar_menu(MenuTarget::Panel(panel), At::Pointer(at), window, cx);
            }
            ThreadAction::RenamePanel(_, panel) => {
                self.thread_switch = None;
                self.begin_panel_rename(&panel, false, window, cx);
            }
            ThreadAction::Card(workspace, panel, action) => {
                self.thread_switch = None;
                match (action, &self.canvas) {
                    (CardAction::Rename, _) => self.begin_panel_rename(&panel, true, window, cx),
                    (CardAction::Close, Some((_, canvas))) => {
                        canvas.update(cx, |canvas, cx| canvas.close_panels(&[panel], window, cx));
                    }
                    (CardAction::Review, _) => {
                        // Where the review goes is picked around the panel.
                        self.reveal_panel(&workspace, &panel, window, cx);
                        if let Some((_, canvas)) = &self.canvas {
                            canvas.update(cx, |canvas, cx| {
                                canvas.review_agent_changes(&panel, window, cx);
                            });
                        }
                    }
                    (CardAction::Close, None) => {}
                }
            }
            // Done above.
            ThreadAction::Dismiss(..) => {}
            ThreadAction::ToggleAttention => {
                self.toggle_tree_collapsed(ATTENTION_KEY, cx);
            }
        }
    }

    fn attention_collapsed(&self) -> bool {
        self.snapshot.ui_state.as_ref().is_some_and(|state| {
            let mut collapsed = state.sidebar_tree_collapsed.iter();
            collapsed.any(|key| key == ATTENTION_KEY)
        })
    }

    /// Whether the sidebar shows the card of this thread.
    pub(super) fn shows_card(
        &self,
        workspace: &DesktopWorkspace,
        panel: &PanelId,
        cx: &App,
    ) -> bool {
        let name = self.snapshot.history.name(workspace);
        !self.sidebar_hidden
            && !self.attention_collapsed()
            && self.threads.thread(workspace, panel).is_some_and(|thread| {
                agent_threads::matches_search(&self.sidebar_query(cx), &[&thread.title, &name])
            })
    }

    fn end_thread_peek(&mut self, cx: &mut Context<Self>) {
        self.thread_peek_end = None;
        let Some(peek) = self.thread_peek.take() else {
            return;
        };
        let pending = self.thread_switch.is_some();
        self.thread_switch = None;
        self.thread_navigation = None;
        if let Some((_, canvas)) = &self.canvas {
            canvas.update(cx, |canvas, cx| canvas.end_peek(cx));
        }
        if let Some(origin) = peek.return_to
            && (pending || self.shown_workspace() != Some(&origin))
        {
            // The target may be opening even though the view still shows the
            // origin. Queue the return so it also wins that race.
            self.show_thread_workspace(origin, cx);
        } else {
            self.thread_peek_return = None;
        }
    }

    fn show_thread_workspace(&mut self, workspace: DesktopWorkspace, cx: &mut Context<Self>) {
        // Dropping the earlier receipt cancels an unaccepted presentation.
        self.thread_navigation = None;
        let (shown, delivered) = tokio::sync::oneshot::channel();
        self.request(Request::ShowKeptWorkspace { workspace, shown }, cx);
        self.thread_navigation = Some(cx.spawn(async move |view, cx| {
            if !matches!(delivered.await, Ok(true)) {
                let _ = view.update(cx, |view, cx| {
                    view.thread_switch = None;
                    view.thread_peek = None;
                    view.thread_peek_return = None;
                    cx.notify();
                });
            }
        }));
    }

    /// What the sidebar's search field holds.
    fn sidebar_query(&self, cx: &App) -> SharedString {
        self.sidebar_search
            .as_ref()
            .map(|search| search.read(cx).value())
            .unwrap_or_default()
    }

    pub(super) fn ensure_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_search.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
            cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
            self.sidebar_search = Some(search);
        }
    }

    /// Does what a thread of another workspace asked once that one shows.
    pub(super) fn finish_thread_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use agent_threads::SwitchProgress;
        let Some(switch) = &mut self.thread_switch else {
            return;
        };
        match switch.progress(&self.snapshot.screen) {
            SwitchProgress::Waiting => {}
            SwitchProgress::Elsewhere => self.thread_switch = None,
            SwitchProgress::Shown => {
                if let Some(switch) = self.thread_switch.take() {
                    self.thread_action(switch.action, window, cx);
                }
            }
        }
    }

    /// Collapses or expands a sidebar tree row, persisted in the device's
    /// shell state.
    pub(super) fn toggle_tree_collapsed(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(mut state) = self.snapshot.ui_state.clone() else {
            return;
        };
        state.toggle_collapsed(key);
        self.request(Request::SaveUiState(state), cx);
        cx.notify();
    }

    /// The keep-awake toggle (legacy toolbar `KeepAwakeButton`): filled
    /// while the runtime's machine is kept awake, with the time left.
    /// Reads the threads of every open workspace, and again when the next
    /// agent's wait has lasted long enough to show.
    pub(super) fn watch_threads(&mut self, cx: &mut Context<Self>) {
        let now = self.thread_clock.elapsed();
        let next = self.threads.read_snapshot(&self.snapshot, now);
        // A thread that is answered meanwhile leaves the list under the pointer.
        if let Some(peeked) = &self.thread_peek
            && self.shown_workspace() == Some(&peeked.workspace)
            && self.thread_switch.is_none()
            && !self.threads.lists(&peeked.workspace, &peeked.panel)
        {
            self.end_thread_peek(cx);
        }
        if self.thread_wake.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        self.thread_wake = next.map(|at| {
            let timer = cx.background_executor().timer(at.saturating_sub(now));
            let task = cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    view.thread_wake = None;
                    view.watch_threads(cx);
                    cx.notify();
                });
            });
            (at, task)
        });
    }

    /// Remembers the dragged width once the resize edge is released.
    pub(super) fn save_sidebar_width(&mut self, cx: &mut Context<Self>) {
        // Unread state stays untouched rather than replaced by defaults.
        let Some(mut state) = self.snapshot.ui_state.clone() else {
            return;
        };
        if state.sidebar_width == Some(self.sidebar_width) {
            return;
        }
        state.sidebar_width = Some(self.sidebar_width);
        self.request(Request::SaveUiState(state), cx);
    }

    /// Takes the remembered width when the device's shell state arrives.
    pub(super) fn sync_sidebar_width(&mut self, next: Option<&cate_desktop::DesktopUiState>) {
        if self.snapshot.ui_state.as_ref() != next
            && let Some(width) = next.and_then(|state| state.sidebar_width)
        {
            self.sidebar_width = resized_width(width);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_desktop::SidebarComputer;
    use cate_transport::machine::MachineTarget;

    #[test]
    fn a_workspace_on_another_computer_is_known_by_that_computers_name() {
        let remote = |target| DesktopWorkspace::Remote {
            target,
            folder: "/srv/project".into(),
        };
        let ssh = remote(MachineTarget::Ssh("user@build.example".parse().unwrap()));
        let wsl = remote(MachineTarget::Wsl {
            distribution: "Ubuntu".into(),
        });
        let shared = DesktopWorkspace::Direct {
            scope: [7; 32],
            workspace: None,
        };
        let history = super::super::workspace_list::WorkspaceHistory {
            sidebar: vec![SidebarComputer {
                computer: cate_client::ListedComputer {
                    update: None,
                    key: shared.computer_key(),
                    kind: cate_client::ComputerKind::Paired,
                    name: "studio".into(),
                    state: None,
                    live: false,
                    devices: Vec::new(),
                    network: None,
                },
                workspaces: Vec::new(),
            }],
            ..Default::default()
        };
        let computer = |workspace: DesktopWorkspace| history.computer(&workspace);
        assert_eq!(computer(DesktopWorkspace::Local("/project".into())), None);
        assert_eq!(computer(ssh), Some("user@build.example".into()));
        assert_eq!(computer(wsl), Some("WSL: Ubuntu".into()));
        assert_eq!(computer(shared), Some("studio".into()));
        assert_eq!(
            computer(DesktopWorkspace::Direct {
                scope: [8; 32],
                workspace: None,
            }),
            Some("Remote computer".into())
        );
    }

    #[test]
    fn a_collapsed_canvas_hides_its_panels_and_keeps_its_disclosure() {
        let row = |id: &str, kind, depth| TreeRow {
            panel: PanelId::new(id).unwrap(),
            title: id.into(),
            kind,
            depth,
        };
        let rows = || {
            vec![
                row("c1", PanelKind::Canvas, 0),
                row("t1", PanelKind::Terminal, 1),
                row("c2", PanelKind::Canvas, 0),
                row("e1", PanelKind::Editor, 0),
            ]
        };
        let shown = |rows: Vec<(TreeRow, Option<bool>)>| -> Vec<(String, Option<bool>)> {
            rows.into_iter()
                .map(|(row, disclosure)| (row.panel.as_str().to_owned(), disclosure))
                .collect()
        };
        let c1 = PanelId::new("c1").unwrap();
        assert_eq!(
            shown(disclosed_rows(rows(), |_| false)),
            [
                ("c1".into(), Some(false)),
                ("t1".into(), None),
                ("c2".into(), None),
                ("e1".into(), None)
            ]
        );
        assert_eq!(
            shown(disclosed_rows(rows(), |panel| *panel == c1)),
            [
                ("c1".into(), Some(true)),
                ("c2".into(), None),
                ("e1".into(), None)
            ]
        );
        let workspace = DesktopWorkspace::Local("/w".into());
        assert_eq!(canvas_collapse_key(&workspace, &c1), "/w:canvas:c1");
    }

    #[test]
    fn the_resize_edge_keeps_the_legacy_bounds() {
        assert_eq!(resized_width(100.0), MIN_WIDTH);
        assert_eq!(resized_width(300.0), 300.0);
        assert_eq!(resized_width(900.0), MAX_WIDTH);
    }

    #[test]
    fn sidebar_lists_both_canvas_terminal_targets_without_a_canvas_view() {
        use cate_model::{
            Batch, CANVAS_DEFINITION, CanvasId, DockId, NodeId, Operation, Panel, PanelRegistry,
            PlacementTarget, Rect, TERMINAL_DEFINITION,
        };

        let canvas = CanvasId::new("c1").unwrap();
        let owner = PanelId::new("canvas-panel").unwrap();
        let panel = |kind, title: &str, canvas| Panel {
            kind,
            title: title.into(),
            canvas,
            worktree: None,
            fields: Default::default(),
        };
        let mut operations = vec![Operation::CreatePanel {
            id: owner.clone(),
            panel: panel(PanelKind::Canvas, "Canvas", Some(canvas.clone())),
            target: PlacementTarget::window(WindowId::main()),
        }];
        for (node, id, x) in [("n1", "p1", 0.0), ("n2", "p2", 400.0)] {
            operations.push(Operation::CreatePanel {
                id: PanelId::new(id).unwrap(),
                panel: panel(PanelKind::Terminal, id, None),
                target: PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: NodeId::new(node).unwrap(),
                    stack: DockId::new(format!("stack-{node}")).unwrap(),
                    rect: Rect {
                        x,
                        y: 0.0,
                        width: 300.0,
                        height: 200.0,
                    },
                },
            });
        }
        let registry = PanelRegistry::new([&CANVAS_DEFINITION, &TERMINAL_DEFINITION]).unwrap();
        let mut document = Document::default();
        document
            .apply_batch(
                &Batch {
                    operations,
                    discard: Default::default(),
                },
                |change| registry.validate_document(change.after),
            )
            .unwrap();

        let tree = panel_tree(&document, None, &|_| None);
        assert_eq!(tree.main[0].panel, owner);
        let targets: Vec<_> = tree
            .main
            .iter()
            .filter(|row| row.depth == 1)
            .map(|row| (row.panel.as_str(), row.title.as_str(), row.kind))
            .collect();
        assert_eq!(
            targets,
            [
                ("p1", "p1", PanelKind::Terminal),
                ("p2", "p2", PanelKind::Terminal)
            ]
        );
        assert!(tree.detached.is_empty());
    }

    #[test]
    fn panels_group_by_worktree_and_detached_windows_follow_the_main_one() {
        use cate_model::{Panel, Window, Worktree, WorktreeId};
        let panel = |id: &str, worktree: Option<&str>| {
            (
                PanelId::new(id).unwrap(),
                Panel {
                    kind: PanelKind::Terminal,
                    title: id.into(),
                    canvas: None,
                    worktree: worktree.map(|id| WorktreeId::new(id).unwrap()),
                    fields: Default::default(),
                },
            )
        };
        let worktree = |path: &str, status| Worktree {
            path: path.into(),
            color: "blue".into(),
            label: None,
            pr_number: None,
            status,
        };
        let document = Document {
            panels: [
                panel("feature-a", Some("feature")),
                panel("root-a", Some("root")),
                panel("plain", None),
                panel("feature-b", Some("feature")),
                panel("gone", Some("removing")),
                panel("away", None),
            ]
            .into(),
            worktrees: [
                ("feature", worktree("/w/feature", WorktreeStatus::Ready)),
                ("removing", worktree("/w/old", WorktreeStatus::Removing)),
                ("root", worktree("/w/root", WorktreeStatus::Ready)),
            ]
            .map(|(id, worktree)| (WorktreeId::new(id).unwrap(), worktree))
            .into(),
            windows: [
                (
                    WindowId::main(),
                    Window {
                        panels: ["feature-a", "root-a", "gone", "plain", "feature-b"]
                            .map(|id| PanelId::new(id).unwrap())
                            .to_vec(),
                    },
                ),
                (
                    WindowId::new("detached").unwrap(),
                    Window {
                        panels: ["away"].map(|id| PanelId::new(id).unwrap()).to_vec(),
                    },
                ),
            ]
            .into(),
            ..Document::default()
        };
        let tree = panel_tree(&document, Some("/w/root/"), &|_| None);
        let titles =
            |rows: &[TreeRow]| rows.iter().map(|row| row.title.clone()).collect::<Vec<_>>();
        assert_eq!(
            titles(&tree.main),
            ["root-a", "plain", "feature-a", "feature-b", "gone"]
        );
        assert_eq!(titles(&tree.detached), ["away"]);
    }

    #[test]
    fn an_empty_document_has_no_panel_rows() {
        assert!(panel_tree(&Document::default(), None, &|_| None).is_empty());
    }

    #[test]
    fn terminal_rows_show_their_tab_title() {
        use cate_model::{Panel, Window};
        let panel = |kind, title: &str| Panel {
            kind,
            title: title.into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let ids = ["shell", "renamed", "editor"].map(|id| PanelId::new(id).unwrap());
        let mut document = Document {
            panels: [
                (ids[0].clone(), panel(PanelKind::Terminal, "")),
                (ids[1].clone(), panel(PanelKind::Terminal, "Build")),
                (ids[2].clone(), panel(PanelKind::Editor, "")),
            ]
            .into(),
            windows: [(
                WindowId::main(),
                Window {
                    panels: ids.to_vec(),
                },
            )]
            .into(),
            ..Document::default()
        };
        let vim = |_: &PanelId| {
            Some(ForegroundProgram {
                name: Some("vim".into()),
            })
        };
        let titles = |tree: PanelTree| {
            tree.main
                .into_iter()
                .map(|row| row.title)
                .collect::<Vec<_>>()
        };
        // A default-titled terminal shows its program, like its tab; a
        // caption (a rename) wins over the program.
        assert_eq!(
            titles(panel_tree(&document, None, &vim)),
            ["vim", "Build", "Editor"]
        );
        assert_eq!(
            titles(panel_tree(&document, None, &|_| None)),
            ["Terminal", "Build", "Editor"]
        );
        document.panels.get_mut(&ids[0]).unwrap().title = "Renamed".into();
        assert_eq!(
            titles(panel_tree(&document, None, &vim)),
            ["Renamed", "Build", "Editor"]
        );
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_sidebar.rs"]
mod phase2_desktop_app;

impl WorkspacesView {
    /// The app update button of the sidebar footer (legacy `UpdateButton`):
    /// what's new after an update, Check for updates, a staged update's
    /// restart, or a failed one's retry. Only with automatic updates.
    fn update_button(
        &self,
        updated: bool,
        cx: &Context<Self>,
    ) -> Option<gpui_kit::component::button::Button> {
        let status = *self.app_update.as_ref()?.status.borrow();
        let ready = matches!(
            status,
            app_updates::Status::Ready | app_updates::Status::Restarting
        );
        let busy = status == app_updates::Status::Restaging;
        let failed = status == app_updates::Status::RestartBlocked;
        let updated = updated && !busy && !ready;
        let (glyph, label) = if updated {
            (Glyph::Check, "Updated: see what’s new")
        } else if busy {
            (Glyph::RefreshCw, "Checking for updates")
        } else if ready {
            (Glyph::RotateCw, "Restart to update")
        } else if failed {
            (Glyph::CircleAlert, "Update failed. Click to retry.")
        } else {
            (Glyph::RefreshCw, "Check for updates")
        };
        let color = if ready || updated {
            Some(cx.cate().app.accent)
        } else if failed {
            Some(cx.theme().danger)
        } else {
            None
        };
        Some(bind_button_action(
            design::icon_button("sidebar-update", glyph, label)
                .map(design::wide_glyph)
                .when_some(color, |button, color| {
                    button.icon(design::icon(glyph).text_color(color))
                })
                .disabled(busy || self.update_restart_requested),
            cx,
            move |view, window, cx| {
                if updated {
                    view.toggle_whats_new(cx);
                } else if failed {
                    // Restaging runs from Welcome, like the restart.
                    view.restart_to_update(cx);
                } else {
                    view.check_for_updates(window, cx);
                }
            },
        ))
    }
}

#[cfg(test)]
mod slide {
    use super::{Duration, Instant, SLIDE, Slide};

    #[test]
    fn the_sidebar_slides_shut_rather_than_jumping() {
        let slide = Slide {
            since: Instant::now(),
            from: 1.0,
        };
        assert_eq!(slide.shown(true, Duration::ZERO), 1.0);
        let half = slide.shown(true, SLIDE / 2);
        assert!(half > 0.0 && half < 1.0, "{half}");
        assert!(slide.shown(true, SLIDE).abs() < 0.001);
    }
}
