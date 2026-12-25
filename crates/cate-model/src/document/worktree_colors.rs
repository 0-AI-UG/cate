//! Worktree colors (legacy `pickWorktreeColor`). A color is a terminal
//! palette key that each client resolves in its theme.

use super::Document;

/// Ordered so that the first few differ as much as the built-in themes allow:
/// green for the primary checkout, red late, as it reads as an error, and the
/// bright shades last, since several themes draw them as their hue.
pub const WORKTREE_COLORS: [&str; 12] = [
    "green",
    "magenta",
    "blue",
    "yellow",
    "red",
    "cyan",
    "brightGreen",
    "brightMagenta",
    "brightBlue",
    "brightYellow",
    "brightRed",
    "brightCyan",
];

/// The primary checkout (the workspace folder) has no worktree record; it
/// always shows the first palette color.
pub const PRIMARY_WORKTREE_COLOR: &str = WORKTREE_COLORS[0];

impl Document {
    /// The color for a new worktree record: the first of those that the
    /// primary checkout and the recorded worktrees use least.
    pub fn pick_worktree_color(&self) -> &'static str {
        let uses = |color: &str| {
            let recorded = self.worktrees.values();
            recorded.filter(|known| known.color == color).count()
                + usize::from(color == PRIMARY_WORKTREE_COLOR)
        };
        // The first of equal ones.
        WORKTREE_COLORS
            .into_iter()
            .min_by_key(|color| uses(color))
            .expect("a palette")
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

    /// Legacy "gives every hue before any bright shade, then the least used
    /// again".
    #[test]
    fn every_hue_comes_before_any_bright_shade_then_the_least_used() {
        let mut document = Document::default();
        for (index, color) in WORKTREE_COLORS.into_iter().enumerate().skip(1) {
            assert_eq!(document.pick_worktree_color(), color);
            record(&mut document, &format!("w{index}"), color);
        }
        assert!(
            WORKTREE_COLORS[..6]
                .iter()
                .all(|key| !key.starts_with("bright"))
        );
        assert_eq!(document.pick_worktree_color(), "green");
        record(&mut document, "again", "green");
        assert_eq!(document.pick_worktree_color(), "magenta");
    }

    #[test]
    fn a_freed_or_recolored_hue_comes_again_before_a_new_shade() {
        let mut document = Document::default();
        record(&mut document, "a", "blue");
        assert_eq!(document.pick_worktree_color(), "magenta");
        record(&mut document, "b", "#123456");
        assert_eq!(document.pick_worktree_color(), "magenta");
    }
}
