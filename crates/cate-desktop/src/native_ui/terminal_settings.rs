//! This device's terminal settings (legacy `TerminalPage` and the default
//! shell row of `WorkspaceTerminalPage`): the values terminals draw and type
//! with, and the rows the Settings → Terminal page shows above the workspace
//! scrollback limit. Settings → Browser shows its "Open links" row.

use super::{WorkspacesView, design, worker::Request};
use crate::native_ui::design::ui_px;
use cate_desktop::{
    LinkOpenTarget, MAX_TERMINAL_FONT_SIZE, TERMINAL_SCROLL_SPEEDS, TerminalPreferences,
};
use gpui_kit::{
    AnyElement, App, Context, Entity, Global, IntoElement, ParentElement, Styled, Subscription,
    Window, WindowId,
    component::{
        Sizable,
        button::Button,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        slider::{Slider, SliderEvent, SliderState},
        switch::Switch,
    },
    div,
    prelude::*,
    px,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const DEFAULT_FONT_FAMILY: &str = "Menlo";
const DEFAULT_FONT_SIZE: f32 = 13.0;
/// The row height the default font size draws with.
const DEFAULT_ROW_HEIGHT: f32 = 17.0;
/// xterm's caret blink interval.
const BLINK: Duration = Duration::from_millis(600);

struct Installed(TerminalPreferences);
impl Global for Installed {}

/// Shows `preferences` in every terminal at once.
pub(super) fn install(preferences: TerminalPreferences, cx: &mut App) {
    if current(cx) != preferences {
        cx.set_global(Installed(preferences));
        cx.refresh_windows();
    }
}

/// The terminal settings in effect.
pub(super) fn current(cx: &App) -> TerminalPreferences {
    cx.try_global::<Installed>()
        .map(|installed| installed.0.clone())
        .unwrap_or_default()
}

pub(super) fn font_family(preferences: &TerminalPreferences) -> String {
    match preferences.font_family.trim() {
        "" => DEFAULT_FONT_FAMILY.to_owned(),
        family => family.to_owned(),
    }
}

/// 0 uses the default size.
pub(super) fn font_size(preferences: &TerminalPreferences) -> f32 {
    match preferences.font_size {
        0 => DEFAULT_FONT_SIZE,
        size => f32::from(size.min(MAX_TERMINAL_FONT_SIZE)),
    }
}

pub(super) fn row_height(font_size: f32) -> f32 {
    (font_size * DEFAULT_ROW_HEIGHT / DEFAULT_FONT_SIZE).round()
}

/// Scales a wheel or trackpad delta by the scroll speed setting.
pub(super) fn scroll_speed(cx: &App) -> f32 {
    let speed = current(cx).scroll_speed;
    if TERMINAL_SCROLL_SPEEDS.contains(&speed) {
        speed
    } else {
        1.0
    }
}

pub(super) fn option_is_meta(cx: &App) -> bool {
    current(cx).option_is_meta
}

#[derive(Default)]
struct BlinkClock {
    origin: Option<Instant>,
    /// The repaint each window has pending, so paints share one timer.
    scheduled: HashMap<WindowId, Instant>,
}
impl Global for BlinkClock {}

/// Whether a blinking caret shows now; schedules this window's repaint at
/// the next phase change.
pub(super) fn blink_phase(window: &mut Window, cx: &mut App) -> bool {
    let now = Instant::now();
    let clock = cx.default_global::<BlinkClock>();
    let origin = *clock.origin.get_or_insert(now);
    let elapsed = now.saturating_duration_since(origin).as_millis();
    let period = BLINK.as_millis();
    let phase = elapsed / period;
    let next = origin + BLINK * u32::try_from(phase + 1).unwrap_or(u32::MAX);
    let id = window.window_handle().window_id();
    clock.scheduled.retain(|_, deadline| *deadline > now);
    if clock.scheduled.get(&id) != Some(&next) {
        clock.scheduled.insert(id, next);
        window
            .spawn(cx, async move |cx| {
                cx.background_executor()
                    .timer(next.saturating_duration_since(Instant::now()))
                    .await;
                let _ = cx.update(|window, _| window.refresh());
            })
            .detach();
    }
    phase.is_multiple_of(2)
}

/// `foreground`, lifted or deepened until it reaches `minimum` WCAG contrast
/// against `background` (xterm's `minimumContrastRatio`).
pub(super) fn contrasted(foreground: [u8; 3], background: [u8; 3], minimum: f32) -> [u8; 3] {
    if minimum.is_nan() || minimum <= 1.0 || ratio(foreground, background) >= minimum {
        return foreground;
    }
    let lighter = luminance(foreground) >= luminance(background);
    let toward = |target: [u8; 3]| {
        (1..=10).find_map(|step| {
            let mixed = mix(foreground, target, step as f32 / 10.0);
            (ratio(mixed, background) >= minimum).then_some(mixed)
        })
    };
    let (first, second) = if lighter {
        ([255; 3], [0; 3])
    } else {
        ([0; 3], [255; 3])
    };
    toward(first).or_else(|| toward(second)).unwrap_or(
        if ratio(first, background) >= ratio(second, background) {
            first
        } else {
            second
        },
    )
}

fn mix(from: [u8; 3], to: [u8; 3], amount: f32) -> [u8; 3] {
    std::array::from_fn(|index| {
        let (from, to) = (f32::from(from[index]), f32::from(to[index]));
        (from + (to - from) * amount).round() as u8
    })
}

fn luminance(color: [u8; 3]) -> f32 {
    let channel = |value: u8| {
        let value = f32::from(value) / 255.0;
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color[0]) + 0.7152 * channel(color[1]) + 0.0722 * channel(color[2])
}

fn ratio(first: [u8; 3], second: [u8; 3]) -> f32 {
    let (first, second) = (luminance(first), luminance(second));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

/// The page's text and slider controls, rebuilt when the settings change
/// from elsewhere.
pub(super) struct TerminalSettingsInputs {
    shown: TerminalPreferences,
    font_family: Entity<InputState>,
    shell: Entity<InputState>,
    scroll: Entity<SliderState>,
    contrast: Entity<SliderState>,
    _events: Vec<Subscription>,
}

impl TerminalSettingsInputs {
    fn new(
        shown: TerminalPreferences,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        let text = |value: &str,
                    placeholder: &'static str,
                    window: &mut Window,
                    cx: &mut Context<WorkspacesView>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value.to_owned())
            })
        };
        let font_family = text(&shown.font_family, "e.g., Menlo, Monaco", window, cx);
        let shell = text(&shown.default_shell, "Auto-detect", window, cx);
        let slider = |range: &std::ops::RangeInclusive<f32>,
                      step: f32,
                      value: f32,
                      cx: &mut Context<WorkspacesView>| {
            let (min, max) = (*range.start(), *range.end());
            cx.new(|_| {
                SliderState::new()
                    .min(min)
                    .max(max)
                    .step(step)
                    .default_value(value)
            })
        };
        let scroll = slider(&TERMINAL_SCROLL_SPEEDS, 0.25, shown.scroll_speed, cx);
        // Above ~7:1 nearly all text is already forced to black or white.
        let contrast = slider(&(1.0..=7.0), 0.1, shown.contrast.min(7.0), cx);
        let commit_text = |state: &Entity<InputState>,
                           apply: fn(&mut TerminalPreferences, String),
                           cx: &mut Context<WorkspacesView>| {
            cx.subscribe(state, move |view, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let value = state.read(cx).value().trim().to_owned();
                    view.change_terminal_preferences(|preferences| apply(preferences, value), cx);
                }
            })
        };
        let commit_slider = |state: &Entity<SliderState>,
                             apply: fn(&mut TerminalPreferences, f32),
                             cx: &mut Context<WorkspacesView>| {
            cx.subscribe(state, move |view, _, event: &SliderEvent, cx| match event {
                SliderEvent::Release(value) => {
                    let value = value.start();
                    view.change_terminal_preferences(|preferences| apply(preferences, value), cx);
                }
                SliderEvent::Change(_) => cx.notify(),
            })
        };
        let events = vec![
            commit_text(
                &font_family,
                |preferences, value| preferences.font_family = value,
                cx,
            ),
            commit_text(
                &shell,
                |preferences, value| preferences.default_shell = value,
                cx,
            ),
            commit_slider(
                &scroll,
                |preferences, value| preferences.scroll_speed = value,
                cx,
            ),
            commit_slider(
                &contrast,
                |preferences, value| preferences.contrast = value,
                cx,
            ),
        ];
        Self {
            shown,
            font_family,
            shell,
            scroll,
            contrast,
            _events: events,
        }
    }
}

