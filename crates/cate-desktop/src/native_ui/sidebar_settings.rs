//! This device's sidebar settings (legacy `SidebarPage`): the sidebar
//! background's opacity, whether expanded workspaces list their skills, and
//! the Settings → Sidebar page.

use super::{WorkspacesView, design, worker::Request};
use crate::native_ui::design::ui_px;
use cate_desktop::{SIDEBAR_TINT_OPACITIES, SidebarPreferences};
use gpui_kit::{
    AnyElement, App, Context, Entity, Global, IntoElement, ParentElement, Styled, Subscription,
    component::{
        slider::{Slider, SliderEvent, SliderState},
        switch::Switch,
    },
    div,
    prelude::*,
};

struct Installed(SidebarPreferences);
impl Global for Installed {}

/// Shows `preferences` in every sidebar at once.
pub(super) fn install(preferences: SidebarPreferences, cx: &mut App) {
    if current(cx) != preferences {
        cx.set_global(Installed(preferences));
        cx.refresh_windows();
    }
}

/// The sidebar settings in effect.
pub(super) fn current(cx: &App) -> SidebarPreferences {
    cx.try_global::<Installed>()
        .map(|installed| installed.0.clone())
        .unwrap_or_default()
}

/// Whether a window showing the sidebar draws it translucent: below full
/// opacity the window blurs what is behind it (legacy macOS `sidebar`
/// vibrancy) and only the sidebar lets it through. `applied` is the
/// window's current state, so the window changes only on a switch.
pub(super) fn sync_window_background(
    sidebar_shown: bool,
    applied: &mut bool,
    window: &mut gpui_kit::Window,
    cx: &App,
) -> bool {
    let translucent = sidebar_shown && current(cx).tint_opacity < 1.0;
    if translucent != *applied {
        *applied = translucent;
        window.set_background_appearance(if translucent {
            gpui_kit::WindowBackgroundAppearance::Blurred
        } else {
            gpui_kit::WindowBackgroundAppearance::Opaque
        });
    }
    translucent
}

/// A slider position as a saved opacity: on the legacy 0.05 grid, in range.
fn opacity(value: f32) -> f32 {
    ((value * 20.0).round() / 20.0).clamp(*SIDEBAR_TINT_OPACITIES.start(), 1.0)
}

/// The page's opacity slider, rebuilt when the settings change from
/// elsewhere.
pub(super) struct SidebarSettingsInputs {
    shown: SidebarPreferences,
    opacity: Entity<SliderState>,
    _events: Subscription,
}

impl SidebarSettingsInputs {
    fn new(shown: SidebarPreferences, cx: &mut Context<WorkspacesView>) -> Self {
        let (min, max) = (
            *SIDEBAR_TINT_OPACITIES.start(),
            *SIDEBAR_TINT_OPACITIES.end(),
        );
        let value = shown.tint_opacity;
        let state = cx.new(|_| {
            SliderState::new()
                .min(min)
                .max(max)
                .step(0.05)
                .default_value(value)
        });
        let events = cx.subscribe(&state, |view, _, event: &SliderEvent, cx| match event {
            SliderEvent::Release(value) => {
                let value = opacity(value.start());
                view.change_sidebar_preferences(|preferences| preferences.tint_opacity = value, cx);
            }
            SliderEvent::Change(_) => cx.notify(),
        });
        Self {
            shown,
            opacity: state,
            _events: events,
        }
    }
}

impl WorkspacesView {
    /// Shows `change` at once and saves it for this device.
    fn change_sidebar_preferences(
        &mut self,
        change: impl FnOnce(&mut SidebarPreferences),
        cx: &mut Context<Self>,
    ) {
        let mut preferences = current(cx);
        change(&mut preferences);
        if !preferences.valid() || preferences == current(cx) {
            return;
        }
        install(preferences.clone(), cx);
        if let Some(inputs) = self.sidebar_settings_inputs.as_mut() {
            inputs.shown = preferences.clone();
        }
        self.request(Request::SaveSidebarPreferences(preferences), cx);
    }

    /// The Sidebar page: the skills overview and the background opacity.
    pub(super) fn sidebar_page(
        inputs: &mut Option<SidebarSettingsInputs>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preferences = current(cx);
        if inputs
            .as_ref()
            .is_none_or(|inputs| inputs.shown != preferences)
        {
            *inputs = Some(SidebarSettingsInputs::new(preferences.clone(), cx));
        }
        let inputs = inputs.as_ref().expect("sidebar settings inputs");
        let percent = (opacity(inputs.opacity.read(cx).value().start()) * 100.0).round();
        let entity = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .child(design::setting_row(
                "Show skills in workspace overview",
                Some("List installed agent skills beneath expanded workspaces.".into()),
                Switch::new("sidebar-show-skills")
                    .checked(preferences.show_skills)
                    .accessibility_label("Show skills in workspace overview")
                    .on_click(move |checked, _, cx| {
                        let checked = *checked;
                        let _ = entity.update(cx, |view, cx| {
                            view.change_sidebar_preferences(
                                |preferences| preferences.show_skills = checked,
                                cx,
                            )
                        });
                    }),
                cx,
            ))
            .child(design::setting_row(
                "Sidebar background opacity",
                Some(format!("{percent}%").into()),
                div().w(ui_px(160.0)).child(
                    Slider::new(&inputs.opacity).accessibility_label("Sidebar background opacity"),
                ),
                cx,
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_positions_save_on_the_legacy_grid_within_range() {
        assert_eq!(opacity(0.65000004), 0.65);
        assert_eq!(opacity(1.0000001), 1.0);
        assert_eq!(opacity(0.2999), 0.3);
        assert!(
            SidebarPreferences {
                tint_opacity: opacity(0.3),
                show_skills: true
            }
            .valid()
        );
    }
}
