use super::{AddressEdit, WorkspaceCanvas, browser_data::site_icon};
use crate::native_ui::{
    browser_session::AddressSuggestion,
    design::{ActiveCateTheme, inline_notice, metrics, ui_px},
    worker::{BrowserIntent, Request},
};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, MouseButton, Role, Task,
    component::input::InputState, div, prelude::*,
};
use std::{rc::Rc, time::Duration};
use tokio::sync::oneshot;

const SEARCH_DELAY: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct AddressSuggestions {
    rows: Option<Rc<Vec<AddressSuggestion>>>,
    selected: Option<usize>,
    task: Option<Task<()>>,
}

impl AddressSuggestions {
    pub(super) fn dismiss(&mut self) -> bool {
        // Only a visible list consumes Escape before the editor closes.
        let previous = std::mem::take(self);
        previous.rows.is_some()
    }

    pub(super) fn step(&mut self, down: bool) {
        let Some(rows) = &self.rows else { return };
        self.selected = if down {
            Some(
                self.selected
                    .map_or(0, |index| (index + 1).min(rows.len() - 1)),
            )
        } else {
            self.selected.and_then(|index| index.checked_sub(1))
        };
    }

    pub(super) fn selected_url(&self) -> Option<&str> {
        Some(self.rows.as_ref()?.get(self.selected?)?.url.as_str())
    }

    fn row_url(&self, rows: &Rc<Vec<AddressSuggestion>>, index: usize) -> Option<&str> {
        self.rows
            .as_ref()
            .filter(|current| Rc::ptr_eq(current, rows))?
            .get(index)
            .map(|row| row.url.as_str())
    }
}

impl WorkspaceCanvas {
    pub(super) fn schedule_address_suggestions(
        &mut self,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let Some(edit) = self.browser_chrome.addresses.by_input(input) else {
            return;
        };
        edit.suggestions.dismiss();
        edit.refused = None;
        let query = edit.input.read(cx).value().trim().to_owned();
        let input = edit.input.clone();
        let folder = self.folder.clone();
        let requests = self.requests.clone();
        let delay = cx.background_executor().timer(SEARCH_DELAY);
        edit.suggestions.task = Some(cx.spawn(async move |view, cx| {
            delay.await;
            let (reply, receive) = oneshot::channel();
            if requests
                .try_send(Request::Browser {
                    folder,
                    intent: BrowserIntent::SuggestAddress {
                        epoch,
                        query,
                        reply,
                    },
                })
                .is_err()
            {
                return;
            }
            let rows = receive.await.unwrap_or_default();
            let _ = view.update(cx, |view, cx| {
                let Some(edit) = view.browser_chrome.addresses.by_input(&input) else {
                    return;
                };
                edit.suggestions.rows = (!rows.is_empty()).then(|| Rc::new(rows));
                edit.suggestions.task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn render_address_suggestions(
        &self,
        edit: &AddressEdit,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(notice) = edit.refused {
            return Some(
                inline_notice("browser-address-refused", notice, cx)
                    .absolute()
                    .top(ui_px(metrics::HEADER_HEIGHT * 2.0))
                    .left_0()
                    .right_0()
                    .bg(cx.cate().app.surface[2])
                    .into_any_element(),
            );
        }
        let rows = edit.suggestions.rows.as_ref()?;
        let input = edit.input.clone();
        let palette = &cx.cate().app;
        let hover = palette.hover;
        let favicons = self.browser_favicons.read(cx);
        Some(
            div()
                .id("browser-address-suggestions")
                .role(Role::Group)
                .aria_label("Address suggestions")
                .absolute()
                .top(ui_px(metrics::HEADER_HEIGHT * 2.0))
                .left_1()
                .right_1()
                .p_1()
                .occlude()
                .rounded(ui_px(8.0))
                .border(crate::native_ui::design::HAIRLINE)
                .border_color(palette.border_subtle)
                .shadow(super::browser_data::popover_shadow())
                .bg(palette.surface[2])
                .children(rows.iter().enumerate().map(|(index, row)| {
                    let rows = Rc::clone(rows);
                    let shown = row
                        .url
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .trim_start_matches("www.")
                        .trim_end_matches('/')
                        .to_owned();
                    let title =
                        (!row.title.is_empty() && row.title != row.url && row.title != shown)
                            .then(|| row.title.clone());
                    let input = input.clone();
                    let (primary, muted, picked) = (
                        palette.text_primary,
                        palette.text_muted,
                        palette.text_primary.opacity(0.07),
                    );
                    div()
                        .id(("browser-address-suggestion", index))
                        .role(Role::Button)
                        .aria_label(format!("Open {}", row.url))
                        .px_2()
                        .h(ui_px(32.0))
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(ui_px(8.0))
                        .text_size(ui_px(13.0))
                        .cursor_pointer()
                        .when(edit.suggestions.selected == Some(index), |row| {
                            row.bg(picked)
                        })
                        .hover(move |row| row.bg(hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if window.is_window_active()
                                && let Some(edit) = view.browser_chrome.addresses.by_input(&input)
                                && let Some(url) = edit.suggestions.row_url(&rows, index)
                            {
                                let url = url.to_owned();
                                view.submit_browser_address(&input, Some(&url), cx);
                            }
                            cx.stop_propagation();
                        }))
                        .child(
                            div()
                                .flex_none()
                                .opacity(0.6)
                                .child(site_icon(favicons.site(&row.url), cx)),
                        )
                        .children(title.clone().map(|title| {
                            div()
                                .flex_none()
                                .max_w(gpui_kit::relative(0.5))
                                .truncate()
                                .text_color(primary)
                                .child(title)
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(if title.is_some() { muted } else { primary })
                                .child(shown),
                        )
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_is_bounded_and_stale_rows_cannot_open_an_address() {
        let rows = Rc::new(vec![AddressSuggestion {
            url: "https://example.test/".into(),
            title: String::new(),
        }]);
        let mut suggestions = AddressSuggestions {
            rows: Some(Rc::clone(&rows)),
            ..Default::default()
        };
        suggestions.step(true);
        suggestions.step(true);
        assert_eq!(suggestions.selected_url(), Some("https://example.test/"));
        suggestions.step(false);
        assert_eq!(suggestions.selected_url(), None);
        assert_eq!(suggestions.row_url(&rows, 0), Some("https://example.test/"));
        assert!(suggestions.dismiss());
        assert_eq!(suggestions.row_url(&rows, 0), None);
        assert!(!suggestions.dismiss());
    }
}
