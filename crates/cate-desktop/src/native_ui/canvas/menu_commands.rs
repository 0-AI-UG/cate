//! The canvas commands the shell runs from the menu bar (legacy File > New,
//! Close Panel, Edit > Undo/Redo and the View/Go canvas actions).

use super::{WorkspaceCanvas, tab_menu::TabMenuItem, tools::SpawnKind};
use cate_client::LayoutHistoryDirection;
use cate_model::{PanelId, interaction::CanvasAction};
use gpui_kit::{Context, Window};

/// A canvas command of the menu bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum CanvasCommand {
    NewFilesPanel,
    NewTerminal,
    NewBrowser,
    /// Closes the focused panel (legacy `closePanel`, Command-W).
    ClosePanel,
    /// Renames the focused panel in its tab (legacy `renamePanel`,
    /// Command-R; a focused Browser keeps Command-R for Reload).
    RenamePanel,
    /// Moves the focused canvas panel into the dock beside its canvas
    /// (legacy Window › `moveIntoDock`).
    MoveIntoDock,
    /// Opens the toolbar's worktree list (legacy `openWorktreeMenu`,
    /// Option-Command-W) while two or more checkouts are ready.
    OpenWorktreeMenu,
    Undo,
    Redo,
    Action(CanvasAction),
}

impl CanvasCommand {
    pub(in crate::native_ui) fn title(self) -> &'static str {
        match self {
            Self::NewFilesPanel => "New Files Panel",
            Self::NewTerminal => "New Terminal",
            Self::NewBrowser => "New Browser",
            Self::ClosePanel => "Close Panel",
            Self::RenamePanel => "Rename Focused Panel",
            Self::MoveIntoDock => "Move Panel into Dock",
            Self::OpenWorktreeMenu => "Parallel Worktrees",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::Action(action) => cate_model::interaction::CANVAS_ACTIONS
                .iter()
                .find(|spec| spec.action == action)
                .map_or("Canvas", |spec| spec.title),
        }
    }
}

impl WorkspaceCanvas {
    /// Runs a menu-bar command. Like the keys, layout history leaves a
    /// focused terminal alone and Close Panel needs a focused panel.
    pub(in crate::native_ui) fn run_menu_command(
        &mut self,
        command: CanvasCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            CanvasCommand::NewFilesPanel => self.spawn(SpawnKind::Files, window, cx),
            CanvasCommand::NewTerminal => self.spawn(SpawnKind::Terminal, window, cx),
            CanvasCommand::NewBrowser => self.spawn(SpawnKind::Browser, window, cx),
            CanvasCommand::ClosePanel => {
                if let Some(panel) = self
                    .keyboard_editor(window, cx)
                    .or_else(|| self.focused_panel())
                {
                    self.close_tabs(&[panel], window, cx);
                }
            }
            CanvasCommand::RenamePanel => {
                if let Some(panel) = self.focused_panel() {
                    self.begin_tab_rename(&panel, window, cx);
                }
            }
            CanvasCommand::MoveIntoDock => {
                if let Some(panel) = self.focused_panel()
                    && matches!(
                        self.document
                            .placements()
                            .ok()
                            .and_then(|mut placements| placements.remove(&panel)),
                        Some(cate_model::Placement::Canvas { .. })
                    )
                {
                    self.move_into_dock(&panel, cx);
                }
            }
            CanvasCommand::OpenWorktreeMenu => {
                if !self.terminal_worktrees().is_empty() {
                    self.dock_state.toolbar_worktrees = !self.dock_state.toolbar_worktrees;
                    cx.notify();
                }
            }
            CanvasCommand::Undo | CanvasCommand::Redo => {
                if self.terminal_focus.is_none() {
                    self.use_layout_history(
                        if command == CanvasCommand::Undo {
                            LayoutHistoryDirection::Undo
                        } else {
                            LayoutHistoryDirection::Redo
                        },
                        cx,
                    );
                }
            }
            CanvasCommand::Action(action) => {
                if self.canvas().is_some() {
                    self.run_canvas_action(action, window, cx);
                }
            }
        }
    }

    /// Takes the keyboard (the shell restores focus here).
    pub(in crate::native_ui) fn take_keyboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
    }

    /// The sidebar panel tree's Close and Close All Panels: one question
    /// for any running program, as a tab's Close.
    pub(in crate::native_ui) fn close_panels(
        &mut self,
        panels: &[PanelId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs(panels, window, cx);
    }

    /// The sidebar panel tree's Move into New Window.
    pub(in crate::native_ui) fn move_panel_to_window(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_tab_menu_item(panel, TabMenuItem::MoveToWindow, window, cx);
    }

    /// The sidebar panel tree's in-place Rename.
    pub(in crate::native_ui) fn rename_panel(
        &mut self,
        panel: PanelId,
        title: String,
        cx: &mut Context<Self>,
    ) {
        self.set_panel_title(panel, title, cx);
        cx.notify();
    }

    /// The panel the keyboard is in: the focused terminal or surface, else
    /// the panel the sidebar or palette revealed while its node stays the
    /// one selected, else the shown tab of the one selected node.
    pub(super) fn focused_panel(&self) -> Option<PanelId> {
        let selected = self.selection.first().filter(|_| self.selection.len() == 1);
        focused_panel(
            self.terminal_focus.as_ref(),
            self.dock_state.surface_focus.as_ref(),
            self.dock_state.revealed.as_ref(),
            selected,
            || selected.and_then(|node| self.shown_panel_of(node)),
        )
    }
}

fn focused_panel(
    terminal: Option<&PanelId>,
    surface: Option<&PanelId>,
    revealed: Option<&(cate_model::NodeId, PanelId)>,
    selected: Option<&cate_model::NodeId>,
    shown: impl FnOnce() -> Option<PanelId>,
) -> Option<PanelId> {
    terminal
        .or(surface)
        .cloned()
        .or_else(|| {
            revealed
                .filter(|(node, _)| Some(node) == selected)
                .map(|(_, panel)| panel.clone())
        })
        .or_else(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_menu_items_take_the_legacy_action_titles() {
        assert_eq!(
            CanvasCommand::Action(CanvasAction::ZoomToFit).title(),
            "Zoom to Fit"
        );
        assert_eq!(
            CanvasCommand::Action(CanvasAction::FocusNext).title(),
            "Next Panel"
        );
        assert_eq!(CanvasCommand::NewFilesPanel.title(), "New Files Panel");
    }

    #[test]
    fn a_revealed_panel_is_the_one_close_panel_closes() {
        let id = |text: &str| PanelId::new(text).unwrap();
        let node = cate_model::NodeId::new("node").unwrap();
        let other = cate_model::NodeId::new("other").unwrap();
        let revealed = (node.clone(), id("revealed"));
        let shown = || Some(id("shown-tab"));
        // The sidebar's pick beats the node's shown tab...
        assert_eq!(
            focused_panel(None, None, Some(&revealed), Some(&node), shown),
            Some(id("revealed"))
        );
        // ...until another node is selected,
        assert_eq!(
            focused_panel(None, None, Some(&revealed), Some(&other), shown),
            Some(id("shown-tab"))
        );
        // and a terminal that takes the keyboard afterwards wins.
        assert_eq!(
            focused_panel(
                Some(&id("terminal")),
                None,
                Some(&revealed),
                Some(&node),
                shown
            ),
            Some(id("terminal"))
        );
    }
}
