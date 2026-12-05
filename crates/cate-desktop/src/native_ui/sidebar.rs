//! The left sidebar (legacy `app/sidebar`): resizable and hideable, with the
//! Cate header, the agent threads, the workspace list with the shown
//! workspace expanded into its views and panel tree, and the utilities bar
//! (Usage, Settings, Keep Awake, What's New, update) at the bottom.

use super::{
    WorkspacesView, agent_threads, app_updates, bind_button_action,
    browser_session::BrowserScreen,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{HEADER_HEIGHT, RADIUS, ROW_HEIGHT, TEXT_MD, WINDOW_CONTROLS_INSET},
    },
    files_session::FilesScreen,
    repository_session::RepositoryScreen,
    shell::{SettingsPage, drag_window, shown_page},
    sidebar_menu::MenuTarget,
    worker::{BrowserIntent, FilesIntent, RepositoryIntent, Request, SavedWorkspaceAction, Screen},
    workspace_label,
    workspace_power::{self, PowerIntent},
    workspace_share::ShareIntent,
    workspace_usage::UsageIntent,
};
use crate::native_ui::design::ui_px;
use cate_desktop::DesktopWorkspace;
use cate_model::{Document, PanelId, PanelKind, Placement, WindowId, WorktreeStatus};
use cate_protocol::terminal_rpc::ForegroundProgram;
use gpui_kit::{
    AnyElement, ClickEvent, Context, DragMoveEvent, ElementId, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Render, SharedString, Styled, Window,
    component::{Selectable, Sizable},
    div,
    prelude::*,
    px,
};

pub(super) const MIN_WIDTH: f32 = 220.0;
/// Legacy keep-awake flyout hover intent: open after a short rest, close
/// after a short grace so the pointer can travel into the flyout.
const FLYOUT_OPEN: std::time::Duration = std::time::Duration::from_millis(140);
const FLYOUT_CLOSE: std::time::Duration = std::time::Duration::from_millis(180);

/// The keep-awake durations flyout (legacy `KeepAwakeButton`): shown while
/// the pointer rests on the button or the flyout.
#[derive(Default)]
pub(super) struct KeepAwakeFlyout {
    open: bool,
    trigger: bool,
    menu: bool,
    timer: Option<gpui_kit::Task<()>>,
}

impl KeepAwakeFlyout {
    /// Records a hover change; returns the delay before it applies, if any.
    fn hover(&mut self, menu: bool, hovered: bool) -> Option<std::time::Duration> {
        if menu {
            self.menu = hovered;
        } else {
            self.trigger = hovered;
        }
        match (self.open, self.trigger || self.menu) {
            (false, true) => Some(FLYOUT_OPEN),
            (true, false) => Some(FLYOUT_CLOSE),
            _ => None,
        }
    }

    /// Applies the hover after its delay; returns whether it changed.
    fn settle(&mut self) -> bool {
        let wanted = self.trigger || self.menu;
        let changed = self.open != wanted;
        self.open = wanted;
        changed
    }

    /// A pick or a click closes the flyout at once.
    fn close(&mut self) {
        *self = Self::default();
    }
}
/// The wordmark's glyphs in the header bar: legacy `CateLogo` is `h-7`
/// (28 px) with 20 of its 224 viewBox units empty above the glyphs.
const LOGO_HEIGHT: f32 = 28.0 * 204.0 / 224.0;
/// The space legacy's viewBox leaves above the glyphs.
const LOGO_TOP: f32 = 28.0 - LOGO_HEIGHT;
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
                Placement::Window {
                    window: on,
                    stack,
                    index,
                } if on == window => Some(((stack.clone(), *index), panel)),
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
                    } if *on == canvas => Some(((node.clone(), stack.clone(), *index), child)),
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

