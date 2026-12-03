use crate::native_ui::design;
use cate_model::WORKTREE_COLORS;
use gpui_kit::Hsla;
use std::collections::BTreeSet;

fn rgb_bytes(color: Hsla) -> [u8; 3] {
    let rgb = color.to_rgb();
    [rgb.r, rgb.g, rgb.b].map(|channel| (channel * 255.0).round() as u8)
}

#[test]
fn graphite_worktree_palette_resolves_unique_colors_and_preserves_literals() {
    let theme = &design::catalog()[0];
    assert_eq!(theme.id, "graphite");
    assert_eq!(theme.worktree_color("green"), Some(theme.terminal.ansi[2]));
    assert_eq!(
        theme.worktree_color("#123456").map(rgb_bytes),
        Some([0x12, 0x34, 0x56]),
    );
    assert_eq!(theme.worktree_color("nope"), None);
    let palette = WORKTREE_COLORS.map(|key| {
        rgb_bytes(theme.worktree_color(key).unwrap_or_else(|| {
            panic!("worktree color {key} must resolve in the first built-in theme")
        }))
    });
    let unique = BTreeSet::from(palette);
    assert!(unique.len() > 3);
    assert_eq!(unique.len(), palette.len());
}
