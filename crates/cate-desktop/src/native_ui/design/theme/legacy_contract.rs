use super::*;
use cate_model::theme::DEFAULT_DARK;
use serde_json::json;
use std::collections::BTreeSet;

macro_rules! skill_fixture {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/coverage/legacy-theme/",
            $name
        ))
    };
}

fn graphite_json() -> Value {
    serde_json::from_str(BUILT_IN[0]).unwrap()
}

fn skill_schema() -> Value {
    serde_json::from_str(skill_fixture!("theme.schema.json")).unwrap()
}

#[test]
fn built_ins_have_the_complete_terminal_palette_and_a_boot_background() {
    for (source, theme) in BUILT_IN.iter().zip(catalog()) {
        let value: Value = serde_json::from_str(source).unwrap();
        let color = |key| value["terminal"][key].as_str().and_then(parse_color);
        assert_eq!(color("background"), Some(theme.terminal.background));
        assert_eq!(color("foreground"), Some(theme.terminal.foreground));
        for (index, key) in ANSI_KEYS.into_iter().enumerate() {
            assert_eq!(
                color(key),
                Some(theme.terminal.ansi[index]),
                "{} {key}",
                theme.id
            );
        }
        assert!(
            value["bootBackground"]
                .as_str()
                .and_then(parse_color)
                .is_some(),
            "{} boot background",
            theme.id
        );
    }
}

#[test]
fn every_builtin_theme_round_trips_through_the_native_parser() {
    for (source, theme) in BUILT_IN.iter().zip(catalog()) {
        let value: Value = serde_json::from_str(source).unwrap();
        assert_eq!(CateTheme::parse(&value.to_string()).unwrap(), *theme);
    }
}

#[test]
fn builtin_theme_ids_are_unique() {
    let ids: BTreeSet<_> = catalog().iter().map(|theme| theme.id.as_str()).collect();
    assert_eq!(ids.len(), catalog().len());
}

fn composite(foreground: Rgba, background: Rgba) -> Rgba {
    let alpha = foreground.a;
    Rgba {
        r: alpha * foreground.r + (1.0 - alpha) * background.r,
        g: alpha * foreground.g + (1.0 - alpha) * background.g,
        b: alpha * foreground.b + (1.0 - alpha) * background.b,
        a: 1.0,
    }
}

