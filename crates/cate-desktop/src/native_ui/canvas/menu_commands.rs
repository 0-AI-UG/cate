//! The canvas commands the shell runs from the menu bar (legacy File > New,
//! Close Panel, Edit > Undo/Redo and the View/Go canvas actions).

use super::{
    WorkspaceCanvas,
    panel_drag::definition,
    tab_menu::{PANEL_ACTION_COUNT, PanelAction},
    tools::SpawnKind,
};
use crate::native_ui::{app_menu::RunCommand, palette::ShellCommand};
use cate_client::LayoutHistoryDirection;
use cate_model::{PanelClaim, PanelId, Placement, WindowId, interaction::CanvasAction};
use gpui_kit::{Action, App, Context, Window};

/// A canvas command of the menu bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum CanvasCommand {
    NewFilesPanel,
    NewTerminal,
    NewBrowser,
    NewReview,
    NewCanvas,
    /// An action on the focused panel.
    Panel(PanelAction),
    /// Rename Panel picked from the menu bar or the palette. Its key is
    /// `Panel(Rename)`, which a panel can claim.
    PickRename,
    /// An action only a panel that claims it can take.
    Claimed(PanelClaim),
    /// Opens the toolbar's worktree list (legacy `openWorktreeMenu`,
    /// Option-Command-W) while two or more checkouts are ready.
    OpenWorktreeMenu,
    /// Opens the skills in the toolbar's popup of canvas items.
    OpenSkillsMenu,
    Undo,
    Redo,
    Action(CanvasAction),
}

impl CanvasCommand {
    /// What runs it, and names its key.
    pub(in crate::native_ui) fn action(self) -> Box<dyn Action> {
        Box::new(RunCommand(ShellCommand::Canvas(self)))
    }
}

fn claim_title(claim: PanelClaim) -> &'static str {
    match claim {
        PanelClaim::SaveFile => "Save",
        PanelClaim::ToggleFileExplorer => "Toggle File Explorer",
        PanelClaim::ToggleSearch => "Find in Files",
        PanelClaim::RenamePanel => PanelAction::Rename.title(),
        PanelClaim::ZoomIn => "Zoom In",
        PanelClaim::ZoomOut => "Zoom Out",
        PanelClaim::ZoomReset => "Reset Zoom",
    }
}

/// The claim that sends a canvas action to the focused panel instead.
fn claim_of(action: CanvasAction) -> Option<PanelClaim> {
    match action {
        CanvasAction::ZoomIn => Some(PanelClaim::ZoomIn),
        CanvasAction::ZoomOut => Some(PanelClaim::ZoomOut),
        CanvasAction::ZoomReset => Some(PanelClaim::ZoomReset),
        _ => None,
    }
}

