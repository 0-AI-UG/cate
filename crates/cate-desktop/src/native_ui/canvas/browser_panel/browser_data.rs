//! The Browser panel's own entries to the workspace's browser data, as the
//! legacy panel: the star, the Downloads popover, the History tab and the
//! Passwords tab.

use super::{
    AddressEdit, BrowserAddresses, WorkspaceCanvas,
    passwords::{self, PasswordsForm},
};
use crate::native_ui::{
    browser_downloads::{
        AfterSave, DownloadAction, LocalDownload, download_directory, format_bytes,
    },
    browser_favicons::thumbnail,
    browser_session::{BrowserBookmarkTarget, BrowserData},
    browser_tabs,
    browser_tabs::bar_button,
    design::{ActiveCateTheme, Glyph, Palette, Tipped, icon, icon_button, metrics, ui_px},
    saved_passwords::{SavedPasswordsIntent, SavedPasswordsScreen},
    worker::{BrowserIntent, Request},
};
use cate_client::HistoryChange;
use cate_model::{BrowserPanelState, BrowserTabOperation, PanelId};
use cate_protocol::{
    browser_data_rpc::{BrowserDownload, BrowserUrl},
    browser_host::PageDownloadState,
};
use gpui_kit::{
    AnyElement, AnyWindowHandle, BoxShadow, Context, Div, Entity, IntoElement, MouseButton,
    PromptLevel, RenderImage, Role, Window,
    base::{Disableable, Selectable, StyledExt},
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    div, point,
    prelude::*,
    px,
};
use std::{path::PathBuf, sync::Arc};

pub(in crate::native_ui) const BROWSER_HISTORY_URL: &str = "chrome://history/";
pub(in crate::native_ui) const BROWSER_PASSWORDS_URL: &str = "chrome://password-manager/passwords";
const CLEAR_HISTORY: &str = "Clear all browsing history in this workspace?";

/// Per-canvas Browser chrome state.
#[derive(Default)]
pub(in crate::native_ui) struct BrowserChrome {
    pub(in crate::native_ui) addresses: BrowserAddresses,
    pub(super) data: Arc<BrowserData>,
    passwords: Arc<SavedPasswordsScreen>,
    pub(in crate::native_ui) password_form: PasswordsForm,
    /// What this canvas last asked the worker for.
    history_query: Option<String>,
    passwords_open: bool,
    /// The latest finished download save this canvas already acted on.
    handled_save: Option<u64>,
    /// In which panel, and in which window when a person opened it.
    downloads_open: Option<(Option<AnyWindowHandle>, PanelId)>,
    /// The Browser the user just opened, went back to or added a tab to.
    pub(in crate::native_ui::canvas) open_focus: Option<PanelId>,
}

impl BrowserChrome {
    fn shows_downloads(&self, window: &Window, panel: &PanelId) -> bool {
        self.downloads_open.as_ref().is_some_and(|(shown, of)| {
            of == panel && shown.is_none_or(|shown| shown == window.window_handle())
        })
    }
}

/// What a row says about its file, with how far it is.
fn download_text(
    name: &str,
    status: String,
    progress: Option<(u64, u64)>,
    palette: &Palette,
) -> Vec<Div> {
    let bar = progress.map(|(received, total)| {
        let fraction = if total == 0 {
            0.0
        } else {
            (received as f32 / total as f32).min(1.0)
        };
        div()
            .mt_1p5()
            .h(px(4.0))
            .rounded_full()
            .bg(palette.surface[4])
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .bg(palette.agent)
                    .w(gpui_kit::relative(fraction)),
            )
    });
    [
        div()
            .truncate()
            .text_size(px(metrics::TEXT_MD))
            .text_color(palette.text_primary)
            .child(name.to_owned()),
        div()
            .mt_0p5()
            .text_size(px(metrics::TEXT_XS))
            .text_color(palette.text_muted)
            .child(status),
    ]
    .into_iter()
    .chain(bar)
    .collect()
}

/// Legacy `POPOVER_SURFACE`'s shadow.
pub(super) fn popover_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui_kit::hsla(0.0, 0.0, 0.0, 0.8),
        offset: point(px(0.0), px(12.0)),
        blur_radius: px(32.0),
        spread_radius: px(-12.0),
        inset: false,
    }]
}

