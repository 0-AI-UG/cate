//! The message box, drawn in the window: a question or notice with its
//! buttons as rows (Electron `MessageDialog`). Every `Window::prompt` shows
//! one. Escape answers with the cancel button.

use super::design::{
    self, ActiveCateTheme, kbd,
    list_nav::{ListKey, ListNav},
    metrics::{DIALOG_TOP, RADIUS_DIALOG, TEXT_MD, TEXT_TITLE, TEXT_XS},
    ui_px,
};
use gpui_kit::{
    AnyWindowHandle, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Global,
    KeyDownEvent, PromptButton, PromptHandle, PromptLevel, PromptResponse, RenderablePromptHandle,
    Role, SharedString, Stateful, Window, div, prelude::*, relative,
};

const WIDTH: f32 = 380.0;

/// Draws every prompt of the app in its window.
pub(super) fn install(cx: &mut App) {
    cx.set_global(Waiting::default());
    cx.set_prompt_builder(build);
    // A closed window's questions go unanswered.
    cx.on_window_closed(|cx, closed| {
        cx.global_mut::<Waiting>()
            .0
            .retain(|(window, _)| window.window_id() != closed);
    })
    .detach();
}

/// The unanswered messages, oldest first. A window draws only its newest; the
/// one under it shows again after that is answered.
#[derive(Default)]
struct Waiting(Vec<(AnyWindowHandle, Entity<MessageDialog>)>);

impl Global for Waiting {}

struct MessageDialog {
    level: PromptLevel,
    message: SharedString,
    detail: Option<SharedString>,
    buttons: Vec<PromptButton>,
    nav: ListNav,
    /// Another button than the first one was active.
    moved: bool,
    focus: FocusHandle,
    /// The covered message this one asks again, which gets its answer.
    repeats: Option<Entity<MessageDialog>>,
}

impl EventEmitter<PromptResponse> for MessageDialog {}

impl Focusable for MessageDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The button Escape picks: Cancel, or the only one. A question without
/// Cancel has no answer that is safe to assume, so Escape does nothing there.
fn cancel_index(buttons: &[PromptButton]) -> Option<usize> {
    buttons
        .iter()
        .position(PromptButton::is_cancel)
        .or((buttons.len() == 1).then_some(0))
}

/// The button active at first: the first one, unless it would end running
/// work (`Critical`), which Enter alone must not do.
fn default_index(level: PromptLevel, buttons: &[PromptButton]) -> usize {
    match level {
        PromptLevel::Critical => cancel_index(buttons).unwrap_or(0),
        PromptLevel::Info | PromptLevel::Warning => 0,
    }
}

fn build(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    buttons: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let dialog = cx.new(|cx| MessageDialog {
        level,
        message: message.to_owned().into(),
        detail: detail.map(|detail| detail.to_owned().into()),
        buttons: buttons.to_vec(),
        nav: ListNav::at(default_index(level, buttons)),
        moved: false,
        focus: cx.focus_handle(),
        repeats: None,
    });
    let shown = window.window_handle();
    cx.global_mut::<Waiting>().0.push((shown, dialog.clone()));
    handle.with_view(dialog, window, cx)
}

impl MessageDialog {
    fn answer(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let shown = window.window_handle();
        let this = cx.entity();
        let waiting = &mut cx.global_mut::<Waiting>().0;
        waiting.retain(|(_, dialog)| *dialog != this);
        // Asked again as the newest, so it leaves the list here.
        let under = waiting
            .iter()
            .rposition(|(window, _)| *window == shown)
            .map(|index| waiting.remove(index).1);
        cx.emit(PromptResponse(index));
        let mut answered = Vec::new();
        let mut repeats = self.repeats.clone();
        while let Some(covered) = repeats {
            repeats = covered.update(cx, |covered, cx| {
                cx.emit(PromptResponse(index));
                covered.repeats.clone()
            });
            answered.push(covered);
        }
        // After the answers above: each clears the window's prompt, and is
        // only delivered while its message is alive.
        window.defer(cx, move |window, cx| {
            drop(answered);
            if let Some(under) = under {
                show_again(under, window, cx);
            }
        });
    }
}

/// Shows a message that a newer one covered and hands its answer on.
fn show_again(covered: Entity<MessageDialog>, window: &mut Window, cx: &mut App) {
    let dialog = covered.read(cx);
    let (level, message) = (dialog.level, dialog.message.clone());
    let (detail, buttons) = (dialog.detail.clone(), dialog.buttons.clone());
    // Its answer arrives through `repeats`, not this receiver.
    drop(window.prompt(level, &message, detail.as_deref(), &buttons, cx));
    let shown = window.window_handle();
    let asked = cx
        .global::<Waiting>()
        .0
        .iter()
        .rfind(|(window, _)| *window == shown)
        .map(|(_, dialog)| dialog.clone());
    if let Some(asked) = asked {
        asked.update(cx, |dialog, _| dialog.repeats = Some(covered));
    }
}

/// A key and what it does, for the foot of a dialog.
pub(super) fn key_hint(key: &str, label: SharedString, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(ui_px(6.0))
        .child(kbd(key.to_owned(), cx))
        .child(label)
}