impl WorkspacesView {
    /// Shows `change` at once and saves it for this device.
    fn change_terminal_preferences(
        &mut self,
        change: impl FnOnce(&mut TerminalPreferences),
        cx: &mut Context<Self>,
    ) {
        let mut preferences = current(cx);
        change(&mut preferences);
        if !preferences.valid() || preferences == current(cx) {
            return;
        }
        install(preferences.clone(), cx);
        if let Some(inputs) = self.terminal_settings_inputs.as_mut() {
            inputs.shown = preferences.clone();
        }
        self.request(Request::SaveTerminalPreferences(preferences), cx);
    }

    /// The Terminal page: this device's terminal settings, then the
    /// workspace's scrollback limit.
    pub(super) fn terminal_page(
        inputs: &mut Option<TerminalSettingsInputs>,
        scrollback: Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preferences = current(cx);
        if inputs
            .as_ref()
            .is_none_or(|inputs| inputs.shown != preferences)
        {
            *inputs = Some(TerminalSettingsInputs::new(preferences.clone(), window, cx));
        }
        let inputs = inputs.as_ref().expect("terminal settings inputs");
        let switch = |id: &'static str,
                      label: &'static str,
                      checked: bool,
                      apply: fn(&mut TerminalPreferences, bool)| {
            let entity = cx.entity().downgrade();
            Switch::new(id)
                .checked(checked)
                .accessibility_label(label)
                .on_click(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = entity.update(cx, |view, cx| {
                        view.change_terminal_preferences(
                            |preferences| apply(preferences, checked),
                            cx,
                        )
                    });
                })
        };
        let scroll_speed = inputs.scroll.read(cx).value().start();
        let contrast = inputs.contrast.read(cx).value().start();
        div()
            .flex()
            .flex_col()
            .child(design::setting_row(
                "Font family override",
                None,
                div().w(ui_px(220.0)).child(
                    Input::new(&inputs.font_family)
                        .small()
                        .id("terminal-font-family")
                        .aria_label("Terminal font family"),
                ),
                cx,
            ))
            .child(design::setting_row(
                "Font size override",
                Some("Default uses 13.".into()),
                Self::terminal_font_size_select(preferences.font_size, cx),
                cx,
            ))
            .child(design::setting_row(
                "Scroll speed",
                Some(format!("{scroll_speed:.2}x").into()),
                div().w(ui_px(160.0)).child(
                    Slider::new(&inputs.scroll).accessibility_label("Terminal scroll speed"),
                ),
                cx,
            ))
            .child(design::setting_row(
                "Text contrast",
                Some(
                    if contrast <= 1.0 {
                        "Off. Theme colors shown exactly.".to_owned()
                    } else {
                        format!("{contrast:.1}:1. Lifts dim text (4.5 = WCAG AA).")
                    }
                    .into(),
                ),
                div().w(ui_px(160.0)).child(
                    Slider::new(&inputs.contrast).accessibility_label("Terminal text contrast"),
                ),
                cx,
            ))
            .child(design::setting_row(
                "Blink cursor",
                Some(
                    "A steady cursor avoids a redraw on every blink, saving power when idle."
                        .into(),
                ),
                switch(
                    "terminal-cursor-blink",
                    "Blink cursor",
                    preferences.cursor_blink,
                    |preferences, value| preferences.cursor_blink = value,
                ),
                cx,
            ))
            .child(design::setting_row(
                "Use ⌥ Option as Meta",
                Some(
                    "On: ⌥+key sends Meta/ESC (e.g. ⌥F / ⌥B word motion). Off: ⌥ types special characters."
                        .into(),
                ),
                switch(
                    "terminal-option-meta",
                    "Use Option as Meta",
                    preferences.option_is_meta,
                    |preferences, value| preferences.option_is_meta = value,
                ),
                cx,
            ))
            .child(design::setting_row(
                "Default shell path",
                Some(
                    "Leave blank to auto-detect ($SHELL, then a platform default). Local workspaces use it when their runtime starts."
                        .into(),
                ),
                div().w(ui_px(220.0)).child(
                    Input::new(&inputs.shell)
                        .small()
                        .id("terminal-default-shell")
                        .aria_label("Default shell path"),
                ),
                cx,
            ))
            .children(scrollback)
            .into_any_element()
    }

    fn terminal_font_size_select(current: u8, cx: &Context<Self>) -> AnyElement {
        let label = |size: u8| {
            if size == 0 {
                "Default".to_owned()
            } else {
                size.to_string()
            }
        };
        let entity = cx.entity().downgrade();
        Button::new("terminal-font-size")
            .outline()
            .small()
            .label(label(current))
            .accessibility_label("Terminal font size")
            .icon(design::icon(design::Glyph::ChevronDown))
            .dropdown_menu(move |mut menu, _, _| {
                for size in std::iter::once(0).chain(6..=MAX_TERMINAL_FONT_SIZE) {
                    let entity = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label(size))
                            .checked(size == current)
                            .on_click(move |_, _, cx| {
                                let _ = entity.update(cx, |view, cx| {
                                    view.change_terminal_preferences(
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

    /// Settings › Browser's "Open links" (legacy keeps `linkOpenTarget`
    /// on the Browser page; it stays in this device's terminal settings).
    pub(super) fn link_open_select(current: LinkOpenTarget, cx: &Context<Self>) -> AnyElement {
        const CHOICES: [(LinkOpenTarget, &str); 3] = [
            (LinkOpenTarget::Ask, "Ask each time"),
            (LinkOpenTarget::Cate, "In Cate"),
            (LinkOpenTarget::External, "In system browser"),
        ];
        let label = CHOICES
            .iter()
            .find(|(target, _)| *target == current)
            .map_or("Ask each time", |(_, label)| label);
        let entity = cx.entity().downgrade();
        Button::new("terminal-link-open-target")
            .outline()
            .small()
            .label(label)
            .accessibility_label("Open links")
            .icon(design::icon(design::Glyph::ChevronDown))
            .dropdown_menu(move |mut menu, _, _| {
                for (target, label) in CHOICES {
                    let entity = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(target == current)
                            .on_click(move |_, _, cx| {
                                let _ = entity.update(cx, |view, cx| {
                                    view.change_terminal_preferences(
                                        |preferences| preferences.link_open_target = target,
                                        cx,
                                    )
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }
}

/// Remembers the answer to the first-click "Open link" question for this
/// device, as legacy's `linkOpenTarget`, from outside the Settings page.
pub(super) fn remember_link_open_target(
    target: LinkOpenTarget,
    requests: &tokio::sync::mpsc::Sender<Request>,
    cx: &mut App,
) {
    let mut preferences = current(cx);
    if preferences.link_open_target == target {
        return;
    }
    preferences.link_open_target = target;
    install(preferences.clone(), cx);
    let _ = requests.try_send(Request::SaveTerminalPreferences(preferences));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_text_meets_the_minimum_contrast_and_keeps_exact_colors_when_off() {
        let background = [30, 30, 30];
        let dim = [70, 70, 70];
        assert_eq!(contrasted(dim, background, 1.0), dim);
        let lifted = contrasted(dim, background, 4.5);
        assert!(ratio(lifted, background) >= 4.5);
        assert!(luminance(lifted) > luminance(dim));
        let light = [250, 250, 250];
        let pale = [220, 220, 220];
        assert!(ratio(contrasted(pale, light, 4.5), light) >= 4.5);
        assert_eq!(contrasted([255; 3], [0; 3], 21.0), [255; 3]);
    }

    #[test]
    #[ignore = "gap: terminal-inherited-editor-font-size"]
    fn legacy_terminal_parts_use_the_editor_default_for_inherited_terminal_font_size() {
        let terminal = TerminalPreferences::default();
        let editor = cate_desktop::EditorPreferences::default();
        assert_eq!(terminal.font_size, 0);
        assert_eq!(font_size(&terminal), f32::from(editor.font_size));
    }

    #[test]
    fn terminal_font_settings_resolve_defaults_and_row_height() {
        let mut preferences = TerminalPreferences::default();
        assert_eq!(font_family(&preferences), "Menlo");
        assert_eq!(font_size(&preferences), 13.0);
        assert_eq!(row_height(13.0), 17.0);
        preferences.font_family = "  Fira Code ".into();
        preferences.font_size = 20;
        assert_eq!(font_family(&preferences), "Fira Code");
        assert_eq!(font_size(&preferences), 20.0);
        assert_eq!(row_height(20.0), 26.0);
    }
}