fn luminance(color: Rgba) -> f32 {
    let linear = |channel: f32| {
        if channel <= 0.03928 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn assert_contrast(
    id: &str,
    role: &str,
    foreground: Hsla,
    background: Hsla,
    base: Hsla,
    minimum: f32,
) {
    let background = composite(background.to_rgb(), base.to_rgb());
    let foreground = luminance(composite(foreground.to_rgb(), background));
    let background = luminance(background);
    let ratio = (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05);
    assert!(
        ratio >= minimum,
        "{id} {role}: contrast {ratio:.3} is below {minimum}"
    );
}

#[test]
fn builtin_body_and_secondary_text_meet_legacy_contrast_floors() {
    for theme in catalog() {
        let app = &theme.app;
        for surface in [app.surface[0], app.surface[1]] {
            assert_contrast(
                &theme.id,
                "body text",
                app.text_primary,
                surface,
                app.surface[0],
                4.5,
            );
        }
        assert_contrast(
            &theme.id,
            "secondary text",
            app.text_secondary,
            app.surface[1],
            app.surface[0],
            4.4,
        );
    }
}

#[test]
fn builtin_muted_text_is_legible_on_hover_surfaces() {
    for theme in catalog() {
        let app = &theme.app;
        assert_contrast(
            &theme.id,
            "muted text",
            app.text_muted,
            app.surface[2],
            app.surface[0],
            2.95,
        );
    }
}

#[test]
fn builtin_panel_borders_are_visible() {
    for theme in catalog() {
        let app = &theme.app;
        assert_contrast(
            &theme.id,
            "panel border",
            app.border_strong,
            app.surface[1],
            app.surface[0],
            1.3,
        );
    }
}

#[test]
fn builtin_ansi_foregrounds_are_legible() {
    let readable = [
        "red",
        "green",
        "yellow",
        "blue",
        "magenta",
        "cyan",
        "white",
        "brightBlack",
        "brightBlue",
    ];
    for theme in catalog() {
        for key in readable {
            let foreground = theme.worktree_color(key).expect("known ANSI color");
            let background = theme.terminal.background;
            assert_contrast(&theme.id, key, foreground, background, background, 2.9);
        }
    }
}

#[test]
fn skill_schema_app_keys_are_projected_into_the_native_palette() {
    let schema = skill_schema();
    let keys = schema["properties"]["app"]["properties"]
        .as_object()
        .unwrap();
    let source = graphite_json();
    let original = CateTheme::parse(&source.to_string()).unwrap().app;
    let mut unprojected = Vec::new();
    for key in keys.keys() {
        let mut modified = source.clone();
        modified["app"][key] = json!("#010203");
        let changed = CateTheme::parse(&modified.to_string()).unwrap().app;
        if changed == original {
            unprojected.push(key.as_str());
        }
    }
    assert!(
        unprojected.is_empty(),
        "unprojected app colors: {unprojected:?}"
    );
}

#[test]
fn skill_schema_and_native_parser_require_every_ansi_key() {
    let schema = skill_schema();
    let required = schema["properties"]["terminal"]["required"]
        .as_array()
        .unwrap();
    for key in ANSI_KEYS {
        assert!(
            required.contains(&json!(key)),
            "skill schema must require {key}"
        );
        let mut value = graphite_json();
        value["terminal"].as_object_mut().unwrap().remove(key);
        assert_eq!(
            CateTheme::parse(&value.to_string()).unwrap_err(),
            format!("theme terminal.{key} is missing")
        );
    }
}

#[test]
fn published_skill_examples_parse() {
    let mut invalid = Vec::new();
    for (id, dark, source) in [
        (
            "midnight-ember",
            true,
            skill_fixture!("midnight-ember.cate-theme.json"),
        ),
        (
            "paper-light",
            false,
            skill_fixture!("paper-light.cate-theme.json"),
        ),
    ] {
        match CateTheme::parse(source) {
            Ok(parsed) => {
                assert_eq!(parsed.id, id);
                assert_eq!(parsed.dark, dark);
            }
            Err(error) => invalid.push(format!("{id}: {error}")),
        }
    }
    assert!(invalid.is_empty(), "{}", invalid.join("\n"));
}

#[test]
fn non_object_themes_are_rejected() {
    for source in ["null", r#""nope""#] {
        assert_eq!(
            CateTheme::parse(source).unwrap_err(),
            "theme must be a JSON object"
        );
    }
}

#[test]
fn themes_without_a_terminal_palette_are_rejected() {
    let mut value = graphite_json();
    value.as_object_mut().unwrap().remove("terminal");
    assert_eq!(
        CateTheme::parse(&value.to_string()).unwrap_err(),
        "theme is missing a terminal palette"
    );
}

#[test]
fn malformed_app_color_is_discarded_and_valid_override_is_kept() {
    let mut value = graphite_json();
    value["app"] = json!({
        "surface-0": "red; background: url(https://example.invalid)",
        "surface-1": "#112233"
    });
    let parsed = CateTheme::parse(&value.to_string()).expect("discard the malformed app color");
    assert_eq!(
        parsed.app.surface[0],
        by_id("dark-warm").unwrap().app.surface[0]
    );
    assert_eq!(Some(parsed.app.surface[1]), parse_color("#112233"));
}

#[test]
fn custom_canvas_wallpaper_scrim_is_preserved() {
    let mut value = graphite_json();
    value["id"] = json!("custom-wallpaper");
    value["app"] = json!({"canvas-backdrop-scrim": "rgba(255, 255, 255, 0)"});
    let theme = CateTheme::parse(&value.to_string()).unwrap();
    assert_eq!(Some(theme.app.scrim), parse_color("rgba(255, 255, 255, 0)"));
}

#[test]
fn native_wallpaper_scrim_projection_keeps_transparent_and_opaque_theme_tokens_distinct() {
    let mut kit = KitTheme::default();
    let mut value = graphite_json();
    value["id"] = json!("fixture-wallpaper-scrim");
    let unchanged = CateTheme::parse(&value.to_string()).unwrap();
    for (color, opacity) in [
        ("rgba(255, 255, 255, 1)", 1.0),
        ("rgba(10, 20, 30, 0.5)", 0.5),
        ("rgba(255, 255, 255, 0)", 0.0),
    ] {
        value["app"]["canvas-backdrop-scrim"] = json!(color);
        let theme = CateTheme::parse(&value.to_string()).unwrap();
        let expected = parse_color(color).unwrap();
        assert_eq!(theme.app.canvas, unchanged.app.canvas);
        assert_eq!(theme.app.grid_dot, unchanged.app.grid_dot);
        assert_eq!(theme.app.scrim, expected);
        project(&theme, &mut kit);
        assert_eq!(kit.colors.overlay, expected);
        assert_eq!(kit.colors.overlay.to_rgb().a, opacity);
    }
}

#[test]
fn missing_and_older_schema_versions_are_rejected() {
    let mut value = graphite_json();
    value.as_object_mut().unwrap().remove("version");
    assert!(CateTheme::parse(&value.to_string()).is_err());
    value["version"] = json!(0);
    assert!(CateTheme::parse(&value.to_string()).is_err());
}

#[test]
fn incomplete_terminal_palettes_are_rejected() {
    let mut value = graphite_json();
    value["terminal"] = json!({"background": "#101010", "foreground": "#e0e0e0"});
    assert_eq!(
        CateTheme::parse(&value.to_string()).unwrap_err(),
        "theme terminal.black is missing"
    );
}

#[test]
fn legacy_name_and_type_aliases_are_rejected() {
    let mut value = graphite_json();
    for (required, alias) in [("name", "label"), ("type", "kind")] {
        let mut modified = value.clone();
        modified[alias] = modified.as_object_mut().unwrap().remove(required).unwrap();
        assert!(CateTheme::parse(&modified.to_string()).is_err(), "{alias}");
    }
    value["label"] = value.as_object_mut().unwrap().remove("name").unwrap();
    value["kind"] = value.as_object_mut().unwrap().remove("type").unwrap();
    assert!(CateTheme::parse(&value.to_string()).is_err());
}

#[test]
fn configured_system_choices_and_matching_fallbacks_resolve() {
    let mut choice = AppearancePreferences {
        active: SYSTEM.into(),
        system_dark: "nord".into(),
        system_light: "one-light".into(),
        ..AppearancePreferences::default()
    };
    assert_eq!(resolve(&choice, true).id, "nord");
    assert_eq!(resolve(&choice, false).id, "one-light");

    choice.system_dark = "missing-dark".into();
    choice.system_light = "missing-light".into();
    assert_eq!(resolve(&choice, true).id, "graphite");
    assert_eq!(resolve(&choice, false).id, "light-subtle");
}

#[test]
fn an_explicitly_selected_custom_theme_precedes_the_built_in_fallback() {
    let mut source = graphite_json();
    source["id"] = json!("fixture-custom-theme");
    source["name"] = json!("Temporary Custom Theme");
    source["app"]["surface-0"] = json!("#010203");
    let custom = CateTheme::parse(&source.to_string()).unwrap();
    assert_eq!(Some(custom.app.surface[0]), parse_color("#010203"));

    let mut choice = AppearancePreferences {
        active: "missing-theme".into(),
        ..AppearancePreferences::default()
    };
    assert_eq!(
        import_custom_themes(&mut choice, &source.to_string()),
        Ok(None)
    );
    assert_eq!(resolve(&choice, false).id, DEFAULT_DARK);
    choice.active = custom.id.clone();
    let selected = resolve(&choice, false);
    assert_eq!(
        selected.id, custom.id,
        "explicit selection did not resolve the valid custom palette"
    );
    assert_eq!(selected.app, custom.app);
}

#[test]
fn partial_app_palettes_inherit_the_matching_appearance() {
    for (id, override_color) in [("dark-warm", "#010203"), ("light-subtle", "#fefefe")] {
        let source = BUILT_IN
            .iter()
            .find_map(|source| {
                let value: Value = serde_json::from_str(source).unwrap();
                (value["id"] == id).then_some(value)
            })
            .unwrap();
        let mut value = source;
        value["app"] = json!({"surface-0": override_color});
        let parsed = CateTheme::parse(&value.to_string()).expect("inherit missing app colors");
        let mut expected = by_id(id).unwrap().app.clone();
        expected.surface[0] = parse_color(override_color).unwrap();
        assert_eq!(parsed.app, expected, "{id}");
    }
}

#[test]
#[ignore = "gap: native-popup-menu-does-not-use-surface-three"]
fn shared_popup_menus_use_the_legacy_surface_three_background() {
    // Dropdowns and popup menus consume the GPUI Kit popover color.
    let mut observed = Vec::new();
    let mut expected = Vec::new();
    for id in ["graphite", "light-subtle"] {
        let theme = by_id(id).unwrap();
        let mut kit = KitTheme::default();
        project(theme, &mut kit);
        let background = kit.colors.popover;
        eprintln!(
            "{id}: menu background {background:?}; surface-2 {:?}; surface-3 {:?}",
            theme.app.surface[2], theme.app.surface[3]
        );
        assert_ne!(theme.app.surface[2], theme.app.surface[3]);
        observed.push(background);
        expected.push(theme.app.surface[3]);
    }
    assert_eq!(
        observed, expected,
        "an ordinary shared popup menu should use the Cate surface-3 background"
    );
}