/// A file a page saves on this device. Only a person opens it.
fn local_download_row(local: &LocalDownload, cx: &Context<WorkspaceCanvas>) -> Div {
    let palette = &cx.cate().app;
    let hover = palette.hover;
    let (key, file) = (local.key, &local.download);
    let id = format!("{}-{}", key.0, key.1);
    let path = PathBuf::from(&file.path);
    let completed = file.state == PageDownloadState::Completed;
    let (glyph, color) = match file.state {
        PageDownloadState::Completed => (Glyph::CircleCheck, palette.agent),
        PageDownloadState::Interrupted => (Glyph::CircleAlert, palette.git_deleted),
        _ => (Glyph::ArrowDown, palette.text_secondary),
    };
    let progress = (local.is_active() && file.total > 0).then_some((file.received, file.total));
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded(px(metrics::RADIUS))
        .hover(move |row| row.bg(hover))
        .child(icon(glyph).size(px(18.0)).text_color(color))
        .child(
            div()
                .id(format!("local-download-{id}"))
                .flex_1()
                .min_w_0()
                .role(Role::Button)
                .aria_label(format!("{}, {}", file.filename, local.status()))
                .when(completed, |row| {
                    let path = path.clone();
                    row.cursor_pointer()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.open_with_system(&path);
                        }))
                })
                .children(download_text(
                    &file.filename,
                    local.status(),
                    progress,
                    palette,
                )),
        )
        .when(local.is_active(), |row| {
            row.child(
                icon_button(
                    format!("local-download-cancel-{id}"),
                    Glyph::Close,
                    format!("Cancel {}", file.filename),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.browser_intent(BrowserIntent::Download(DownloadAction::CancelLocal(key)));
                })),
            )
        })
        .when(completed, |row| {
            row.child(
                icon_button(
                    format!("local-download-show-{id}"),
                    Glyph::FolderOpen,
                    format!("Show {} in folder", file.filename),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.reveal_path(&path);
                })),
            )
        })
}

impl WorkspaceCanvas {
    pub(in crate::native_ui) fn update_browser_data(
        &mut self,
        data: &Arc<BrowserData>,
        passwords: &Arc<SavedPasswordsScreen>,
        cx: &mut Context<Self>,
    ) {
        let chrome = &mut self.browser_chrome;
        if Arc::ptr_eq(&chrome.data, data) && Arc::ptr_eq(&chrome.passwords, passwords) {
            return;
        }
        let finished = data.downloads.finished();
        let latest = finished.map_or(0, |save| save.sequence);
        // A canvas opened after a save never replays it.
        match chrome.handled_save {
            Some(handled) if latest > handled => {
                if let Some(save) = finished {
                    match save.then {
                        AfterSave::Open => cx.open_with_system(&save.path),
                        AfterSave::Reveal => cx.reveal_path(&save.path),
                    }
                }
            }
            _ => {}
        }
        chrome.handled_save = Some(latest);
        if data.downloads.is_empty() {
            chrome.downloads_open = None;
        }
        // A file a page begins to save shows itself, as in the Electron app.
        if let Some(new) = data.downloads.local().last()
            && let Some(panel) = &new.panel
            && chrome
                .data
                .downloads
                .local()
                .last()
                .is_none_or(|known| known.key < new.key)
        {
            chrome.downloads_open = Some((None, panel.clone()));
        }
        chrome.data = Arc::clone(data);
        chrome.passwords = Arc::clone(passwords);
        cx.notify();
    }

    /// Asks for the History query and the saved passwords while a Browser tab
    /// shows them.
    pub(super) fn publish_browser_pages(&mut self, cx: &Context<Self>) {
        let mut history = None;
        let mut passwords = false;
        for edit in &self.browser_chrome.addresses.0 {
            if let Some(search) = &edit.history_search {
                history.get_or_insert_with(|| search.read(cx).value().trim().to_owned());
            }
            passwords |= edit.url == BROWSER_PASSWORDS_URL;
        }
        let chrome = &mut self.browser_chrome;
        if chrome.history_query != history {
            chrome.history_query.clone_from(&history);
            self.browser_intent(BrowserIntent::ShowHistory(history));
        }
        let chrome = &mut self.browser_chrome;
        if !passwords {
            // A typed password does not outlive the page it was typed on.
            chrome.password_form = PasswordsForm::default();
        }
        if chrome.passwords_open != passwords {
            chrome.passwords_open = passwords;
            let _ = self.requests.try_send(Request::SavedPasswords {
                folder: self.folder.clone(),
                intent: SavedPasswordsIntent::SetOpen(passwords),
            });
        }
    }

