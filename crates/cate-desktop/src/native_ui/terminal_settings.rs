//! This device's terminal settings (legacy `TerminalPage`): the values
//! terminals draw with, from the editor's font, and type with, and the rows the Settings → Terminal page
//! shows above the workspace default shell and scrollback limit (legacy
//! `WorkspaceTerminalPage`). Settings → Browser shows its "Open links" row.

use super::{WorkspacesView, design, worker::Request};
use crate::native_ui::design::ui_px;
use cate_desktop::{EditorPreferences, LinkOpenTarget, TerminalPreferences};
use gpui_kit::{
    AnyElement, App, Context, Global, IntoElement, ParentElement, Styled, Window, WindowId,
    component::switch::Switch,
    div,
    prelude::*,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const DEFAULT_FONT_FAMILY: &str = "Menlo";
const DEFAULT_FONT_SIZE: f32 = 13.0;
/// The row height the default font size draws with.
const DEFAULT_ROW_HEIGHT: f32 = 17.0;
/// The least WCAG contrast terminal text draws with (AA).
pub(super) const MINIMUM_CONTRAST: f32 = 4.5;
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

/// Terminals draw with the editor's font.
pub(super) fn font_family(editor: &EditorPreferences) -> String {
    super::editor_settings::font_family(editor).unwrap_or_else(|| DEFAULT_FONT_FAMILY.to_owned())
}

pub(super) fn font_size(editor: &EditorPreferences) -> f32 {
    f32::from(editor.font_size)
}

pub(super) fn row_height(font_size: f32) -> f32 {
    (font_size * DEFAULT_ROW_HEIGHT / DEFAULT_FONT_SIZE).round()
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
        self.request(Request::SaveTerminalPreferences(preferences), cx);
    }

    /// The Terminal page: this device's terminal settings, then the
    /// workspace's scrollback limit.
    pub(super) fn terminal_page(
        scrollback: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preferences = current(cx);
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
        div()
            .flex()
            .flex_col()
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
            .children(scrollback)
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
        design::select(
            "terminal-link-open-target",
            "Open links",
            label,
            current,
            CHOICES.map(|(target, label)| (target, label.into())).into(),
            move |target, _, cx| {
                let _ = entity.update(cx, |view, cx| {
                    view.change_terminal_preferences(
                        |preferences| preferences.link_open_target = target,
                        cx,
                    )
                });
            },
        )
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
    fn terminals_draw_with_the_editor_font_and_size() {
        let mut editor = EditorPreferences::default();
        assert_eq!(font_family(&editor), "Menlo");
        assert_eq!(font_size(&editor), 12.0);
        editor.font_family = "  Fira Code ".into();
        editor.font_size = 20;
        assert_eq!(font_family(&editor), "Fira Code");
        assert_eq!(font_size(&editor), 20.0);
        assert_eq!(row_height(13.0), 17.0);
        assert_eq!(row_height(20.0), 26.0);
    }
}
