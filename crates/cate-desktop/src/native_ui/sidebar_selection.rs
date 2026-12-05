//! The sidebar workspace list's multi-selection and drag reorder (legacy
//! `WorkspaceList`): Command-click toggles a row, Shift-click selects the
//! range from the last clicked row, and a plain click opens the workspace
//! and clears the selection. A selection of two or more rows offers "Close
//! N Workspaces" on right-click; Escape clears it, and Delete or Backspace
//! in the focused list closes the selected rows. Without a selection a
//! row drags onto another row to take its place. Clicking the shown row,
//! double-clicking any row or Rename Workspace edits its name in place.

use super::{
    WorkspacesView,
    design::{self, ActiveCateTheme},
    worker::{Request, SavedWorkspaceAction},
};
use cate_desktop::DesktopWorkspace;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, KeyDownEvent,
    Modifiers, MouseButton, ParentElement, Render, Styled, Subscription, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    div,
};

/// A workspace row's name edited in place: Enter or leaving the field
/// saves it (blank restores the folder name), Escape cancels.
pub(super) struct WorkspaceRename {
    workspace: DesktopWorkspace,
    input: Entity<InputState>,
    seed: String,
    _events: Subscription,
}

/// The rows selected after a click on `clicked` (legacy `handleClick`).
/// `None` means a plain click: the workspace opens and the selection
/// clears.
pub(super) fn clicked(
    listed: &[DesktopWorkspace],
    selection: &[DesktopWorkspace],
    anchor: Option<&DesktopWorkspace>,
    clicked: &DesktopWorkspace,
    modifiers: Modifiers,
) -> Option<Vec<DesktopWorkspace>> {
    let index = |workspace: &DesktopWorkspace| listed.iter().position(|row| row == workspace);
    if modifiers.shift
        && let (Some(from), Some(to)) = (anchor.and_then(index), index(clicked))
    {
        return Some(listed[from.min(to)..=from.max(to)].to_vec());
    }
    if modifiers.platform || modifiers.control {
        let mut next = selection.to_vec();
        if let Some(position) = next.iter().position(|row| row == clicked) {
            next.remove(position);
        } else {
            next.push(clicked.clone());
        }
        return Some(next);
    }
    None
}

/// The list with `dragged` moved to `target`'s place (legacy `moveId`).
pub(super) fn reordered(
    listed: &[DesktopWorkspace],
    dragged: &DesktopWorkspace,
    target: &DesktopWorkspace,
) -> Option<Vec<DesktopWorkspace>> {
    let from = listed.iter().position(|row| row == dragged)?;
    let to = listed.iter().position(|row| row == target)?;
    if from == to {
        return None;
    }
    let mut next = listed.to_vec();
    let moved = next.remove(from);
    next.insert(to, moved);
    Some(next)
}

/// A workspace row being dragged, drawn as its name under the pointer.
#[derive(Clone)]
pub(super) struct WorkspaceDrag {
    pub workspace: DesktopWorkspace,
    pub label: String,
}

impl Render for WorkspaceDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.cate().app.clone();
        div()
            .px_2()
            .py_1()
            .rounded(design::ui_px(6.0))
            .bg(theme.surface[2])
            .border_1()
            .border_color(theme.border_subtle)
            .text_size(design::ui_px(design::metrics::TEXT_MD))
            .text_color(theme.text_primary)
            .child(self.label.clone())
    }
}

impl WorkspacesView {
    /// A click on a workspace row: builds the selection, or opens the row.
    pub(super) fn click_workspace_row(
        &mut self,
        workspace: DesktopWorkspace,
        modifiers: Modifiers,
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The list takes the keyboard so Delete closes the selection.
        window.focus(&self.sidebar_focus, cx);
        let shown = matches!(&self.snapshot.screen, super::Screen::Workspace { folder, .. } if *folder == workspace);
        let plain = !(modifiers.shift || modifiers.platform || modifiers.control);
        if plain && (clicks >= 2 || shown) {
            self.sidebar_selection.clear();
            if !shown {
                self.switch_workspace(workspace.clone(), cx);
            }
            self.begin_workspace_rename(workspace, window, cx);
            return;
        }
        let listed = &self.snapshot.history.listed;
        let selection = clicked(
            listed,
            &self.sidebar_selection,
            self.sidebar_anchor.as_ref(),
            &workspace,
            modifiers,
        );
        if !modifiers.shift || self.sidebar_anchor.is_none() {
            self.sidebar_anchor = Some(workspace.clone());
        }
        match selection {
            Some(selection) => self.sidebar_selection = selection,
            None => {
                self.sidebar_selection.clear();
                self.switch_workspace(workspace, cx);
            }
        }
        cx.notify();
    }

    /// Starts editing a row's name, seeded with the name it shows.
    pub(super) fn begin_workspace_rename(
        &mut self,
        workspace: DesktopWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seed = self.snapshot.history.name(&workspace);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(seed.clone()));
        let events = cx.subscribe_in(&input, window, |view, input, event, _, cx| {
            if view
                .workspace_rename
                .as_ref()
                .is_some_and(|rename| &rename.input == input)
                && matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
            {
                view.commit_workspace_rename(cx);
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.workspace_rename = Some(WorkspaceRename {
            workspace,
            input,
            seed,
            _events: events,
        });
        cx.notify();
    }

    /// Saves a changed name (legacy `rename`); a blank name restores the
    /// folder name.
    fn commit_workspace_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.workspace_rename.take() else {
            return;
        };
        let name = rename.input.read(cx).value().trim().to_owned();
        if name != rename.seed {
            self.request(Request::RenameWorkspace(rename.workspace, name), cx);
        }
        cx.notify();
    }

    /// The in-place name field of the row being renamed.
    pub(super) fn render_workspace_rename(
        &self,
        workspace: &DesktopWorkspace,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let rename = self
            .workspace_rename
            .as_ref()
            .filter(|rename| &rename.workspace == workspace)?;
        Some(
            div()
                .flex_1()
                .min_w_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" && view.workspace_rename.take().is_some() {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(
                    Input::new(&rename.input)
                        .xsmall()
                        .aria_label("Workspace name"),
                )
                .into_any_element(),
        )
    }