/// A workspace view row (Canvas, Files, ...): a navigation row whose icon
/// lines up with the panel rows' icons.
fn view_row(
    id: &'static str,
    glyph: Glyph,
    label: &'static str,
    selected: bool,
) -> gpui_kit::component::button::Button {
    // Its icon centers over the panel rows' 11 pt icons (28 pt in).
    design::nav_item(id, glyph, label, selected).pl(ui_px(26.0))
}

fn kind_glyph(kind: PanelKind) -> Glyph {
    match kind {
        PanelKind::Terminal => Glyph::Terminal,
        PanelKind::Editor => Glyph::FileText,
        PanelKind::Browser => Glyph::Globe,
        PanelKind::Review => Glyph::GitCompare,
        PanelKind::Canvas => Glyph::LayoutDashboard,
        PanelKind::Surface => Glyph::Square,
    }
}

impl WorkspacesView {
    /// Closes the workspace view covering the canvas, if any.
    pub(super) fn show_canvas(&mut self, folder: &DesktopWorkspace, cx: &mut Context<Self>) {
        let Screen::Workspace {
            repository,
            files,
            browser,
            ..
        } = &self.snapshot.screen
        else {
            return;
        };
        let folder = folder.clone();
        let request = if matches!(repository, RepositoryScreen::Open(_)) {
            Request::Repository {
                folder,
                intent: RepositoryIntent::Close,
            }
        } else if matches!(browser, BrowserScreen::Open(_)) {
            Request::Browser {
                folder,
                intent: BrowserIntent::Close,
            }
        } else if self.files_mount.is_none()
            && matches!(
                files,
                FilesScreen::Browse(_)
                    | FilesScreen::Editor(..)
                    | FilesScreen::Image(_)
                    | FilesScreen::Pdf(_)
            )
        {
            Request::Files {
                folder,
                intent: FilesIntent::Close,
            }
        } else {
            return;
        };
        self.request(request, cx);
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

    /// Opens another workspace: back to the workspace list, then open it.
    pub(super) fn switch_workspace(&mut self, workspace: DesktopWorkspace, cx: &mut Context<Self>) {
        self.request(Request::Back, cx);
        self.request(
            Request::SavedWorkspace(workspace, SavedWorkspaceAction::Open),
            cx,
        );
    }

    fn view_rows(&self, folder: &DesktopWorkspace, cx: &Context<Self>) -> Vec<AnyElement> {
        let Screen::Workspace {
            repository,
            files,
            browser,
            ..
        } = &self.snapshot.screen
        else {
            return Vec::new();
        };
        let repository_open = matches!(repository, RepositoryScreen::Open(_));
        let browser_open = matches!(browser, BrowserScreen::Open(_));
        let files_open = self.files_mount.is_none()
            && matches!(
                files,
                FilesScreen::Browse(_)
                    | FilesScreen::Editor(..)
                    | FilesScreen::Image(_)
                    | FilesScreen::Pdf(_)
            );
        let canvas_open = !repository_open && !browser_open && !files_open;
        let mut rows: Vec<AnyElement> = Vec::new();
        {
            let folder = folder.clone();
            rows.push(
                bind_button_action(
                    view_row(
                        "workspace-canvas",
                        Glyph::LayoutDashboard,
                        "Canvas",
                        canvas_open,
                    )
                    // Surface pickers and Settings also offer "Canvas".
                    .accessibility_label("Show Canvas"),
                    cx,
                    move |view, _, cx| view.show_canvas(&folder, cx),
                )
                .into_any_element(),
            );
        }
        if !matches!(files, FilesScreen::Unavailable) {
            // While a canvas Files panel holds the Files view, this row takes
            // it back to the main area.
            let mounted = self.files_mount.is_some();
            let editing = !mounted
                && matches!(
                    files,
                    FilesScreen::Editor(..) | FilesScreen::Image(_) | FilesScreen::Pdf(_)
                );
            let browsing = !mounted && matches!(files, FilesScreen::Browse(_));
            let folder = folder.clone();
            rows.push(
                bind_button_action(
                    view_row(
                        "workspace-files",
                        Glyph::Files,
                        if editing { "Browse Files" } else { "Files" },
                        files_open,
                    )
                    // Surface pickers also offer "Files".
                    .accessibility_label(if editing {
                        "Browse Files"
                    } else {
                        "Show Files"
                    }),
                    cx,
                    move |view, _, cx| {
                        let intent = if editing {
                            FilesIntent::Browse
                        } else if browsing {
                            return;
                        } else {
                            FilesIntent::Open
                        };
                        view.request(
                            Request::Files {
                                folder: folder.clone(),
                                intent,
                            },
                            cx,
                        );
                    },
                )
                .into_any_element(),
            );
        }
        if !matches!(repository, RepositoryScreen::Unavailable) {
            let folder = folder.clone();
            rows.push(
                bind_button_action(
                    view_row(
                        "workspace-repository",
                        Glyph::GitPullRequest,
                        "Repository",
                        repository_open,
                    ),
                    cx,
                    move |view, _, cx| {
                        if !repository_open {
                            view.request(
                                Request::Repository {
                                    folder: folder.clone(),
                                    intent: RepositoryIntent::Open,
                                },
                                cx,
                            );
                        }
                    },
                )
                .into_any_element(),
            );
        }
        if !matches!(browser, BrowserScreen::Unavailable) {
            let folder = folder.clone();
            rows.push(
                bind_button_action(
                    view_row(
                        "workspace-browser-library",
                        Glyph::Library,
                        "Browser Library",
                        browser_open,
                    ),
                    cx,
                    move |view, _, cx| {
                        if !browser_open {
                            view.request(
                                Request::Browser {
                                    folder: folder.clone(),
                                    intent: BrowserIntent::Open,
                                },
                                cx,
                            );
                        }
                    },
                )
                .into_any_element(),
            );
        }
        rows
    }

    fn tree_rows(&self, folder: &DesktopWorkspace, cx: &Context<Self>) -> Vec<AnyElement> {
        let Screen::Workspace {
            document: Some(document),
            terminals,
            ..
        } = &self.snapshot.screen
        else {
            return Vec::new();
        };
        let theme = cx.cate().app.clone();
        let root = match folder {
            DesktopWorkspace::Local(path) => path.to_str(),
            _ => None,
        };
        let tree = panel_tree(&document.document, root, &|panel| {
            super::canvas::terminal_titled_program(
                terminals.get(panel)?.foreground.as_ref(),
                self.snapshot.agent_activity.as_deref(),
                panel,
            )
        });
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
            let menu_panel = row.panel.clone();
            // Legacy marked a terminal listening on a port with a faint dot.
            let listening = terminals
                .get(&row.panel)
                .is_some_and(|pane| !pane.ports.is_empty());
            let rename = self.render_panel_rename(&row.panel, cx);
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "sidebar-panel-{}",
                    row.panel.as_str()
                ))))
                .role(gpui_kit::Role::Button)
                .aria_label(SharedString::from(format!("Reveal {}", row.title)))
                .h(ui_px(ROW_HEIGHT))
                .mx(ui_px(6.0))
                .my(ui_px(2.0))
                .pl(ui_px(
                    28.0 + 12.0 * f32::from(row.depth)
                        - if disclosure.is_some() { 17.0 } else { 0.0 },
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
                    view.reveal_panel(&folder, &panel, window, cx)
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        view.open_sidebar_menu(MenuTarget::Panel(menu_panel.clone()), event, cx)
                    }),
                )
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
                        .size(ui_px(11.0))
                        .child(
                            design::icon(if collapsed {
                                Glyph::ChevronRight
                            } else {
                                Glyph::ChevronDown
                            })
                            .size(ui_px(11.0)),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.toggle_tree_collapsed(&toggled, cx);
                        }))
                }))
                .child(
                    design::icon(kind_glyph(row.kind))
                        .size(ui_px(11.0))
                        .text_color(theme.text_muted),
                )
                .child(rename.unwrap_or_else(|| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(row.title)
                        .into_any_element()
                }))
                .when(listening, |row| {
                    row.child(
                        div()
                            .id("sidebar-listening-port")
                            .role(gpui_kit::Role::Label)
                            .flex_none()
                            .size(ui_px(6.0))
                            .rounded_full()
                            .bg(theme.text_muted)
                            .opacity(0.5)
                            .aria_label("Listening on a port"),
                    )
                })
                .into_any_element()
        };
        let mut rows: Vec<AnyElement> = disclosed_rows(tree.main, &collapsed)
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
                disclosed_rows(tree.detached, &collapsed)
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
        share: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let label = workspace_label(workspace);
        let target = workspace.clone();
        let menu_target = workspace.clone();
        let dropped = workspace.clone();
        let selected = !current && self.sidebar_selection.contains(workspace);
        let drop_line = theme.accent.opacity(0.6);
        let drag = super::sidebar_selection::WorkspaceDrag {
            workspace: workspace.clone(),
            label: self.snapshot.history.name(workspace),
        };
        div()
            .id(("sidebar-workspace", index))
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
            .text_color(if current {
                theme.text_primary
            } else {
                theme.text_secondary
            })
            .when(selected, |row| row.bg(theme.accent.opacity(0.18)))
            .when(!current, |row| {
                row.cursor_pointer().hover(|row| row.bg(theme.hover))
            })
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                view.click_workspace_row(
                    target.clone(),
                    event.modifiers(),
                    event.click_count(),
                    window,
                    cx,
                )
            }))
            // Rows reorder by dragging while nothing is multi-selected.
            .when(self.sidebar_selection.len() < 2, |row| {
                row.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
            })
            .drag_over::<super::sidebar_selection::WorkspaceDrag>(move |row, _, _, _| {
                row.border_t_2().border_color(drop_line)
            })
            .on_drop(cx.listener(
                move |view, drag: &super::sidebar_selection::WorkspaceDrag, _, cx| {
                    view.drop_workspace_row(&drag.workspace, &dropped, cx)
                },
            ))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    view.open_sidebar_menu(MenuTarget::Workspace(menu_target.clone()), event, cx)
                }),
            )
            .child(
                design::icon(if current {
                    Glyph::FolderOpen
                } else {
                    Glyph::Folder
                })
                .size(ui_px(15.0))
                .text_color(theme.text_muted),
            )
            .child(
                self.render_workspace_rename(workspace, cx)
                    .unwrap_or_else(|| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.snapshot.history.name(workspace))
                            .into_any_element()
                    }),
            )
            .children(share)
            .into_any_element()
    }

    /// The left sidebar of a workspace window.
    pub(super) fn sidebar(&self, folder: &DesktopWorkspace, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let share = {
            let folder = folder.clone();
            bind_button_action(
                design::icon_button("workspace-share", Glyph::Share, "Share"),
                cx,
                move |view, _, cx| {
                    view.request(
                        Request::Share {
                            folder: folder.clone(),
                            intent: ShareIntent::Toggle,
                        },
                        cx,
                    )
                },
            )
        };
        let usage = {
            let folder = folder.clone();
            bind_button_action(
                design::icon_button("workspace-historical-usage", Glyph::ChartNoAxes, "Usage"),
                cx,
                move |view, _, cx| {
                    view.request(
                        Request::HistoricalUsage {
                            folder: folder.clone(),
                            intent: UsageIntent::Toggle,
                        },
                        cx,
                    )
                },
            )
        };
        let keep_awake = self.keep_awake_button(folder, cx);
        let settings_shown = shown_page(self.settings_page, self.open_pages()).is_some();
        let settings = {
            let folder = folder.clone();
            bind_button_action(
                design::icon_button("workspace-settings", Glyph::Settings, "Settings")
                    .selected(settings_shown),
                cx,
                move |view, _, cx| {
                    let shown = shown_page(view.settings_page, view.open_pages()).is_some();
                    view.show_settings(&folder, (!shown).then_some(SettingsPage::Appearance), cx);
                },
            )
        };
        // Unread notes after an update tint the button (legacy `pending`).
        let unread = self.whats_new_launch() == super::whats_new::Launch::Pending;
        let whats_new = bind_button_action(
            design::icon_button(
                "whats-new",
                Glyph::FileText,
                if unread {
                    "Updated: see what's new"
                } else {
                    "What's New"
                },
            )
            .selected(self.whats_new_open)
            .when(unread, |button| {
                button.icon(design::icon(Glyph::FileText).text_color(cx.cate().app.accent))
            }),
            cx,
            |view, _, cx| view.toggle_whats_new(cx),
        );
        let update_ready = self.app_update.as_ref().is_some_and(|update| {
            matches!(
                *update.status.borrow(),
                app_updates::Status::Ready | app_updates::Status::RestartBlocked
            )
        });
        let update = update_ready.then(|| {
            bind_button_action(
                design::primary_button("sidebar-update", "Update").xsmall(),
                cx,
                // Reopens the update-ready dialog (legacy update button).
                |view, _, cx| {
                    if view.app_update.as_ref().is_some_and(|update| {
                        update.reopen_ready_dialog(&mut view.update_dialog_dismissed)
                    }) {
                        cx.notify();
                    } else {
                        view.request(Request::Back, cx);
                    }
                },
            )
        });
        // Threads of the shown workspace (legacy `ThreadList`).
        let threads = match &self.snapshot.screen {
            Screen::Workspace {
                document: Some(document),
                terminals,
                ..
            } => {
                let agents = &self.snapshot.agents;
                let groups = agent_threads::group(
                    agent_threads::all_threads(
                        &document.document,
                        self.snapshot.agent_activity.as_deref(),
                        terminals,
                        &self.ran_terminals,
                        |provider| agents.hook_mode(provider),
                        &agents.hooks_need_approval,
                    ),
                    &self.acknowledged_threads,
                    |panel| {
                        self.snapshot.ui_state.as_ref().is_some_and(|state| {
                            agent_threads::snoozed_until(
                                &state.sidebar_thread_snoozes,
                                panel,
                                jiff::Timestamp::now().as_millisecond(),
                            )
                        })
                    },
                );
                let entity = cx.entity().downgrade();
                let folder = folder.clone();
                let settled_open = self
                    .snapshot
                    .ui_state
                    .as_ref()
                    .is_some_and(|state| state.sidebar_settled_open);
                Some(agent_threads::render(
                    &groups,
                    &self.snapshot.thread_activity,
                    (settled_open, self.snoozed_threads_open),
                    move |action, window, cx| {
                        let _ = entity.update(cx, |view, cx| {
                            view.thread_action(&folder, action, window, cx)
                        });
                    },
                    cx,
                ))
            }
            _ => None,
        };
        let listed = &self.snapshot.history.listed;
        let mut workspaces: Vec<AnyElement> = Vec::new();
        let mut current_shown = false;
        let mut share = Some(share.into_any_element());
        for (index, workspace) in listed.iter().enumerate() {
            let current = workspace == folder;
            workspaces.push(self.workspace_row(
                index,
                workspace,
                current,
                if current { share.take() } else { None },
                cx,
            ));
            if current {
                current_shown = true;
                workspaces.push(self.expanded(folder, cx));
            }
        }
        if !current_shown {
            workspaces.insert(0, self.expanded(folder, cx));
            workspaces.insert(
                0,
                self.workspace_row(listed.len(), folder, true, share.take(), cx),
            );
        }
        div()
            .id("app-sidebar")
            .relative()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            // Legacy: surface-1 mixed with transparent at the tint.
            .bg(theme.surface[1].opacity(super::sidebar_settings::current(cx).tint_opacity))
            .border_r_1()
            .border_color(theme.border_subtle)
            .text_color(theme.text_secondary)
            .child(
                div()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl(px(WINDOW_CONTROLS_INSET))
                    .pr_2()
                    .child(bind_button_action(
                        design::icon_button("hide-sidebar", Glyph::PanelLeft, "Hide Sidebar"),
                        cx,
                        |view, _, cx| {
                            view.sidebar_hidden = true;
                            cx.notify();
                        },
                    ))
                    // Legacy `SidebarSectionHeader large`: the wordmark sits
                    // in the header bar beside the hide button.
                    .child(
                        div()
                            .ml_1()
                            .mt(px(LOGO_TOP))
                            .flex_none()
                            .child(design::logo(LOGO_HEIGHT, theme.text_primary)),
                    )
                    .child(div().flex_1().h_full().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, event: &MouseDownEvent, window, _| {
                            drag_window(event, window)
                        }),
                    ))
                    .child(bind_button_action(
                        design::icon_button(
                            "back-to-workspaces",
                            Glyph::House,
                            "Back to Workspaces",
                        ),
                        cx,
                        |view, _, cx| view.request(Request::Back, cx),
                    )),
            )
            .child(
                div()
                    .id("sidebar-workspaces")
                    .track_focus(&self.sidebar_focus)
                    .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                        if view.delete_key_in_sidebar(event, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_2()
                    .children(threads)
                    .child(design::section_label("Projects", cx))
                    .children(workspaces),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .pt_1()
                    .pb_2()
                    .child(usage)
                    .child(settings)
                    .child(keep_awake)
                    .child(div().flex_1())
                    .child(whats_new)
                    .children(update),
            )
            .child(
                div()
                    .id("sidebar-resize")
                    .absolute()
                    .top_0()
                    .right(ui_px(-2.0))
                    .w(ui_px(4.0))
                    .h_full()
                    .cursor_col_resize()
                    .hover(|edge| edge.bg(theme.accent.opacity(0.3)))
                    .on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| SidebarResize)),
            )
            .children(self.render_sidebar_menu(folder, cx))
            .into_any_element()
    }

    /// The shown workspace's views and panel tree, under its row.
    fn expanded(&self, folder: &DesktopWorkspace, cx: &Context<Self>) -> AnyElement {
        let tree = self.tree_rows(folder, cx);
        // Legacy rows hang directly under the workspace row, without a
        // heading; the view rows share the panel rows' indent.
        div()
            .pb_1()
            .flex()
            .flex_col()
            .children(self.view_rows(folder, cx).into_iter().map(|row| {
                div()
                    .mx(ui_px(6.0))
                    .my(ui_px(2.0))
                    .child(row)
                    .into_any_element()
            }))
            .when(!tree.is_empty(), |list| {
                list.child(div().h_1()).children(tree)
            })
            .into_any_element()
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

    /// A sidebar thread's action: reveal, settle, reopen or snooze it, or
    /// fold a section. Snoozes and the Settled fold persist in the device's
    /// shell state; settlements last for this observation (legacy).
    fn thread_action(
        &mut self,
        folder: &DesktopWorkspace,
        action: agent_threads::ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use agent_threads::ThreadAction;
        let now = jiff::Timestamp::now().as_millisecond();
        let mut state = self.snapshot.ui_state.clone();
        match action {
            ThreadAction::Reveal(panel) => return self.reveal_panel(folder, &panel, window, cx),
            ThreadAction::Settle(panel) => {
                if !self.acknowledged_threads.contains(&panel) {
                    self.acknowledged_threads.push(panel);
                }
            }
            ThreadAction::Unsettle(panel) => {
                self.acknowledged_threads
                    .retain(|settled| settled != &panel);
            }
            ThreadAction::ToggleSnoozed => self.snoozed_threads_open = !self.snoozed_threads_open,
            ThreadAction::ToggleSettled => {
                if let Some(state) = &mut state {
                    state.sidebar_settled_open = !state.sidebar_settled_open;
                }
            }
            ThreadAction::Snooze(panel, until) => {
                if let Some(state) = &mut state {
                    let snoozes = &mut state.sidebar_thread_snoozes;
                    snoozes.retain(|_, until| *until > now);
                    snoozes.insert(panel.as_str().to_owned(), until);
                    while snoozes.len() > cate_desktop::MAX_THREAD_SNOOZES {
                        let soonest = snoozes
                            .iter()
                            .min_by_key(|(_, until)| **until)
                            .map(|(panel, _)| panel.clone());
                        snoozes.remove(&soonest.expect("a snooze"));
                    }
                }
            }
            ThreadAction::Unsnooze(panel) => {
                if let Some(state) = &mut state {
                    state.sidebar_thread_snoozes.remove(panel.as_str());
                }
            }
        }
        if let Some(state) = state.filter(|state| Some(state) != self.snapshot.ui_state.as_ref()) {
            self.request(Request::SaveUiState(state), cx);
        }
        cx.notify();
    }

    /// Collapses or expands a sidebar tree row, persisted in the device's
    /// shell state.
    fn toggle_tree_collapsed(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(mut state) = self.snapshot.ui_state.clone() else {
            return;
        };
        state.toggle_collapsed(key);
        self.request(Request::SaveUiState(state), cx);
        cx.notify();
    }

    /// The keep-awake toggle (legacy toolbar `KeepAwakeButton`): filled
    /// while the runtime's machine is kept awake, with the time left.
    fn keep_awake_button(&self, folder: &DesktopWorkspace, cx: &Context<Self>) -> AnyElement {
        use cate_protocol::runtime_rpc::KeepAwake;
        let state = match &self.snapshot.screen {
            Screen::Workspace { power, .. } => power.keep_awake(),
            _ => None,
        };
        let now = u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or_default();
        let on = state.filter(|(mode, _)| *mode != KeepAwake::Off);
        let theme = cx.cate().app.clone();
        let folder = folder.clone();
        let open = self.keep_awake_flyout.open;
        let flyout = open.then(|| {
            let durations = [
                ("30m", KeepAwake::Timed { seconds: 30 * 60 }),
                ("1h", KeepAwake::Timed { seconds: 60 * 60 }),
                ("5h", KeepAwake::Timed { seconds: 300 * 60 }),
            ]
            .map(|(label, mode)| (label, format!("Keep awake for {label}"), mode, None));
            let items = durations
                .into_iter()
                .chain([(
                    "∞",
                    "Keep awake unlimited".to_owned(),
                    KeepAwake::UntilStopped,
                    None,
                )])
                .chain(on.map(|_| {
                    (
                        "",
                        "Turn off".to_owned(),
                        KeepAwake::Off,
                        Some(Glyph::Power),
                    )
                }))
                .map(|(label, tip, mode, glyph)| {
                    let folder = folder.clone();
                    use gpui_kit::component::button::ButtonVariants;
                    let button = gpui_kit::component::button::Button::new(SharedString::from(
                        format!("keep-awake-{tip}"),
                    ))
                    .ghost()
                    .small()
                    .accessibility_label(tip.clone())
                    .tooltip(tip);
                    let button = match glyph {
                        Some(glyph) => button.icon(design::icon(glyph)),
                        None => button.label(label),
                    };
                    bind_button_action(button, cx, move |view, _, cx| {
                        view.keep_awake_flyout.close();
                        view.request(
                            Request::Power {
                                folder: folder.clone(),
                                intent: PowerIntent::SetKeepAwake(mode),
                            },
                            cx,
                        )
                    })
                });
            div()
                .id("keep-awake-flyout")
                .absolute()
                .left(ui_px(-8.0))
                .bottom(gpui_kit::relative(1.0))
                .pb(ui_px(10.0))
                .occlude()
                .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                    view.hover_keep_awake(true, *hovered, window, cx)
                }))
                .child(
                    div()
                        .id("keep-awake-durations")
                        .role(gpui_kit::Role::Menu)
                        .aria_label("Keep awake duration")
                        .flex()
                        .flex_col_reverse()
                        .items_center()
                        .gap_1()
                        .p_1()
                        .rounded_full()
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.surface[0])
                        .children(items),
                )
        });
        div()
            .id("keep-awake-control")
            .relative()
            .flex_none()
            .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                view.hover_keep_awake(false, *hovered, window, cx)
            }))
            .child(bind_button_action(
                design::icon_button(
                    "keep-awake",
                    Glyph::Coffee,
                    workspace_power::keep_awake_label(state, now),
                )
                .selected(on.is_some() || open),
                cx,
                move |view, _, cx| {
                    view.keep_awake_flyout.close();
                    view.request(
                        Request::Power {
                            folder: folder.clone(),
                            intent: PowerIntent::ToggleKeepAwake,
                        },
                        cx,
                    )
                },
            ))
            .children(on.map(|(_, end)| {
                div()
                    .absolute()
                    .top(ui_px(-4.0))
                    .left(ui_px(-8.0))
                    .px_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.surface[3])
                    .text_size(ui_px(9.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .whitespace_nowrap()
                    .child(workspace_power::remaining_label(end, now))
            }))
            .children(flyout)
            .into_any_element()
    }

    fn hover_keep_awake(
        &mut self,
        menu: bool,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(delay) = self.keep_awake_flyout.hover(menu, hovered) else {
            self.keep_awake_flyout.timer = None;
            return;
        };
        let timer = cx.background_executor().timer(delay);
        self.keep_awake_flyout.timer = Some(cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                view.keep_awake_flyout.timer = None;
                if view.keep_awake_flyout.settle() {
                    cx.notify();
                }
            });
        }));
    }

    /// Re-renders the keep-awake countdown every 15 seconds (legacy) while a
    /// timed request runs.
    pub(super) fn wake_keep_awake(&mut self, cx: &mut Context<Self>) {
        let timed = matches!(
            &self.snapshot.screen,
            Screen::Workspace { power, .. } if matches!(
                power.keep_awake(),
                Some((cate_protocol::runtime_rpc::KeepAwake::Timed { .. }, Some(_)))
            )
        );
        if !timed {
            self.keep_awake_wake = None;
        } else if self.keep_awake_wake.is_none() {
            let timer = cx
                .background_executor()
                .timer(std::time::Duration::from_secs(15));
            self.keep_awake_wake = Some(cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    view.keep_awake_wake = None;
                    cx.notify();
                });
            }));
        }
    }

    /// Re-renders when the soonest thread snooze ends.
    pub(super) fn wake_snoozed_threads(&mut self, cx: &mut Context<Self>) {
        let now = jiff::Timestamp::now().as_millisecond();
        let next = self.snapshot.ui_state.as_ref().and_then(|state| {
            state
                .sidebar_thread_snoozes
                .values()
                .copied()
                .filter(|until| *until > now)
                .min()
        });
        if self.snooze_wake.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        self.snooze_wake = next.map(|at| {
            let delay = std::time::Duration::from_millis((at - now).max(0) as u64 + 1);
            let timer = cx.background_executor().timer(delay);
            let task = cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    view.snooze_wake = None;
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
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main-stack").unwrap(),
            },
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
        use cate_model::{Dock, DockId, Panel, Window, Worktree, WorktreeId};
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
        let stack = |id: &str, panels: &[&str]| {
            Some(Dock::Stack {
                id: DockId::new(id).unwrap(),
                panels: panels.iter().map(|id| PanelId::new(*id).unwrap()).collect(),
            })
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
                        dock: stack(
                            "main-stack",
                            &["feature-a", "root-a", "gone", "plain", "feature-b"],
                        ),
                    },
                ),
                (
                    WindowId::new("detached").unwrap(),
                    Window {
                        dock: stack("detached-stack", &["away"]),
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
        use cate_model::{Dock, DockId, Panel, Window};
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
                    dock: Some(Dock::Stack {
                        id: DockId::new("main-stack").unwrap(),
                        panels: ids.to_vec(),
                    }),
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
