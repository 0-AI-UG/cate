//! Device settings pages the App Shell hosts (legacy `AppearancePage`,
//! `CanvasPage`, `NotificationsPage`, `BrowserPage`, `ShortcutsPage` and the
//! desktop `GeneralPage`). Each renders the body of one page of
//! the settings overlay; `shell` owns the overlay and its navigation.

use super::{
    WorkspacesView, bind_button_action,
    design::{self, ActiveCateTheme},
    shell::SettingsPage,
    worker::{Request, Screen},
};
use crate::native_ui::design::ui_px;
use cate_desktop::{AppearancePreferences, CanvasGridStyle};
use gpui_kit::{
    AnyElement, AsKeystroke, Context, Div, Entity, Hsla, IntoElement, Keymap, Menu, MenuItem,
    ParentElement, PathPromptOptions, Role, SharedString, Styled, Subscription, Window,
    component::{
        ActiveTheme, Disableable, Selectable, Sizable,
        button::{Button, ButtonVariants},
        kbd::Kbd,
        slider::{SliderEvent, SliderState},
        switch::Switch,
    },
    div,
    prelude::*,
};

/// What a theme card keeps beside its swatches.
const CARD_PAD: f32 = 8.0;

/// The guide "Create your own theme" opens.
const THEME_GUIDE_URL: &str =
    "https://github.com/0-AI-UG/cate/blob/main/skills/cate-theme/SKILL.md";

/// Theme cards in a row (legacy `grid-cols-2 md:grid-cols-3 xl:grid-cols-4`).
fn theme_columns(window_width: f32) -> u16 {
    match window_width {
        width if width >= 1280.0 => 4,
        width if width >= 768.0 => 3,
        _ => 2,
    }
}

