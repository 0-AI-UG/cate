//! The canvas lens (legacy `focusedWorktreeId` and `hoveredWorktreeId`):
//! while a checkout is focused, the nodes of the others recede, and the
//! nodes of the focused or pointed-at checkout are outlined in its color.
//! Client-only; a click on empty canvas clears it.

use super::{
    WorkspaceCanvas,
    node_dock::NodeEmphasis,
    worktree_menu::RowKey,
    worktree_tint::{checkout_rows, panel_checkout},
};
use cate_model::PanelId;
use gpui_kit::{App, Context};

/// What the pointer rests on while it points at a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LensSource {
    MenuRow,
    Tab(PanelId),
}

#[derive(Default)]
pub(super) struct WorktreeLens {
    focused: Option<RowKey>,
    hovered: Option<(LensSource, RowKey)>,
}

/// The checkouts the lens is on, as far as they still exist.
#[derive(Debug, Default)]
pub(super) struct ActiveLens {
    focused: Option<RowKey>,
    hovered: Option<RowKey>,
}

/// How the lens changes a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LensEffect {
    pub outlined: bool,
    pub recedes: bool,
}

impl ActiveLens {
    /// The effect on a node whose shown panel works in `checkout`.
    pub fn effect(&self, checkout: Option<&RowKey>) -> LensEffect {
        LensEffect {
            outlined: checkout.is_some()
                && (checkout == self.focused.as_ref() || checkout == self.hovered.as_ref()),
            recedes: self.focused.is_some() && checkout != self.focused.as_ref(),
        }
    }
}

impl WorkspaceCanvas {
    pub(super) fn focused_checkout(&self) -> Option<RowKey> {
        let focused = self.dock_state.worktree_lens.focused.as_ref()?;
        checkout_rows(&self.document, self.workspace_root(), self.git_checkouts())
            .into_iter()
            .map(|(key, _)| key)
            .find(|key| key == focused)
    }

    pub(super) fn focus_checkout(&mut self, key: Option<RowKey>) {
        self.dock_state.worktree_lens.focused = key;
    }

    /// The pointer came to rest on `source`, or left it.
    pub(super) fn hover_checkout(
        &mut self,
        source: LensSource,
        key: RowKey,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let lens = &mut self.dock_state.worktree_lens;
        let next = Some((source, key));
        if hovered {
            lens.hovered = next;
        } else if lens.hovered == next {
            lens.hovered = None;
        }
        cx.notify();
    }

    /// The lens as it applies now. What the pointer rested on can go away
    /// without the pointer leaving it.
    pub(super) fn active_lens(&self) -> ActiveLens {
        let hovered = self.dock_state.worktree_lens.hovered.as_ref();
        ActiveLens {
            focused: self.focused_checkout(),
            hovered: hovered
                .filter(|(source, _)| match source {
                    LensSource::MenuRow => self.worktrees_open(),
                    LensSource::Tab(panel) => self.document.panels.contains_key(panel),
                })
                .map(|(_, key)| key.clone()),
        }
    }

    /// The outline the lens gives a node showing `panel`, and whether the
    /// node recedes.
    pub(super) fn lens_on(
        &self,
        lens: &ActiveLens,
        panel: Option<&PanelId>,
        cx: &App,
    ) -> (Option<NodeEmphasis>, bool) {
        let checkout =
            panel.and_then(|panel| panel_checkout(&self.document, panel, self.workspace_root()));
        let effect = lens.effect(checkout.as_ref());
        let outline = checkout
            .filter(|_| effect.outlined)
            .and_then(|key| self.checkout_color(&key, cx))
            .map(NodeEmphasis::Worktree);
        (outline, effect.recedes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::WorktreeId;

    fn effect(lens: &ActiveLens, checkout: Option<&RowKey>) -> (bool, bool) {
        let effect = lens.effect(checkout);
        (effect.outlined, effect.recedes)
    }

    /// Legacy `CanvasNode`: `worktreeHighlight` and `worktreeDim`.
    #[test]
    fn the_focused_checkout_is_outlined_and_everything_else_recedes() {
        let feature: RowKey = Some(WorktreeId::new("feature").unwrap());
        let primary: RowKey = None;
        let off = ActiveLens::default();
        assert_eq!(effect(&off, Some(&primary)), (false, false));
        assert_eq!(effect(&off, None), (false, false));

        let focused = ActiveLens {
            focused: Some(feature.clone()),
            hovered: None,
        };
        assert_eq!(effect(&focused, Some(&feature)), (true, false));
        assert_eq!(effect(&focused, Some(&primary)), (false, true));
        // A browser works in no checkout.
        assert_eq!(effect(&focused, None), (false, true));

        // Pointing at a checkout outlines it and makes nothing recede.
        let hovered = ActiveLens {
            focused: None,
            hovered: Some(primary.clone()),
        };
        assert_eq!(effect(&hovered, Some(&primary)), (true, false));
        assert_eq!(effect(&hovered, Some(&feature)), (false, false));
        assert_eq!(effect(&hovered, None), (false, false));
    }
}