    pub(super) fn new_history_search(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search history"));
        cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        input
    }

    fn browser_intent(&self, intent: BrowserIntent) {
        let _ = self.requests.try_send(Request::Browser {
            folder: self.folder.clone(),
            intent,
        });
    }

    /// Opens `url` in the panel's displayed tab.
    pub(super) fn navigate_displayed_tab(&mut self, panel: &PanelId, url: &str) {
        let Some(state) = self.browser_state(panel) else {
            return;
        };
        let Some(tab) =
            browser_tabs::displayed_tab(&state, self.browser_selection.get(panel).copied())
        else {
            return;
        };
        let Some(url) = browser_tabs::web_url(url) else {
            return;
        };
        let operation = BrowserTabOperation::Navigate {
            tab: tab.id,
            expected_navigation: tab.navigation,
            url: url.into(),
        };
        self.edit_browser(panel.clone(), operation);
    }

    pub(super) fn bookmark_target(
        &self,
        panel: &PanelId,
        state: &BrowserPanelState,
    ) -> Option<BrowserBookmarkTarget> {
        let tab = browser_tabs::displayed_tab(state, self.browser_selection.get(panel).copied())?;
        browser_tabs::web_url(&tab.url)?;
        Some(BrowserBookmarkTarget {
            epoch: self.editable_epoch()?.clone(),
            panel: panel.clone(),
            tab: tab.id,
            navigation: tab.navigation,
            url: tab.url.clone(),
        })
    }