/// Two overlapping swatches standing for a theme (legacy `OrbPair`).
fn orbs(first: Hsla, second: Hsla, border: Hsla) -> Div {
    let orb = |color: Hsla| {
        div()
            .size(ui_px(16.0))
            .rounded_full()
            .border(crate::native_ui::design::HAIRLINE)
            .border_color(border)
            .bg(color)
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .child(orb(first))
        .child(orb(second).ml(ui_px(-6.0)))
}

/// "Create your own theme": opens the theme guide.
fn theme_guide_card(cx: &Context<WorkspacesView>) -> impl IntoElement + use<> {
    let app = cx.cate().app.clone();
    Button::new("appearance-theme-guide")
        .ghost()
        .w_full()
        .h_auto()
        .mb_3()
        .px_3()
        .py_2()
        .rounded(gpui_kit::px(8.0))
        .border(crate::native_ui::design::HAIRLINE)
        .border_color(app.border_subtle)
        .bg(app.surface[2])
        .accessibility_label("Create your own theme")
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(ui_px(10.0))
                .child(
                    div()
                        .size(ui_px(28.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(ui_px(6.0))
                        .bg(app.accent.opacity(0.15))
                        .child(
                            design::icon(design::Glyph::Sparkles)
                                .small()
                                .text_color(app.accent),
                        ),
                )
                .child(
                    div()
                        .text_size(ui_px(design::metrics::TEXT_XS))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(app.text_primary)
                        .child("Create your own theme"),
                ),
        )
        .on_click(|_, _, cx| cx.open_url(THEME_GUIDE_URL))
}

/// Whether the settings search `query` (lowercase) shows the row `title` of
/// the Shortcuts page. A search for the page itself shows every row (legacy).
fn finds_shortcut(query: &str, title: &str) -> bool {
    let page = SettingsPage::Input;
    page.title().to_lowercase().contains(query)
        || title.to_lowercase().contains(query)
        || (page.matches(query) && !super::shortcuts::titled(query))
}

impl WorkspacesView {
    /// Shows `choice` at once and saves it for this device.
    fn choose_theme(
        &mut self,
        choice: AppearancePreferences,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        design::install(choice.clone(), Some(window), cx);
        self.request(Request::SaveAppearance(choice), cx);
    }

    /// One theme card: orbs and name, selected when it is the active choice.
    /// An exportable theme offers Export on hover. Imported themes also
    /// offer a confirmed removal, as legacy `ThemeCard` did.
    fn theme_card(
        &self,
        (id, name): (SharedString, SharedString),
        swatches: Div,
        active: bool,
        choose: impl Fn(&mut AppearancePreferences) + 'static,
        theme: Option<(&str, bool)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let app = cx.cate().app.clone();
        let card = bind_button_action(
            Button::new(id.clone())
                .ghost()
                .w_full()
                .h(ui_px(36.0))
                .px(ui_px(CARD_PAD))
                .rounded(gpui_kit::px(8.0))
                .border(crate::native_ui::design::HAIRLINE)
                .border_color(match active {
                    true => app.accent,
                    false => app.border_subtle,
                })
                .when(active, |card| card.bg(app.accent.opacity(0.1)))
                .selected(active)
                .accessibility_label(format!("Theme {name}"))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(ui_px(design::metrics::TEXT_XS))
                        .text_color(app.text_primary)
                        .child(swatches)
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .children(active.then(|| {
                            design::icon(design::Glyph::Check)
                                .xsmall()
                                .text_color(app.accent)
                        })),
                ),
            cx,
            move |view, window, cx| {
                let mut choice = design::selected(cx);
                choose(&mut choice);
                view.choose_theme(choice, window, cx);
            },
        );
        let Some((theme, removable)) = theme else {
            return card.into_any_element();
        };
        let confirming = self.theme_removal.as_deref() == Some(theme);
        let label = if confirming {
            "Confirm removal"
        } else {
            "Remove theme"
        };
        let exporting = theme.to_owned();
        let export = bind_button_action(
            design::icon_button(
                format!("export-theme-{theme}"),
                design::Glyph::Download,
                "Export theme",
            )
            .xsmall(),
            cx,
            move |view, window, cx| view.export_theme(&exporting, window, cx),
        );
        let theme = theme.to_owned();
        div()
            .relative()
            .group(id.clone())
            .child(card)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_1()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .when(!confirming, |remove| {
                        remove
                            .opacity(0.0)
                            .group_hover(id, |remove| remove.opacity(1.0))
                    })
                    .child(export)
                    .children(removable.then(|| {
                        bind_button_action(
                            design::icon_button(
                                format!("remove-theme-{theme}"),
                                design::Glyph::Close,
                                label,
                            )
                            .xsmall(),
                            cx,
                            move |view, window, cx| {
                                if view.theme_removal.as_deref() != Some(theme.as_str()) {
                                    view.theme_removal = Some(theme.clone());
                                    cx.notify();
                                    return;
                                }
                                view.theme_removal = None;
                                let mut choice = design::selected(cx);
                                design::remove_custom_theme(&mut choice, &theme);
                                view.choose_theme(choice, window, cx);
                            },
                        )
                    })),
            )
            .into_any_element()
    }

    /// A menu of every theme for one side of the System choice.
    fn system_theme_select(
        &self,
        id: &'static str,
        dark: bool,
        current: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let themes = design::themes(&design::selected(cx));
        let name = themes
            .iter()
            .find(|theme| theme.id == current)
            .map_or_else(|| current.to_owned(), |theme| theme.name.clone());
        let entity = cx.entity().downgrade();
        design::select(
            id,
            if dark {
                "Dark appearance"
            } else {
                "Light appearance"
            },
            name,
            current.to_owned(),
            themes
                .into_iter()
                .map(|theme| (theme.id.clone(), theme.name.clone().into()))
                .collect(),
            move |id, window, cx| {
                let _ = entity.update(cx, |view, cx| {
                    let mut choice = design::selected(cx);
                    if dark {
                        choice.system_dark = id;
                    } else {
                        choice.system_light = id;
                    }
                    view.choose_theme(choice, window, cx);
                });
            },
        )
        .into_any_element()
    }

    /// This device's interface size (legacy `uiScale`).
    fn ui_scale_select(current: f64, cx: &Context<Self>) -> AnyElement {
        const CHOICES: [f64; 6] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5];
        let percent = |scale: f64| format!("{}%", (scale * 100.0).round());
        let entity = cx.entity().downgrade();
        design::select(
            "appearance-ui-scale",
            "UI scale",
            percent(current),
            current,
            CHOICES.map(|scale| (scale, percent(scale).into())).into(),
            move |scale, window, cx| {
                let _ = entity.update(cx, |view, cx| {
                    let mut choice = design::selected(cx);
                    choice.ui_scale = scale;
                    view.choose_theme(choice, window, cx);
                });
            },
        )
        .into_any_element()
    }

    /// Asks for a theme JSON file and adds its themes to this device
    /// (legacy Appearance "Import…").
    fn import_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Theme".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(Some(paths))) = pending.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let source =
                std::fs::read_to_string(&path).map_err(|error| format!("Import failed: {error}"));
            let _ = view.update_in(cx, |view, window, cx| {
                let mut choice = design::selected(cx);
                match source.and_then(|source| design::import_custom_themes(&mut choice, &source)) {
                    Ok(warning) => {
                        if let Some(warning) = warning {
                            view.show_error(warning, cx);
                        }
                        view.choose_theme(choice, window, cx);
                    }
                    Err(error) => view.show_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export_theme(&mut self, theme: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (filename, bytes) = match design::export_theme(&design::selected(cx), theme) {
            Ok(export) => export,
            Err(error) => {
                self.show_error(error, cx);
                return;
            }
        };
        let directory = match &self.snapshot.screen {
            Screen::Workspace { folder, .. } => {
                super::browser_downloads::download_directory(folder)
            }
            _ => std::path::PathBuf::from("/"),
        };
        let pending = cx.prompt_for_new_path(&directory, Some(&filename));
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = match pending.await {
                Ok(Ok(Some(path))) => executor
                    .spawn(async move { design::write_theme_export(&path, &bytes) })
                    .await
                    .map_err(|error| error.to_string()),
                Ok(Err(error)) => Err(error.to_string()),
                Ok(Ok(None)) | Err(_) => return,
            };
            let _ = view.update_in(cx, |view, _, cx| {
                if let Err(error) = result {
                    view.show_error(format!("Export failed: {error}"), cx);
                }
            });
        })
        .detach();
    }

    /// The Appearance page: the theme catalog and the System mapping.
    pub(super) fn appearance_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let [grid_opacity, wallpaper_opacity] = self.opacity_rows(window, cx);
        let theme = cx.cate().app.clone();
        let choice = design::selected(cx);
        let system = choice.active == design::SYSTEM;
        let catalog = design::themes(&choice);
        let find = |id: &str| catalog.iter().find(|theme| theme.id == id);
        let system_orbs = orbs(
            find(&choice.system_light).map_or(theme.surface[1], |t| t.app.surface[1]),
            find(&choice.system_dark).map_or(theme.surface[1], |t| t.app.surface[1]),
            theme.border_strong,
        );
        let mut cards = vec![self.theme_card(
            ("theme-system".into(), "System".into()),
            system_orbs,
            system,
            |choice| choice.active = design::SYSTEM.into(),
            None,
            cx,
        )];
        for entry in catalog.iter().copied() {
            let id = entry.id.clone();
            let removable = design::is_custom(&choice, &entry.id);
            cards.push(self.theme_card(
                (
                    format!("theme-{}", entry.id).into(),
                    entry.name.clone().into(),
                ),
                orbs(
                    entry.app.surface[1],
                    entry.app.canvas_alt,
                    theme.border_strong,
                ),
                !system && choice.active == entry.id,
                move |choice| choice.active = id.clone(),
                Some((&entry.id, removable)),
                cx,
            ));
        }
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(ui_px(design::metrics::TEXT_MD))
                    .text_color(theme.text_primary)
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child("Theme")
                    .child(bind_button_action(
                        Button::new("appearance-import-theme")
                            .outline()
                            .small()
                            .border(crate::native_ui::design::HAIRLINE)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_size(ui_px(design::metrics::TEXT_XS))
                                    .child(design::icon(design::Glyph::ArrowUpFromLine).xsmall())
                                    .child("Import…"),
                            )
                            .accessibility_label("Import a theme from a JSON file"),
                        cx,
                        |view, window, cx| view.import_theme(window, cx),
                    )),
            )
            .child(
                div()
                    .id("theme-catalog")
                    .grid()
                    .grid_cols(theme_columns(self.window_width))
                    .gap_1p5()
                    .pb_3()
                    .children(cards),
            )
            .when(system, |page| {
                page.child(
                    div()
                        .text_size(ui_px(design::metrics::TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(
                            "Follows your OS appearance, switching between the two themes below.",
                        ),
                )
                .child(design::setting_row(
                    "Light appearance",
                    None,
                    self.system_theme_select("theme-system-light", false, &choice.system_light, cx),
                    cx,
                ))
                .child(design::setting_row(
                    "Dark appearance",
                    None,
                    self.system_theme_select("theme-system-dark", true, &choice.system_dark, cx),
                    cx,
                ))
            })
            .child(theme_guide_card(cx))
            .child(design::setting_row(
                "UI scale",
                Some("Zooms Cate's interface; doesn't affect browser-panel pages".into()),
                Self::ui_scale_select(choice.ui_scale, cx),
                cx,
            ))
            .child(self.wallpaper_setting(cx))
            .child(wallpaper_opacity)
            .child(design::setting_row(
                "Canvas grid",
                None,
                Self::canvas_grid_select(self.snapshot.canvas_grid_style, cx),
                cx,
            ))
            .child(grid_opacity)
            .into_any_element()
    }

    /// The grid's and the wallpaper's opacity, each as a slider row.
    fn opacity_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> [Div; 2] {
        let opacity = self.snapshot.canvas_opacity;
        let values = [opacity.grid, opacity.wallpaper];
        let sliders = self.opacity_sliders.get_or_insert_with(|| {
            let states = values.map(|value| {
                cx.new(|_| {
                    SliderState::new()
                        .min(0.0)
                        .max(100.0)
                        .step(5.0)
                        .default_value(f32::from(value))
                })
            });
            let changes = [0, 1].map(|which| {
                cx.subscribe(&states[which], move |view: &mut Self, _, event, cx| {
                    let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
                    let percent = value.end().round() as u8;
                    let mut opacity = view.snapshot.canvas_opacity;
                    if which == 0 {
                        opacity.grid = percent;
                    } else {
                        opacity.wallpaper = percent;
                    }
                    if opacity != view.snapshot.canvas_opacity {
                        view.request(Request::SetCanvasOpacity(opacity), cx);
                    }
                })
            });
            OpacitySliders {
                states,
                shown: values,
                _changes: changes,
            }
        });
        // Changed elsewhere, as by another window: the thumbs follow.
        if sliders.shown != values {
            sliders.shown = values;
            for (state, value) in sliders.states.iter().zip(values) {
                state.update(cx, |state, cx| {
                    state.set_value(f32::from(value), window, cx)
                });
            }
        }
        let states = sliders.states.clone();
        [("Grid opacity", 0), ("Wallpaper opacity", 1)].map(|(name, which)| {
            design::setting_row(
                name,
                None,
                design::slider(&states[which], name, format!("{}%", values[which]), cx),
                cx,
            )
        })
    }

    /// The General page: notifications as one choice, and Warn before quit.
    pub(super) fn general_page(&self, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity().downgrade();
        let quit = gpui_kit::Keystroke::parse(if cfg!(target_os = "macos") {
            "cmd-q"
        } else {
            "ctrl-q"
        })
        .expect("the key of Quit");
        div()
            .flex()
            .flex_col()
            .child(design::setting_row(
                "Notifications",
                Some("When an agent finishes or needs input.".into()),
                self.notification_select(cx),
                cx,
            ))
            .child(design::setting_row(
                "Warn before quit",
                Some(format!("Ask before quitting with {}", Kbd::format(&quit)).into()),
                Switch::new("general-warn-before-quit")
                    .checked(self.snapshot.warn_before_quit)
                    .accessibility_label("Warn before quit")
                    .on_click(move |_, _, cx| {
                        let _ = entity.update(cx, |view, cx| {
                            view.request(Request::ToggleWarnBeforeQuit, cx)
                        });
                    }),
                cx,
            ))
            .into_any_element()
    }

    fn notification_select(&self, cx: &Context<Self>) -> AnyElement {
        use cate_desktop::NotificationPreferenceChange as Change;

        let Some(settings) = self.snapshot.notification_settings else {
            return div()
                .text_color(cx.cate().app.text_muted)
                .child("Unavailable")
                .into_any_element();
        };
        let current = NotificationChoice::of(settings.enabled, settings.only_when_unfocused);
        let entity = cx.weak_entity();
        design::select(
            "notification-choice",
            "Notifications",
            current.label(),
            current,
            NotificationChoice::ALL
                .map(|choice| (choice, choice.label().into()))
                .into(),
            move |choice, _, cx| {
                let _ = entity.update(cx, |view, cx| {
                    let enabled = choice != NotificationChoice::Off;
                    view.request(
                        Request::ChangeNotificationPreference(Change::Enabled(enabled)),
                        cx,
                    );
                    if enabled {
                        let background = choice == NotificationChoice::Background;
                        view.request(
                            Request::ChangeNotificationPreference(Change::OnlyWhenUnfocused(
                                background,
                            )),
                            cx,
                        );
                    }
                });
            },
        )
        .into_any_element()
    }

    /// The Input page: links, the canvas's grid snapping, the terminal's
    /// Option key and the shortcuts.
    pub(super) fn input_page(&self, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity().downgrade();
        let terminal = super::terminal_settings::current(cx);
        div()
            .flex()
            .flex_col()
            .child(design::setting_row(
                "Open links",
                Some(
                    "Where a web link in a terminal or a markdown preview opens. Cmd/Ctrl+Shift+click in a terminal always uses the system browser."
                        .into(),
                ),
                Self::link_open_select(terminal.link_open_target, cx),
                cx,
            ))
            .child(design::setting_row(
                "Snap to grid",
                Some(
                    "Align panels to the grid while dragging and resizing. Hold Alt to bypass."
                        .into(),
                ),
                Switch::new("canvas-snap-to-grid")
                    .checked(self.snapshot.canvas_snapping)
                    .accessibility_label("Snap to grid")
                    .on_click(move |_, _, cx| {
                        let _ = entity.update(cx, |view, cx| {
                            view.request(Request::ToggleCanvasSnapping, cx)
                        });
                    }),
                cx,
            ))
            .child(Self::option_as_meta_row(terminal.option_is_meta, cx))
            .child(self.shortcuts_page(cx))
            .into_any_element()
    }

    fn canvas_grid_select(current: CanvasGridStyle, cx: &Context<Self>) -> AnyElement {
        let options = [
            CanvasGridStyle::Dots,
            CanvasGridStyle::Lines,
            CanvasGridStyle::None,
        ];
        let label = |style| match style {
            CanvasGridStyle::Dots => "Dots",
            CanvasGridStyle::Lines => "Grid lines",
            CanvasGridStyle::None => "None",
        };
        let entity = cx.weak_entity();
        design::select(
            "canvas-grid-style",
            "Canvas grid",
            label(current),
            current,
            options.map(|style| (style, label(style).into())).into(),
            move |style, _, cx| {
                let _ = entity.update(cx, |view, cx| {
                    view.request(Request::SetCanvasGridStyle(style), cx);
                });
            },
        )
        .into_any_element()
    }
}

