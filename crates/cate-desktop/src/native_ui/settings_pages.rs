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
    AnyElement, AsKeystroke, Context, Div, Hsla, IntoElement, Keymap, Menu, MenuItem,
    ParentElement, PathPromptOptions, Role, SharedString, Styled, Window,
    component::{
        ActiveTheme, Disableable, Selectable, Sizable,
        button::{Button, ButtonVariants},
        kbd::Kbd,
        menu::{DropdownMenu, PopupMenuItem},
        switch::Switch,
    },
    div,
    prelude::*,
    px,
};

/// How to write a Cate theme (Electron `SKILL_GUIDE_URL`).
const THEME_GUIDE_URL: &str =
    "https://github.com/0-AI-UG/cate/blob/main/skills/cate-theme/SKILL.md";

/// Two overlapping swatches standing for a theme (legacy `OrbPair`).
fn orbs(first: Hsla, second: Hsla, border: Hsla) -> Div {
    let orb = |color: Hsla| {
        div()
            .size(ui_px(16.0))
            .rounded_full()
            .border_1()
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

/// Whether the settings search `query` (lowercase) shows the row `title` of
/// the Shortcuts page. A search for the page itself shows every row (legacy).
fn finds_shortcut(query: &str, title: &str) -> bool {
    let page = SettingsPage::Shortcuts;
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
        let card = bind_button_action(
            Button::new(id.clone())
                .outline()
                .small()
                .w_full()
                .selected(active)
                .accessibility_label(format!("Theme {name}"))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(swatches)
                        .child(div().min_w_0().truncate().child(name)),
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
                design::Glyph::Share,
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
        let current = current.to_owned();
        Button::new(id)
            .outline()
            .small()
            .label(name)
            .icon(design::icon(design::Glyph::ChevronDown))
            .dropdown_menu(move |mut menu, _, _| {
                for theme in &themes {
                    let entity = entity.clone();
                    let id = theme.id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(theme.name.clone())
                            .checked(theme.id == current)
                            .on_click(move |_, window, cx| {
                                let id = id.clone();
                                let _ = entity.update(cx, |view, cx| {
                                    let mut choice = design::selected(cx);
                                    if dark {
                                        choice.system_dark = id;
                                    } else {
                                        choice.system_light = id;
                                    }
                                    view.choose_theme(choice, window, cx);
                                });
                            }),
                    );
                }
                menu.max_h(px(360.0)).scrollable(true)
            })
            .into_any_element()
    }

    /// The zoom of this device's interface (legacy `uiScale`).
    fn ui_scale_select(current: f64, cx: &Context<Self>) -> AnyElement {
        const CHOICES: [f64; 8] = [0.8, 0.9, 1.0, 1.1, 1.2, 1.3, 1.4, 1.5];
        let percent = |scale: f64| format!("{}%", (scale * 100.0).round());
        let entity = cx.entity().downgrade();
        Button::new("appearance-ui-scale")
            .outline()
            .small()
            .label(percent(current))
            .accessibility_label("UI scale")
            .icon(design::icon(design::Glyph::ChevronDown))
            .dropdown_menu(move |mut menu, _, _| {
                for scale in CHOICES {
                    let entity = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(percent(scale))
                            .checked((scale - current).abs() < f64::EPSILON)
                            .on_click(move |_, window, cx| {
                                let _ = entity.update(cx, |view, cx| {
                                    let mut choice = design::selected(cx);
                                    choice.ui_scale = scale;
                                    view.choose_theme(choice, window, cx);
                                });
                            }),
                    );
                }
                menu
            })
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
    pub(super) fn appearance_page(&self, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity().downgrade();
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
                    .child("Theme")
                    .child(bind_button_action(
                        Button::new("appearance-import-theme")
                            .outline()
                            .small()
                            .label("Import…")
                            .accessibility_label("Import a theme from a JSON file"),
                        cx,
                        |view, window, cx| view.import_theme(window, cx),
                    )),
            )
            .child(
                div()
                    .id("theme-catalog")
                    .grid()
                    .grid_cols(3)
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
            .child(
                Button::new("appearance-create-theme")
                    .outline()
                    .w_full()
                    .mb_3()
                    .justify_start()
                    .icon(design::icon(design::Glyph::Sparkles))
                    .label("Create your own theme")
                    .on_click(|_, _, cx| cx.open_url(THEME_GUIDE_URL)),
            )
            .child(design::setting_row(
                "UI scale",
                Some("Zooms Cate's interface; doesn't affect browser-panel pages".into()),
                Self::ui_scale_select(choice.ui_scale, cx),
                cx,
            ))
            .child(design::setting_row(
                "Tint panels with worktree color",
                Some(
                    "With two or more worktrees, tint each terminal (and any panel that can switch worktrees) with its worktree's color. The worktree menu previews it too."
                        .into(),
                ),
                Switch::new("appearance-worktree-tint")
                    .checked(self.snapshot.worktree_tint)
                    .accessibility_label("Tint panels with worktree color")
                    .on_click(move |_, _, cx| {
                        let _ = entity.update(cx, |view, cx| {
                            view.request(Request::ToggleWorktreeTint, cx)
                        });
                    }),
                cx,
            ))
            .into_any_element()
    }

    /// The General page (legacy desktop `GeneralPage`): Warn before quit.
    pub(super) fn general_page(&self, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity().downgrade();
        design::setting_row(
            "Warn before quit",
            Some("Ask before quitting with Cmd+Q".into()),
            Switch::new("general-warn-before-quit")
                .checked(self.snapshot.warn_before_quit)
                .accessibility_label("Warn before quit")
                .on_click(move |_, _, cx| {
                    let _ = entity.update(cx, |view, cx| {
                        view.request(Request::ToggleWarnBeforeQuit, cx)
                    });
                }),
            cx,
        )
        .into_any_element()
    }

    /// The Updates page (legacy desktop `UpdatesPage`). Its "Disable GPU
    /// rasterization" switches off Chromium's rasterizer, which Cate no
    /// longer has.
    pub(super) fn updates_page(&self, cx: &Context<Self>) -> AnyElement {
        let offered = self
            .app_update
            .as_ref()
            .is_some_and(|update| update.beta_feed);
        let entity = cx.entity().downgrade();
        let detail = if offered {
            "Get early access to less stable pre-release builds. Turning this off keeps any beta you've installed until stable catches up."
        } else {
            "This installation has no beta feed. Download the latest version of Cate to update."
        };
        design::setting_row(
            "Receive beta builds",
            Some(detail.into()),
            Switch::new("updates-receive-beta")
                .checked(self.snapshot.beta_updates)
                .disabled(!offered)
                .accessibility_label("Receive beta builds")
                .on_click(move |_, _, cx| {
                    let _ =
                        entity.update(cx, |view, cx| view.request(Request::ToggleBetaUpdates, cx));
                }),
            cx,
        )
        .into_any_element()
    }

    /// The Canvas page: this device's canvas preferences.
    pub(super) fn canvas_page(&self, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity().downgrade();
        let picker = entity.clone();
        let snapping = design::setting_row(
            "Snap to grid",
            Some(
                "Align panels to the grid while dragging and resizing. Hold Alt to bypass.".into(),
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
        );
        let placement = design::setting_row(
            "Recommend where new panels go",
            Some(
                "On Cmd+T or a toolbar click, show numbered spots to pick from. Off places panels automatically."
                    .into(),
            ),
            Switch::new("canvas-placement-picker")
                .checked(self.snapshot.canvas_placement_picker)
                .accessibility_label("Recommend where new panels go")
                .on_click(move |_, _, cx| {
                    let _ = picker.update(cx, |view, cx| {
                        view.request(Request::ToggleCanvasPlacementPicker, cx)
                    });
                }),
            cx,
        );
        div()
            .flex()
            .flex_col()
            .child(snapping)
            .child(placement)
            .child(design::setting_row(
                "Grid style",
                None,
                Self::canvas_grid_select(self.snapshot.canvas_grid_style, cx),
                cx,
            ))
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
        Button::new("canvas-grid-style")
            .outline()
            .small()
            .label(label(current))
            .accessibility_label("Grid style")
            .icon(design::icon(design::Glyph::ChevronDown))
            .dropdown_menu(move |mut menu, _, _| {
                for style in options {
                    let entity = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label(style))
                            .checked(style == current)
                            .on_click(move |_, _, cx| {
                                let _ = entity.update(cx, |view, cx| {
                                    view.request(Request::SetCanvasGridStyle(style), cx);
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    /// The Notifications page: this device's notification preferences.
    pub(super) fn notifications_page(&self, cx: &Context<Self>) -> AnyElement {
        use cate_desktop::NotificationPreferenceChange as Change;

        let Some(settings) = self.snapshot.notification_settings else {
            return div()
                .py_3()
                .text_color(cx.cate().app.text_muted)
                .child("Notification preferences are unavailable.")
                .into_any_element();
        };
        let switch =
            |id: &'static str, label: &'static str, checked: bool, change: fn(bool) -> Change| {
                let entity = cx.entity().downgrade();
                Switch::new(id)
                    .checked(checked)
                    // Nothing to narrow while notifications are off.
                    .disabled(id == "notification-focus" && !settings.enabled)
                    .accessibility_label(label)
                    .on_click(move |checked, _, cx| {
                        let checked = *checked;
                        let _ = entity.update(cx, |view, cx| {
                            view.request(Request::ChangeNotificationPreference(change(checked)), cx)
                        });
                    })
            };
        div()
            .child(design::setting_row(
                "Notifications",
                Some("Show agent and workspace notifications.".into()),
                switch(
                    "notification-enabled",
                    "Notifications",
                    settings.enabled,
                    Change::Enabled,
                ),
                cx,
            ))
            .child(design::setting_row(
                "Only when unfocused",
                Some("Notify only while Cate is in the background.".into()),
                switch(
                    "notification-focus",
                    "Notify only when unfocused",
                    settings.only_when_unfocused,
                    Change::OnlyWhenUnfocused,
                ),
                cx,
            ))
            .into_any_element()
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
    /// The Browser page (legacy device `BrowserPage`): where links open.
    pub(super) fn browser_page(&self, cx: &Context<Self>) -> AnyElement {
        let preferences = super::terminal_settings::current(cx);
        design::setting_row(
            "Open links",
            Some(
                "Where a web link opens when you ⌘-click it in a terminal. ⇧⌘-click always uses the system browser."
                    .into(),
            ),
            Self::link_open_select(preferences.link_open_target, cx),
            cx,
        )
        .into_any_element()
    }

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
                .border_b_1()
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
