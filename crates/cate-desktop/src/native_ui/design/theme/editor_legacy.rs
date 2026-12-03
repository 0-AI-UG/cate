use super::*;

#[test]
fn shared_editor_palette_projects_repeatably_and_restores_after_a_theme_switch() {
    let mut choice = AppearancePreferences {
        active: "graphite".into(),
        ..AppearancePreferences::default()
    };
    let mut kit = KitTheme::default();
    let editor_colors = |kit: &KitTheme| {
        (
            kit.colors.background,
            kit.colors.foreground,
            kit.colors.caret,
            kit.colors.selection,
        )
    };

    project(resolve(&choice, false), &mut kit);
    let original = editor_colors(&kit);
    project(resolve(&choice.clone(), false), &mut kit);
    assert_eq!(editor_colors(&kit), original);

    choice.active = "light-subtle".into();
    let light = resolve(&choice, false);
    project(light, &mut kit);
    assert_ne!(editor_colors(&kit), original);
    assert_eq!(kit.colors.background, light.app.surface[0]);
    assert_eq!(kit.colors.caret, light.app.text_primary);

    choice.active = "graphite".into();
    project(resolve(&choice, false), &mut kit);
    assert_eq!(editor_colors(&kit), original);
}