/// The sliders of Settings › Appearance, with what they last showed.
pub(super) struct OpacitySliders {
    states: [Entity<SliderState>; 2],
    shown: [u8; 2],
    _changes: [Subscription; 2],
}

/// When an agent's news is shown outside the window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NotificationChoice {
    Off,
    Background,
    Always,
}

impl NotificationChoice {
    const ALL: [Self; 3] = [Self::Off, Self::Background, Self::Always];

    fn of(enabled: bool, only_when_unfocused: bool) -> Self {
        match (enabled, only_when_unfocused) {
            (false, _) => Self::Off,
            (true, true) => Self::Background,
            (true, false) => Self::Always,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Background => "When Cate is in the background",
            Self::Always => "Always",
        }
    }
}

/// The menu bar's items that have a shortcut, in menu order, with the key
/// the keymap shows for each (the last binding added wins, as in GPUI's
/// menus). Edit items share keys with text fields, which bind them too.
fn shortcuts(menus: Vec<Menu>, keymap: &Keymap) -> Vec<(SharedString, String)> {
    fn walk(items: Vec<MenuItem>, keymap: &Keymap, out: &mut Vec<(SharedString, String)>) {
        for item in items {
            match item {
                MenuItem::Action { name, action, .. } => {
                    let key = keymap
                        .bindings_for_action(action.as_ref())
                        .next_back()
                        .and_then(|binding| binding.keystrokes().first())
                        .map(|key| Kbd::format(key.as_keystroke()));
                    if let Some(key) = key
                        && !out.iter().any(|(shown, _)| *shown == name)
                    {
                        out.push((name, key));
                    }
                }
                MenuItem::Submenu(menu) => walk(menu.items, keymap, out),
                MenuItem::Separator | MenuItem::SystemMenu(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    for menu in menus {
        walk(menu.items, keymap, &mut out);
    }
    out
}

impl WorkspacesView {
    /// The Shortcuts page (legacy `ShortcutsPage`), folded behind "Show
    /// all" like legacy: each rebindable action records a new chord
    /// (Escape cancels), disables or resets it, and one recorded over
    /// another action's says so and offers to clear it there; the menu
    /// bar's other keys (system commands) are listed read-only after them.
    pub(super) fn shortcuts_page(&self, cx: &Context<Self>) -> AnyElement {
        use super::shortcuts::{REBINDABLE, bound_to, resolved};
        let theme = cx.cate().app.clone();
        let preferences = self.snapshot.shortcuts.clone().unwrap_or_default();
        let fixed: Vec<_> = shortcuts(super::app_menu::menus(), &cx.key_bindings().borrow())
            .into_iter()
            .filter(|(name, _)| !REBINDABLE.iter().any(|entry| entry.title == name.as_ref()))
            .collect();
        let query = self
            .settings_search
            .as_ref()
            .map(|search| search.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let searching = !query.is_empty();
        let matches = |title: &str| finds_shortcut(&query, title);
        let expanded = self.shortcuts_expanded || searching;
        let count = REBINDABLE.len() + fixed.len();
        let recording = self.recording_shortcut.as_ref().map(|(id, _)| *id);
        let row = |name: SharedString, control: AnyElement| {
            let line = div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(ui_px(design::metrics::TEXT_MD))
                        .text_color(theme.text_primary)
                        .child(name),
                )
                .child(control);
            div()
                .flex()
                .flex_col()
                .py_2()
                .border_b(crate::native_ui::design::HAIRLINE)
                .border_color(theme.border_subtle)
                .child(line)
        };
        let editable = REBINDABLE
            .iter()
            .filter(|entry| matches(entry.title))
            .map(|entry| {
                let id = entry.id;
                let chord = resolved(entry, &preferences);
                let key = chord
                    .as_deref()
                    .and_then(|chord| {
                        gpui_kit::Keystroke::parse_with_os(chord, gpui_kit::OperatingSystem::Mac)
                            .ok()
                    })
                    .map_or_else(|| "None".to_owned(), |key| Kbd::format(&key));
                let label = if recording == Some(id) {
                    "Press keys…".to_owned()
                } else {
                    key.clone()
                };
                let record = bind_button_action(
                    design::button(SharedString::from(format!("shortcut-record-{id}")), label)
                        .selected(recording == Some(id))
                        .min_w(ui_px(80.0)),
                    cx,
                    move |view, _, cx| view.toggle_shortcut_recording(id, cx),
                );
                let disable = bind_button_action(
                    design::icon_button(
                        SharedString::from(format!("shortcut-disable-{id}")),
                        design::Glyph::Close,
                        "Disable shortcut",
                    )
                    .disabled(chord.is_none()),
                    cx,
                    move |view, _, cx| {
                        view.edit_shortcuts(cx, |preferences| {
                            super::shortcuts::clear(preferences, id)
                        })
                    },
                );
                let reset = bind_button_action(
                    design::icon_button(
                        SharedString::from(format!("shortcut-reset-{id}")),
                        design::Glyph::RotateCw,
                        "Reset to default",
                    ),
                    cx,
                    move |view, _, cx| {
                        view.edit_shortcuts(cx, |preferences| {
                            preferences.custom.remove(id);
                        })
                    },
                );
                row(
                    entry.title.into(),
                    div()
                        .id(SharedString::from(format!("shortcut-{}", entry.title)))
                        .role(Role::Group)
                        .aria_label(SharedString::from(format!(
                            "{} shortcut {key}",
                            entry.title
                        )))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(record)
                        .child(disable)
                        .child(reset)
                        .into_any_element(),
                )
                .children(
                    self.shortcut_conflict
                        .as_ref()
                        .filter(|(recorded, _)| *recorded == id)
                        .and_then(|(_, others)| {
                            // One that was changed since no longer counts.
                            let mut others: Vec<_> = others.clone();
                            let bound = bound_to(&preferences, id);
                            others.retain(|other| bound.contains(other));
                            (!others.is_empty()).then(|| Self::shortcut_conflict_row(others, cx))
                        }),
                )
            })
            .collect::<Vec<_>>();
        let fixed = fixed
            .into_iter()
            .filter(|(name, _)| matches(name))
            .map(|(name, key)| {
                row(
                    name.clone(),
                    div()
                        .id(SharedString::from(format!("shortcut-{name}")))
                        .role(Role::Group)
                        .aria_label(SharedString::from(format!("{name} shortcut {key}")))
                        .child(design::kbd(key, cx))
                        .into_any_element(),
                )
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .when(!searching, |page| {
                page.child(bind_button_action(
                    Button::new("shortcuts-show-all")
                        .ghost()
                        .small()
                        .w_full()
                        .label(if expanded {
                            "Hide shortcuts".to_owned()
                        } else {
                            format!("Show all {count} shortcuts")
                        })
                        .child(div().flex_1())
                        .icon(design::icon(if expanded {
                            design::Glyph::ChevronDown
                        } else {
                            design::Glyph::ChevronRight
                        })),
                    cx,
                    |view, _, cx| {
                        view.shortcuts_expanded = !view.shortcuts_expanded;
                        cx.notify();
                    },
                ))
            })
            .when(expanded, |page| page.children(editable).children(fixed))
            .into_any_element()
    }

    /// "Also bound to …" under a recorded chord (legacy), with the button
    /// that takes it from the others.
    fn shortcut_conflict_row(others: Vec<&'static str>, cx: &Context<Self>) -> AnyElement {
        let notice = super::shortcuts::also_bound(&others);
        let clear = if others.len() == 1 {
            "Clear there"
        } else {
            "Clear those"
        };
        div()
            .id("shortcut-conflict")
            .role(Role::Alert)
            .aria_label(notice.clone())
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .pt_1()
            .text_size(ui_px(design::metrics::TEXT_XS))
            .text_color(cx.theme().warning)
            .child(notice)
            .child(bind_button_action(
                design::button("shortcut-conflict-clear", clear),
                cx,
                move |view, _, cx| {
                    view.shortcut_conflict = None;
                    view.edit_shortcuts(cx, |preferences| {
                        for id in &others {
                            super::shortcuts::clear(preferences, id);
                        }
                    });
                },
            ))
            .into_any_element()
    }

    /// Starts recording a chord for `id`, or stops when it is recording:
    /// the next key with Command, Control or Option becomes its shortcut,
    /// Escape cancels, and no key reaches anything else meanwhile.
    fn toggle_shortcut_recording(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self
            .recording_shortcut
            .take()
            .is_some_and(|(recording, _)| recording == id)
        {
            cx.notify();
            return;
        }
        let view = cx.entity().downgrade();
        let intercept = cx.intercept_keystrokes(move |event, _, cx| {
            let keystroke = event.keystroke.clone();
            cx.stop_propagation();
            let _ = view.update(cx, |view, cx| view.recorded_keystroke(keystroke, cx));
        });
        self.recording_shortcut = Some((id, intercept));
        cx.notify();
    }

    fn recorded_keystroke(&mut self, keystroke: gpui_kit::Keystroke, cx: &mut Context<Self>) {
        let Some((id, _)) = &self.recording_shortcut else {
            return;
        };
        let id = *id;
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            self.recording_shortcut = None;
            cx.notify();
            return;
        }
        if !super::shortcuts::recordable(&keystroke) {
            return;
        }
        self.recording_shortcut = None;
        let shortcut = super::shortcuts::stored(&keystroke);
        let mut others = Vec::new();
        self.edit_shortcuts(cx, |preferences| {
            super::shortcuts::set(preferences, id, shortcut);
            others = super::shortcuts::bound_to(preferences, id);
        });
        self.shortcut_conflict = (!others.is_empty()).then_some((id, others));
    }

    /// Saves an edit of this device's overrides; the keymap follows once
    /// they are stored.
    fn edit_shortcuts(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut cate_desktop::ShortcutPreferences),
    ) {
        let mut preferences = self.snapshot.shortcuts.clone().unwrap_or_default();
        edit(&mut preferences);
        self.request(Request::SaveShortcuts(preferences), cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::app_menu::{Minimize, Quit};
    use gpui_kit::KeyBinding;

    #[test]
    fn a_search_shows_the_shortcuts_it_names_or_all_of_a_matching_page() {
        assert!(finds_shortcut("", "Rename Panel"));
        assert!(finds_shortcut("rename", "Rename Panel"));
        assert!(!finds_shortcut("rename", "Zoom In"));
        assert!(finds_shortcut("shortcut", "Zoom In"));
        assert!(finds_shortcut("hotkeys", "Zoom In"));
    }

    #[test]
    fn shortcuts_list_menu_items_with_their_last_bound_key() {
        let keymap = Keymap::new(vec![
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("alt-cmd-m", Minimize, None),
        ]);
        let rows = shortcuts(crate::native_ui::app_menu::menus(), &keymap);
        assert_eq!(
            rows,
            [
                (SharedString::from("Quit Cate"), "⌘Q".to_owned()),
                (SharedString::from("Minimize"), "⌥⌘M".to_owned()),
            ]
        );
        assert!(shortcuts(Vec::new(), &keymap).is_empty());
    }
}

#[cfg(test)]
#[path = "settings_pages/phase2_shortcut_registry.rs"]
mod phase2_shortcut_registry;

#[cfg(test)]
mod theme_grid_tests {
    use super::theme_columns;

    #[test]
    fn theme_cards_fill_more_columns_in_a_wider_window() {
        assert_eq!(theme_columns(700.0), 2);
        assert_eq!(theme_columns(1000.0), 3);
        assert_eq!(theme_columns(1440.0), 4);
    }
}
