//! The sidebar workspace list's multi-selection and drag reorder (legacy
//! `WorkspaceList`): Command-click toggles a row, Shift-click selects the
//! range from the last clicked row, and a plain click opens the workspace
//! and clears the selection. A selection of two or more rows offers "Close
//! N Workspaces" on right-click; Escape clears it. Without a selection a
//! row drags onto another row to take its place.

use super::{
    WorkspacesView,
    design::{self, ActiveCateTheme},
    worker::{Request, SavedWorkspaceAction},
};
use cate_desktop::DesktopWorkspace;
use gpui_kit::{Context, IntoElement, Modifiers, ParentElement, Render, Styled, Window, div};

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
        cx: &mut Context<Self>,
    ) {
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
                if !matches!(&self.snapshot.screen, super::Screen::Workspace { folder, .. } if *folder == workspace)
                {
                    self.switch_workspace(workspace, cx);
                }
            }
        }
        cx.notify();
    }

    /// The selected rows still listed, when two or more are.
    pub(super) fn bulk_selection(&self) -> Option<Vec<DesktopWorkspace>> {
        let selected: Vec<_> = self
            .sidebar_selection
            .iter()
            .filter(|workspace| self.snapshot.history.listed.contains(workspace))
            .cloned()
            .collect();
        (selected.len() >= 2).then_some(selected)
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
        let Some(selected) = self.bulk_selection() else {
            return;
        };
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
