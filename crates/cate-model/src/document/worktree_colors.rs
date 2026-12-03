//! Worktree colors (legacy `pickWorktreeColor`). A color is a terminal
//! palette key that each client resolves in its theme.

use super::Document;

/// Palette order: green first so the primary checkout reads as "ok", red last.
pub const WORKTREE_COLORS: [&str; 12] = [
    "green",
    "cyan",
    "magenta",
    "yellow",
    "brightGreen",
    "brightCyan",
    "brightMagenta",
    "brightYellow",
    "blue",
    "brightBlue",
    "red",
    "brightRed",
];

/// The primary checkout (the workspace folder) has no worktree record; it
/// always shows the first palette color.
pub const PRIMARY_WORKTREE_COLOR: &str = WORKTREE_COLORS[0];

impl Document {
    /// The color for a new worktree record: the first palette color that
    /// neither the primary checkout nor a recorded worktree uses, else the
    /// palette cycled by the number of checkouts.
    pub fn pick_worktree_color(&self) -> &'static str {
        let used = |color: &str| {
            color == PRIMARY_WORKTREE_COLOR
                || self.worktrees.values().any(|known| known.color == color)
        };
        WORKTREE_COLORS
            .into_iter()
            .find(|color| !used(color))
            .unwrap_or(WORKTREE_COLORS[(self.worktrees.len() + 1) % WORKTREE_COLORS.len()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Worktree, WorktreeId, WorktreeStatus};

    fn record(document: &mut Document, id: &str, color: &str) {
        document.worktrees.insert(
            WorktreeId::new(id).unwrap(),
            Worktree {
                path: format!("/w/{id}"),
                color: color.into(),
                label: None,
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        );
    }

    #[test]
    fn new_worktrees_take_the_first_free_color_after_the_primary() {
        let mut document = Document::default();
        assert_eq!(document.pick_worktree_color(), "cyan");
        record(&mut document, "a", "cyan");
        assert_eq!(document.pick_worktree_color(), "magenta");
        // A freed color is reused before later ones.
        record(&mut document, "b", "yellow");
        assert_eq!(document.pick_worktree_color(), "magenta");
    }

    #[test]
    fn a_full_palette_cycles_by_checkout_count() {
        let mut document = Document::default();
        for (index, color) in WORKTREE_COLORS.into_iter().enumerate().skip(1) {
            record(&mut document, &format!("w{index}"), color);
        }
        // Eleven records and the primary: twelve checkouts.
        assert_eq!(document.pick_worktree_color(), WORKTREE_COLORS[0]);
        record(&mut document, "w12", "green");
        assert_eq!(document.pick_worktree_color(), WORKTREE_COLORS[1]);
    }
}
