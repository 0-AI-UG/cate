use super::{MAX_ZOOM, MIN_ZOOM, WorkspaceCanvas};
use crate::native_ui::bind_button_action;
use gpui_kit::{
    AnyElement, ClickEvent, Context, Entity, IntoElement, KeyDownEvent, MouseButton, Subscription,
    Window,
    component::{
        ActiveTheme,
        button::Button,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
    px,
};

pub(super) struct ZoomEdit {
    input: Entity<InputState>,
    invalid: bool,
    _events: Subscription,
}

impl WorkspaceCanvas {
    pub(super) fn zoom_button(&self, cx: &Context<Self>) -> Button {
        bind_button_action(
            Button::new("canvas-set-zoom")
                .label(format!("{}%", zoom_percent(self.zoom)))
                .accessibility_label("Set Canvas Zoom"),
            cx,
            |view, window, cx| view.open_zoom_edit(window, cx),
        )
    }

    fn open_zoom_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = &self.zoom_edit {
            edit.input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(zoom_percent(self.zoom)));
        let events = cx.subscribe_in(&input, window, |view, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => view.apply_zoom_edit(window, cx),
            InputEvent::Change => {
                if let Some(edit) = &mut view.zoom_edit
                    && edit.invalid
                {
                    edit.invalid = false;
                    cx.notify();
                }
            }
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.zoom_edit = Some(ZoomEdit {
            input,
            invalid: false,
            _events: events,
        });
        cx.notify();
    }

    fn apply_zoom_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.zoom_edit else {
            return;
        };
        let value = edit.input.read(cx).value();
        let Some(zoom) = value
            .trim()
            .parse::<f64>()
            .ok()
            .map(|percent| percent / 100.0)
            .filter(|zoom| (MIN_ZOOM..=MAX_ZOOM).contains(zoom))
        else {
            edit.invalid = true;
            cx.notify();
            return;
        };
        self.set_zoom(zoom, window, cx);
        self.close_zoom_edit(window, cx);
    }

    fn close_zoom_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_edit = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_zoom_edit(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let edit = self.zoom_edit.as_ref()?;
        Some(
            div()
                .id("canvas-zoom-editor")
                .absolute()
                .top_2()
                .left_2()
                .w(px(235.0))
                .flex()
                .flex_col()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .p_3()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        view.close_zoom_edit(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(Input::new(&edit.input).aria_label("Canvas zoom percent"))
                .when(edit.invalid, |view| {
                    view.child("Enter a zoom from 5% to 300%.")
                })
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(bind_button_action(
                            Button::new("canvas-apply-zoom").label("Apply Zoom"),
                            cx,
                            Self::apply_zoom_edit,
                        ))
                        .child(bind_button_action(
                            Button::new("canvas-cancel-zoom").label("Cancel Zoom"),
                            cx,
                            Self::close_zoom_edit,
                        )),
                )
                .into_any_element(),
        )
    }
}

fn zoom_percent(zoom: f64) -> String {
    format!("{:.2}", zoom * 100.0)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
