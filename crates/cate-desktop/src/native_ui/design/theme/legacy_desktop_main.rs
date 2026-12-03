use super::{AppearancePreferences, resolve};

#[test]
fn an_explicit_light_theme_stays_light_when_the_system_is_dark() {
    let preference = AppearancePreferences {
        active: "one-light".into(),
        ..AppearancePreferences::default()
    };
    let theme = resolve(&preference, true);

    assert_eq!(theme.id, "one-light");
    assert!(!theme.dark);
}