    /// The selected rows still listed, when two or more are.
    pub(super) fn bulk_selection(&self) -> Option<Vec<DesktopWorkspace>> {
        let selected = self.listed_selection();
        (selected.len() >= 2).then_some(selected)
    }

    fn listed_selection(&self) -> Vec<DesktopWorkspace> {
        self.sidebar_selection
            .iter()
            .filter(|workspace| self.snapshot.history.listed.contains(workspace))
            .cloned()
            .collect()
    }

    /// Delete or Backspace in the workspace list (legacy `WorkspaceList`
    /// keydown) closes the selected rows; true when there were any.
    pub(super) fn delete_key_in_sidebar(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(event.keystroke.key.as_str(), "delete" | "backspace")
            || event.keystroke.modifiers.modified()
            || self.workspace_rename.is_some()
            || self.listed_selection().is_empty()
        {
            return false;
        }
        self.close_selected_workspaces(cx);
        true
    }

    /// Clears the multi-selection (Escape); true when there was one.
    pub(super) fn clear_sidebar_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sidebar_selection.is_empty() {
            return false;
        }
        self.sidebar_selection.clear();
        self.sidebar_anchor = None;
        cx.notify();
        true
    }

    /// "Close N Workspaces" (legacy `closeSelected`): the shown workspace
    /// gives way to the nearest one left, else Welcome.
    pub(super) fn close_selected_workspaces(&mut self, cx: &mut Context<Self>) {
        let selected = self.listed_selection();
        if selected.is_empty() {
            return;
        }
        self.sidebar_selection.clear();
        self.sidebar_anchor = None;
        if let super::Screen::Workspace { folder, .. } = &self.snapshot.screen
            && selected.contains(folder)
        {
            let remaining: Vec<_> = self
                .snapshot
                .history
                .listed
                .iter()
                .filter(|workspace| !selected.contains(workspace) || *workspace == folder)
                .cloned()
                .collect();
            match super::sidebar_menu::next_after_close(&remaining, folder) {
                Some(next) => self.switch_workspace(next, cx),
                None => self.request(Request::Back, cx),
            }
        }
        for workspace in selected {
            self.request(
                Request::SavedWorkspace(workspace, SavedWorkspaceAction::Close),
                cx,
            );
        }
        cx.notify();
    }

    /// A row dropped onto another row's place.
    pub(super) fn drop_workspace_row(
        &mut self,
        dragged: &DesktopWorkspace,
        target: &DesktopWorkspace,
        cx: &mut Context<Self>,
    ) {
        if let Some(order) = reordered(&self.snapshot.history.listed, dragged, target) {
            self.snapshot.history.listed = order.clone();
            self.request(Request::ReorderWorkspaces(order), cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn local(path: &str) -> DesktopWorkspace {
        DesktopWorkspace::Local(PathBuf::from(path))
    }

    fn with(platform: bool, shift: bool) -> Modifiers {
        Modifiers {
            platform,
            shift,
            ..Modifiers::default()
        }
    }

    #[test]
    fn command_toggles_shift_selects_a_range_and_a_plain_click_opens() {
        let listed = [local("/a"), local("/b"), local("/c"), local("/d")];
        let toggled = clicked(&listed, &[], None, &listed[1], with(true, false)).unwrap();
        assert_eq!(toggled, [local("/b")]);
        let toggled = clicked(&listed, &toggled, None, &listed[3], with(true, false)).unwrap();
        assert_eq!(toggled, [local("/b"), local("/d")]);
        let toggled = clicked(&listed, &toggled, None, &listed[1], with(true, false)).unwrap();
        assert_eq!(toggled, [local("/d")]);
        let range = clicked(
            &listed,
            &[],
            Some(&listed[3]),
            &listed[1],
            with(false, true),
        );
        assert_eq!(range.unwrap(), listed[1..=3]);
        // Shift without an anchor, or a plain click, opens the row.
        assert_eq!(
            clicked(&listed, &[], None, &listed[1], with(false, true)),
            None
        );
        assert_eq!(
            clicked(&listed, &toggled, None, &listed[0], Modifiers::default()),
            None
        );
    }

    #[test]
    fn a_dropped_row_takes_the_target_rows_place() {
        let listed = [local("/a"), local("/b"), local("/c")];
        assert_eq!(
            reordered(&listed, &listed[0], &listed[2]).unwrap(),
            [local("/b"), local("/c"), local("/a")]
        );
        assert_eq!(
            reordered(&listed, &listed[2], &listed[0]).unwrap(),
            [local("/c"), local("/a"), local("/b")]
        );
        assert_eq!(reordered(&listed, &listed[1], &listed[1]), None);
        assert_eq!(reordered(&listed, &local("/gone"), &listed[1]), None);
    }
}