    /// The toolbar's Downloads button and star, left of the menu.
    pub(super) fn browser_toolbar_actions(
        &self,
        panel: &PanelId,
        state: &BrowserPanelState,
        compact: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        let downloads = &self.browser_chrome.data.downloads;
        if !downloads.is_empty() {
            let open = self.browser_chrome.shows_downloads(window, panel);
            let target = panel.clone();
            actions.push(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        bar_button(
                            Button::new(format!("browser-downloads-{}", panel.as_str())),
                            compact,
                            cx,
                        )
                        .icon(Icon::default().path("icons/arrow-down.svg"))
                        .tip("Downloads")
                        .accessibility_label("Downloads")
                        .selected(open)
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                cx.stop_propagation();
                                let chrome = &mut view.browser_chrome;
                                chrome.downloads_open = if chrome.shows_downloads(window, &target) {
                                    None
                                } else {
                                    Some((Some(window.window_handle()), target.clone()))
                                };
                                cx.notify();
                            },
                        )),
                    )
                    .when(downloads.is_busy(), |button| {
                        button.child(
                            div()
                                .absolute()
                                .top(px(3.0))
                                .right(px(3.0))
                                .size(px(6.0))
                                .rounded_full()
                                .bg(cx.cate().app.agent),
                        )
                    })
                    .into_any_element(),
            );
        }
        if let Some(target) = self.bookmark_target(panel, state) {
            let bookmarked = self.browser_chrome.data.bookmarked(&target.url);
            let label = if bookmarked {
                "Remove bookmark"
            } else {
                "Bookmark this page"
            };
            actions.push(
                Button::new(format!("browser-bookmark-{}", panel.as_str()))
                    .ghost()
                    .small()
                    .icon(Icon::default().path(if bookmarked {
                        "icons/star-fill.svg"
                    } else {
                        "icons/star.svg"
                    }))
                    .tip(label)
                    .accessibility_label(label)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        let current = view
                            .browser_state(&target.panel)
                            .and_then(|state| view.bookmark_target(&target.panel, &state));
                        if window.is_window_active() && current.as_ref() == Some(&target) {
                            view.browser_intent(BrowserIntent::ToggleBookmark(target.clone()));
                        }
                    }))
                    .into_any_element(),
            );
        }
        actions
    }

    pub(super) fn render_downloads_popover(
        &self,
        panel: &PanelId,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.browser_chrome.shows_downloads(window, panel) {
            return None;
        }
        let downloads = &self.browser_chrome.data.downloads;
        let palette = &cx.cate().app;
        let hover = palette.hover;
        let local = downloads
            .local()
            .iter()
            .rev()
            .map(|download| local_download_row(download, cx));
        let rows = downloads.others().enumerate().map(|(index, record)| {
            let saving = downloads.saving(record);
            let saved = downloads.saved(record).cloned();
            let status = match saving {
                Some((_, Some((received, total)))) => {
                    format!("{} of {}", format_bytes(received), format_bytes(total))
                }
                Some((_, None)) => format!("0 B of {}", format_bytes(record.length)),
                None => format_bytes(record.length),
            };
            let open_record = record.clone();
            let open_saved = saved.clone();
            let reveal_record = record.clone();
            let progress = saving.and_then(|(_, progress)| progress);
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded(px(metrics::RADIUS))
                .hover(move |row| row.bg(hover))
                .child(
                    icon(if saved.is_some() {
                        Glyph::CircleCheck
                    } else {
                        Glyph::ArrowDown
                    })
                    .size(ui_px(20.0))
                    .text_color(if saved.is_some() {
                        palette.agent
                    } else {
                        palette.text_secondary
                    }),
                )
                .child(
                    div()
                        .id(("browser-download-open", index))
                        .role(Role::Button)
                        .aria_label(record.filename.clone())
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            match &open_saved {
                                Some(path) => cx.open_with_system(path),
                                None => {
                                    view.save_download(open_record.clone(), AfterSave::Open, cx)
                                }
                            }
                        }))
                        .children(download_text(&record.filename, status, progress, palette)),
                )
                .map(|row| match saving {
                    Some((sequence, _)) => row.child(
                        icon_button(
                            ("browser-download-cancel", index),
                            Glyph::Close,
                            format!("Cancel {}", record.filename),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.browser_intent(BrowserIntent::Download(DownloadAction::Cancel(
                                sequence,
                            )));
                        })),
                    ),
                    None => row.child(
                        icon_button(
                            ("browser-download-show", index),
                            Glyph::FolderOpen,
                            format!("Show {} in folder", record.filename),
                        )
                        .disabled(downloads.is_saving())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            match &saved {
                                Some(path) => cx.reveal_path(path),
                                None => {
                                    view.save_download(reveal_record.clone(), AfterSave::Reveal, cx)
                                }
                            }
                        })),
                    ),
                })
        });
        Some(
            div()
                .id("browser-downloads-popover")
                .role(Role::Group)
                .aria_label("Downloads")
                .absolute()
                .top(ui_px(metrics::HEADER_HEIGHT * 2.0))
                .right_2()
                .w(ui_px(320.0))
                .occlude()
                .rounded(ui_px(8.0))
                .border(crate::native_ui::design::HAIRLINE)
                .border_color(crate::native_ui::design::dialog_border())
                .shadow(popover_shadow())
                .bg(palette.surface[1])
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    if view.browser_chrome.downloads_open.take().is_some() {
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(ui_px(32.0))
                        .px_3()
                        .border_b(crate::native_ui::design::HAIRLINE)
                        .border_color(palette.border_subtle)
                        .child(
                            div()
                                .flex_1()
                                .text_size(ui_px(13.0))
                                .font_medium()
                                .text_color(palette.text_primary)
                                .child("Downloads"),
                        )
                        .child(
                            icon_button("browser-downloads-close", Glyph::Close, "Close downloads")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.browser_chrome.downloads_open = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("browser-downloads-rows")
                        .max_h(ui_px(320.0))
                        .overflow_y_scroll()
                        .p_1()
                        .children(local)
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    /// Saves a workspace download on this client, then opens or reveals it.
    fn save_download(&mut self, record: BrowserDownload, then: AfterSave, cx: &mut Context<Self>) {
        if !self.browser_chrome.data.downloads.can_save(&record) {
            return;
        }
        let picker =
            cx.prompt_for_new_path(&download_directory(&self.folder), Some(&record.filename));
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(destination))) = picker.await else {
                return;
            };
            let _ = view.update(cx, |view, _| {
                view.browser_intent(BrowserIntent::Download(DownloadAction::Save {
                    record: Box::new(record),
                    destination,
                    then,
                }));
            });
        })
        .detach();
    }

    pub(super) fn render_history_page(&self, edit: &AddressEdit, cx: &Context<Self>) -> AnyElement {
        let palette = &cx.cate().app;
        let data = &self.browser_chrome.data;
        let favicons = self.browser_favicons.read(cx);
        let writable = self.editable_epoch().is_some();
        let panel = edit.panel.clone();
        let rows = data
            .history
            .as_deref()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let empty = if rows.is_empty() {
            Some(if data.history_filtered {
                "No matching history"
            } else {
                "No browsing history"
            })
        } else {
            None
        };
        let list = rows.iter().enumerate().map(|(index, entry)| {
            let title = if entry.title.is_empty() {
                entry.url.clone()
            } else {
                entry.title.clone()
            };
            let visited = jiff::Timestamp::from_millisecond(entry.last_visited as i64)
                .ok()
                .map(|time| {
                    time.to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%b %-d, %Y, %-I:%M %p")
                        .to_string()
                })
                .unwrap_or_default();
            let (open_panel, url) = (panel.clone(), entry.url.clone());
            let remove = entry.url.clone();
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .border_b(crate::native_ui::design::HAIRLINE)
                .border_color(palette.border_subtle)
                .child(site_icon(favicons.site(&entry.url), cx))
                .child(
                    div()
                        .id(("browser-history-entry", index))
                        .role(Role::Button)
                        .aria_label(title.clone())
                        .aria_value(entry.url.clone())
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.navigate_displayed_tab(&open_panel, &url);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(metrics::TEXT_MD))
                                .font_medium()
                                .text_color(palette.text_primary)
                                .child(title.clone()),
                        )
                        .child(
                            div()
                                .mt_0p5()
                                .flex()
                                .gap_2()
                                .text_size(px(metrics::TEXT_XS))
                                .text_color(palette.text_muted)
                                .child(div().truncate().child(entry.url.clone()))
                                .child(div().flex_none().child(visited)),
                        ),
                )
                .child(
                    icon_button(
                        ("browser-history-remove", index),
                        Glyph::Close,
                        format!("Remove {title} from history"),
                    )
                    .disabled(!writable)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.browser_intent(BrowserIntent::ChangeHistory(HistoryChange::Remove(
                            BrowserUrl {
                                url: remove.clone(),
                            },
                        )));
                    })),
                )
        });
        let search = edit.history_search.as_ref().map(|input| {
            div().flex_1().min_w_0().child(
                Input::new(input)
                    .small()
                    .id("browser-history-search")
                    .aria_label("Search history"),
            )
        });
        div()
            .id("browser-history")
            .role(Role::Group)
            .aria_label("History")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .bg(palette.surface[1])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .mx_auto()
                    .w_full()
                    .max_w(px(896.0))
                    .px(px(40.0))
                    .py(px(40.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .mb(px(28.0))
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                icon(Glyph::RotateCw)
                                    .size(px(26.0))
                                    .text_color(palette.text_secondary),
                            )
                            .child(
                                div()
                                    .text_size(px(24.0))
                                    .font_semibold()
                                    .text_color(palette.text_primary)
                                    .child("History"),
                            ),
                    )
                    .child(
                        div()
                            .mb(px(24.0))
                            .flex()
                            .items_center()
                            .gap_3()
                            .children(search)
                            .child(
                                Button::new("browser-history-clear")
                                    .outline()
                                    .small()
                                    .label("Clear history")
                                    .disabled(
                                        !writable || (rows.is_empty() && !data.history_filtered),
                                    )
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.clear_history(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .rounded(px(12.0))
                            .border(crate::native_ui::design::HAIRLINE)
                            .border_color(palette.border_subtle)
                            .overflow_hidden()
                            .when_some(empty, |list, message| {
                                list.child(
                                    div()
                                        .px_5()
                                        .py(px(48.0))
                                        .text_center()
                                        .text_size(px(metrics::TEXT_MD))
                                        .text_color(palette.text_muted)
                                        .child(message),
                                )
                            })
                            .children(list),
                    ),
            )
            .into_any_element()
    }

    fn clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            CLEAR_HISTORY,
            None,
            &["Clear History", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update_in(cx, |view, window, cx| {
                    view.browser_intent(BrowserIntent::ChangeHistory(HistoryChange::Clear));
                    view.browser_favicons
                        .update(cx, |favicons, cx| favicons.forget_sites(window, cx));
                });
            }
        })
        .detach();
    }

    pub(super) fn render_passwords_page(&self, cx: &Context<Self>) -> AnyElement {
        passwords::render(
            &self.browser_chrome.passwords,
            &self.browser_chrome.password_form,
            &self.requests,
            &self.folder,
            cx,
        )
    }
}

/// A site's icon in a list of addresses, with the globe until one is known.
pub(super) fn site_icon(
    image: Option<&Arc<RenderImage>>,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    match image {
        Some(image) => thumbnail(image),
        None => icon(Glyph::Globe)
            .size(ui_px(13.0))
            .flex_none()
            .text_color(cx.cate().app.text_muted)
            .into_any_element(),
    }
}
