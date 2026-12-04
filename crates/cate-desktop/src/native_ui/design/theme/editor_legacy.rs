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

#[test]
fn replacing_a_custom_palette_reprojects_all_native_colors_for_each_builtin_or_fallback() {
    let source = include_str!("../../../../../../assets/themes/graphite.json");
    let mut custom: serde_json::Value = serde_json::from_str(source).unwrap();
    custom["id"] = "fixture-custom".into();
    custom["app"]["surface-1"] = "#ff00ff".into();
    custom["app"]["text-primary"] = "#abcdef".into();
    custom["app"]["custom-token"] = "#123456".into();
    let custom = CateTheme::parse(&custom.to_string()).unwrap();

    for (selected, expected_id) in [
        ("graphite", "graphite"),
        ("light-subtle", "light-subtle"),
        ("deleted-theme", "graphite"),
    ] {
        let mut live = KitTheme::default();
        project(&custom, &mut live);
        assert_eq!(live.colors.sidebar, parse_color("#ff00ff").unwrap());
        assert_eq!(live.colors.foreground, parse_color("#abcdef").unwrap());

        let choice = AppearancePreferences {
            active: selected.into(),
            ..Default::default()
        };
        let resolved = resolve(&choice, false);
        assert_eq!(resolved.id, expected_id);
        project(resolved, &mut live);

        let mut fresh = KitTheme::default();
        project(by_id(expected_id).unwrap(), &mut fresh);
        assert_eq!(live.colors, fresh.colors, "native projection of {selected}");
        assert_ne!(live.colors.sidebar, custom.app.surface[1]);
        assert_ne!(live.colors.foreground, custom.app.text_primary);
    }
}

#[test]
#[ignore = "gap: theme-ui-scale-upper-bound"]
fn native_appearance_scale_keeps_the_legacy_upper_clamp_and_nan_default() {
    let mut kit = KitTheme::default();
    let base = super::super::metrics::TEXT_MD;

    scale_text(&mut kit, 1.25);
    assert_eq!(kit.font_size, px(base * 1.25));
    scale_text(&mut kit, f64::NAN);
    assert_eq!(kit.font_size, px(base));
    scale_text(&mut kit, 5.0);
    assert_eq!(
        kit.font_size,
        px(base * 2.0),
        "extreme native UI scale must clamp to the legacy maximum"
    );
}