impl CanvasCommand {
    pub(in crate::native_ui) fn title(self) -> &'static str {
        match self {
            Self::NewFilesPanel => "New Files Panel",
            Self::NewTerminal => "New Terminal",
            Self::NewBrowser => "New Browser",
            Self::NewReview => "New Review",
            Self::NewCanvas => "New Canvas",
            Self::Panel(action) => action.title(),
            Self::PickRename => PanelAction::Rename.title(),
            Self::Claimed(claim) => claim_title(claim),
            Self::OpenWorktreeMenu => "Parallel Worktrees",
            Self::OpenSkillsMenu => "Skills",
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
            CanvasCommand::NewFilesPanel => self.spawn_beside(SpawnKind::Files, window, cx),
            CanvasCommand::NewTerminal => self.spawn_beside(SpawnKind::Terminal, window, cx),
            CanvasCommand::NewBrowser => self.spawn_beside(SpawnKind::Browser, window, cx),
            CanvasCommand::NewReview => self.spawn_beside(SpawnKind::Review, window, cx),
            CanvasCommand::NewCanvas => self.new_canvas(cx),
            CanvasCommand::Panel(PanelAction::Close) => {
                if let Some(panel) = self.keyboard_panel(window, cx) {
                    self.close(&[panel], window, cx);
                }
            }
            CanvasCommand::Panel(PanelAction::Rename)
                if self.run_claim(PanelClaim::RenamePanel, window, cx) => {}
            CanvasCommand::PickRename => self.run_on_focused(PanelAction::Rename, window, cx),
            CanvasCommand::Panel(action) => self.run_on_focused(action, window, cx),
            CanvasCommand::Claimed(claim) => {
                self.run_claim(claim, window, cx);
            }
            CanvasCommand::OpenWorktreeMenu => {
                self.toggle_worktree_menu(window, cx);
                cx.notify();
            }
            CanvasCommand::OpenSkillsMenu => self.open_skills_menu(window, cx),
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
                if !self.claimed(action, window, cx) && self.canvas().is_some() {
                    self.run_canvas_action(action, window, cx);
                }
            }
        }
    }

    fn spawn_beside(&mut self, kind: SpawnKind, window: &mut Window, cx: &mut Context<Self>) {
        self.dock_state.place_beside = true;
        self.spawn(kind, window, cx);
        self.dock_state.place_beside = false;
    }

    fn run_on_focused(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.focused_panel()
            && self.panel_actions(&panel).concat().contains(&action)
        {
            self.run_panel_action(&panel, action, window, cx);
            cx.notify();
        }
    }

    /// The actions that can run on the focused panel, by `PanelAction`.
    pub(in crate::native_ui) fn focused_actions(&self) -> [bool; PANEL_ACTION_COUNT] {
        let mut can = [false; PANEL_ACTION_COUNT];
        if let Some(panel) = self.focused_panel() {
            for action in self.panel_actions(&panel).concat() {
                can[action as usize] = true;
            }
        }
        can
    }

    /// What the focused panel's type claims.
    pub(in crate::native_ui) fn focused_claims(&self) -> &'static [PanelClaim] {
        self.focused_panel()
            .map_or(&[], |panel| self.claims_of(&panel))
    }

    /// Whether the panel with the keyboard can take `command`. Commands on no panel always can.
    pub(in crate::native_ui) fn can_take(
        &self,
        command: CanvasCommand,
        window: &Window,
        cx: &App,
    ) -> bool {
        match command {
            CanvasCommand::Panel(PanelAction::Close) => true,
            CanvasCommand::Panel(PanelAction::Rename)
                if self.claimant(PanelClaim::RenamePanel, window, cx).is_some() =>
            {
                true
            }
            CanvasCommand::PickRename => self.focused_actions()[PanelAction::Rename as usize],
            CanvasCommand::Panel(action) => self.focused_actions()[action as usize],
            CanvasCommand::Claimed(claim) => self.claimant(claim, window, cx).is_some(),
            _ => true,
        }
    }

    /// Lets the focused panel take a canvas action its type claims.
    pub(super) fn claimed(
        &mut self,
        action: CanvasAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        claim_of(action).is_some_and(|claim| self.run_claim(claim, window, cx))
    }

    fn run_claim(
        &mut self,
        claim: PanelClaim,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.claimant(claim, window, cx) else {
            return false;
        };
        match claim {
            PanelClaim::SaveFile | PanelClaim::ToggleFileExplorer | PanelClaim::ToggleSearch => {
                self.run_editor_claim(&panel, claim, cx)
            }
            PanelClaim::RenamePanel => self.rename_key_in_browser(panel, window, cx),
            PanelClaim::ZoomIn | PanelClaim::ZoomOut | PanelClaim::ZoomReset => {
                self.zoom_browser(panel, claim, cx)
            }
        }
        true
    }

    fn claimant(&self, claim: PanelClaim, window: &Window, cx: &App) -> Option<PanelId> {
        self.keyboard_panel(window, cx)
            .filter(|panel| self.claims_of(panel).contains(&claim))
    }

    fn claims_of(&self, panel: &PanelId) -> &'static [PanelClaim] {
        self.document
            .panels
            .get(panel)
            .map_or(&[], |record| definition(record.kind).claims)
    }

    /// An editor's text can have the keyboard while another panel is the
    /// focused one.
    fn keyboard_panel(&self, window: &Window, cx: &App) -> Option<PanelId> {
        self.keyboard_editor(window, cx)
            .or_else(|| self.keyboard_files_sidebar(window, cx))
            .or_else(|| self.focused_panel())
    }

    /// Whether the panel with the keyboard is docked in this detached window.
    pub(super) fn keyboard_in(&self, detached: &WindowId, window: &Window, cx: &App) -> bool {
        self.keyboard_panel(window, cx).is_some_and(|panel| {
            matches!(
                self.document.placements().ok().and_then(|mut places| places.remove(&panel)),
                Some(Placement::Window { window, .. }) if window == *detached
            )
        })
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
        self.close(panels, window, cx);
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
    /// one selected, else the panel last pressed in the one selected node, else
    /// its shown tab.
    pub(in crate::native_ui) fn focused_panel(&self) -> Option<PanelId> {
        let selected = self.sole_node();
        focused_panel(
            self.terminal_focus.as_ref(),
            self.dock_state.surface_focus.as_ref(),
            self.dock_state.revealed.as_ref(),
            selected,
            || selected.and_then(|node| self.preferred_panel_of(node)),
        )
    }

    /// The focused panel, unless the user only selected its node.
    pub(super) fn active_panel(&self) -> Option<PanelId> {
        let working = self.terminal_focus.is_some() || self.dock_state.surface_focus.is_some();
        self.focused_panel()
            .filter(|_| working || !self.dock_state.only_selected)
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