/// One answer of a dialog, with its digit.
pub(super) fn answer_row(
    index: usize,
    label: impl Into<SharedString>,
    active: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = &cx.cate().app;
    let label = label.into();
    div()
        .id(("message-button", index))
        .role(Role::Button)
        .aria_label(label.clone())
        .w_full()
        .flex()
        .items_center()
        .min_h(ui_px(32.0))
        .gap_2p5()
        .rounded(ui_px(design::metrics::RADIUS))
        .px_2p5()
        .py(ui_px(6.0))
        .text_size(ui_px(TEXT_MD))
        .text_color(theme.text_primary)
        .cursor_pointer()
        .when(active, |row| {
            row.bg(theme.text_primary.opacity(0.07))
                .aria_active_descendant()
        })
        .child(div().flex_1().truncate().child(label))
        .children((index < 9).then(|| kbd((index + 1).to_string(), cx)))
}

impl Render for MessageDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Something behind the dialog took focus (a panel that opened, say):
        // take it back, so no key reaches it.
        if !self.focus.is_focused(window) {
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| {
                if window.has_active_prompt() {
                    window.focus(&focus, cx);
                }
            });
        }
        let theme = cx.cate().app.clone();
        let cancel = cancel_index(&self.buttons);
        let hint = key_hint;
        let several = self.buttons.len() > 1;
        let hints = div()
            .flex()
            .items_center()
            .gap_3()
            .border_t(crate::native_ui::design::HAIRLINE)
            .border_color(gpui_kit::hsla(0.0, 0.0, 1.0, 0.07))
            .bg(gpui_kit::hsla(0.0, 0.0, 1.0, 0.025))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .px_4()
            .py(ui_px(6.0))
            .text_size(ui_px(11.5))
            .text_color(theme.text_muted)
            .when(several, |hints| {
                hints.child(hint("↑↓", "Navigate".into(), cx))
            })
            .child(hint("Enter", "Select".into(), cx))
            .when(several, |hints| {
                let digits = format!("1–{}", self.buttons.len().min(9));
                hints.child(hint(&digits, "Pick".into(), cx))
            })
            .children(
                self.buttons
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| cancel == Some(*index))
                    .map(|(_, button)| hint("Esc", button.label().clone(), cx)),
            );
        let rows = self.buttons.iter().enumerate().map(|(index, button)| {
            answer_row(
                index,
                button.label().clone(),
                self.nav.active == Some(index),
                cx,
            )
            // Read with the first button, so the question is heard.
            .when(!self.moved && self.nav.active == Some(index), |row| {
                row.aria_description(match &self.detail {
                    Some(detail) => format!("{}. {detail}", self.message),
                    None => self.message.to_string(),
                })
            })
            .on_mouse_move(cx.listener(move |view, _, _, cx| {
                if view.nav.active != Some(index) {
                    view.nav.active = Some(index);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                view.answer(index, window, cx);
            }))
        });
        div()
            .id("message-dialog")
            .absolute()
            .inset_0()
            .occlude()
            .bg(design::backdrop())
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_none().h(relative(DIALOG_TOP)))
            .child(
                div()
                    .id("message-dialog-card")
                    .role(Role::Dialog)
                    .aria_label(self.message.clone())
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        cx.stop_propagation();
                        let plain = !event.keystroke.modifiers.modified();
                        if plain && event.keystroke.key == "escape" {
                            if let Some(cancel) = cancel_index(&view.buttons) {
                                view.answer(cancel, window, cx);
                            }
                            return;
                        }
                        // A held key that opened the dialog must not answer it.
                        if event.is_held && matches!(event.keystroke.key.as_str(), "enter") {
                            return;
                        }
                        let enabled = vec![true; view.buttons.len()];
                        match view.nav.key(&event.keystroke, &enabled) {
                            Some(ListKey::Pick(index)) => view.answer(index, window, cx),
                            Some(ListKey::Moved) => {
                                view.moved = true;
                                cx.notify();
                            }
                            Some(ListKey::Into(_) | ListKey::Back) | None => {}
                        }
                    }))
                    .w(ui_px(WIDTH))
                    .max_w(relative(0.92))
                    .max_h(relative(0.76))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(ui_px(RADIUS_DIALOG))
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(design::dialog_border())
                    .bg(theme.surface[1])
                    .shadow(design::modal_shadow())
                    .child(
                        div()
                            .id("message-dialog-title")
                            .role(Role::Label)
                            .aria_label(self.message.clone())
                            .px_4()
                            .pt_3()
                            .pb_1()
                            .text_size(ui_px(TEXT_TITLE))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(self.message.clone()),
                    )
                    .children(self.detail.clone().map(|detail| {
                        div()
                            .id("message-dialog-detail")
                            .role(Role::Label)
                            .aria_label(detail.clone())
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_4()
                            .pb_2()
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_muted)
                            .child(detail)
                    }))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(ui_px(1.0))
                            .px(ui_px(6.0))
                            .pb(ui_px(6.0))
                            .children(rows),
                    )
                    .child(hints.flex_none())
                    .map(design::modal),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buttons(labels: &[&'static str]) -> Vec<PromptButton> {
        labels.iter().map(|label| (*label).into()).collect()
    }

    #[test]
    fn escape_cancels_and_enter_never_ends_running_work_at_once() {
        let close = buttons(&["Save", "Don't Save", "Cancel"]);
        assert_eq!(cancel_index(&close), Some(2));
        assert_eq!(default_index(PromptLevel::Warning, &close), 0);
        assert_eq!(default_index(PromptLevel::Info, &close), 0);
        let stop = buttons(&["Stop", "Cancel"]);
        assert_eq!(default_index(PromptLevel::Critical, &stop), 1);
        let notice = buttons(&["OK"]);
        assert_eq!(cancel_index(&notice), Some(0));
        assert_eq!(cancel_index(&buttons(&["Reload", "Close Window"])), None);
        assert_eq!(default_index(PromptLevel::Critical, &notice), 0);
    }
}
