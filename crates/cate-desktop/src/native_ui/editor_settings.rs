//! This device's editor settings (legacy `EditorPage`): the font file
//! editors draw with, and the Settings → Editor page.

use super::{WorkspacesView, design, worker::Request};
use crate::native_ui::design::ui_px;
use cate_desktop::{EDITOR_FONT_SIZES, EditorPreferences};
use gpui_kit::{
    AnyElement, App, Context, Entity, Global, IntoElement, ParentElement, Styled, Subscription,
    Window,
    component::{
        Sizable,
        button::Button,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    div,
    prelude::*,
    px,
};

struct Installed(EditorPreferences);
impl Global for Installed {}

/// Shows `preferences` in every editor at once.
pub(super) fn install(preferences: EditorPreferences, cx: &mut App) {
    if current(cx) != preferences {
        cx.set_global(Installed(preferences));
        cx.refresh_windows();
    }
}

/// The editor settings in effect.
pub(super) fn current(cx: &App) -> EditorPreferences {
    cx.try_global::<Installed>()
        .map(|installed| installed.0.clone())
        .unwrap_or_default()
}

/// The font family an editor draws with; `None` keeps the default
/// monospace font.
pub(super) fn font_family(preferences: &EditorPreferences) -> Option<String> {
    Some(preferences.font_family.trim())
        .filter(|family| !family.is_empty())
        .map(str::to_owned)
}

/// The page's font family field, rebuilt when the settings change from
/// elsewhere.
pub(super) struct EditorSettingsInputs {
    shown: EditorPreferences,
    font_family: Entity<InputState>,
    _events: Subscription,
}

impl EditorSettingsInputs {
    fn new(
        shown: EditorPreferences,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        let font_family = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g., JetBrains Mono")
                .default_value(shown.font_family.clone())
        });
        let events = cx.subscribe(&font_family, |view, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let value = state.read(cx).value().trim().to_owned();
                view.change_editor_preferences(|preferences| preferences.font_family = value, cx);
            }
        });
        Self {
            shown,
            font_family,
            _events: events,
        }
    }
}

impl WorkspacesView {
    /// Shows `change` at once and saves it for this device.
    fn change_editor_preferences(
        &mut self,
        change: impl FnOnce(&mut EditorPreferences),
        cx: &mut Context<Self>,
    ) {
        let mut preferences = current(cx);
        change(&mut preferences);
        if !preferences.valid() || preferences == current(cx) {
            return;
        }
        install(preferences.clone(), cx);
        if let Some(inputs) = self.editor_settings_inputs.as_mut() {
            inputs.shown = preferences.clone();
        }
        self.request(Request::SaveEditorPreferences(preferences), cx);
    }

    /// The Editor page: this device's editor font.
    pub(super) fn editor_page(
        inputs: &mut Option<EditorSettingsInputs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preferences = current(cx);
        if inputs
            .as_ref()
            .is_none_or(|inputs| inputs.shown != preferences)
        {
            *inputs = Some(EditorSettingsInputs::new(preferences.clone(), window, cx));
        }
        let inputs = inputs.as_ref().expect("editor settings inputs");
        div()
            .flex()
            .flex_col()
            .child(design::setting_row(
                "Editor font size",
                None,
                Self::editor_font_size_select(preferences.font_size, cx),
                cx,
            ))
            .child(design::setting_row(
                "Editor font family",
                Some("Blank = default (Menlo, Monaco)".into()),
                div().w(ui_px(220.0)).child(
                    Input::new(&inputs.font_family)
                        .small()
                        .id("editor-font-family")
                        .aria_label("Editor font family"),
                ),
                cx,
            ))
            .into_any_element()
    }

    fn editor_font_size_select(current: u8, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity().downgrade();
        Button::new("editor-font-size")
            .outline()
            .small()
            .label(current.to_string())
            .accessibility_label("Editor font size")
            .icon(design::icon(design::Glyph::ChevronDown))
            .dropdown_menu(move |mut menu, _, _| {
                for size in EDITOR_FONT_SIZES {
                    let entity = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(size.to_string())
                            .checked(size == current)
                            .on_click(move |_, _, cx| {
                                let _ = entity.update(cx, |view, cx| {
                                    view.change_editor_preferences(
                                        |preferences| preferences.font_size = size,
                                        cx,
                                    )
                                });
                            }),
                    );
                }
                menu.max_h(px(360.0)).scrollable(true)
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_font_family_keeps_the_default_monospace_font() {
        let mut preferences = EditorPreferences::default();
        assert_eq!(font_family(&preferences), None);
        preferences.font_family = "   ".into();
        assert_eq!(font_family(&preferences), None);
        preferences.font_family = "  JetBrains Mono ".into();
        assert_eq!(font_family(&preferences).as_deref(), Some("JetBrains Mono"));
    }
}
