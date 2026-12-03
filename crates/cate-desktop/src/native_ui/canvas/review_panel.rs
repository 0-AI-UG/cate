use super::WorkspaceCanvas;
use crate::native_ui::{
    bind_button_action, review,
    review_session::{ReviewAction, ReviewDisplay, ReviewScreen},
    worker::Request,
};
use cate_model::{NodeId, Operation, PanelId, PanelKind, REVIEW_DEFINITION};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, Subscription, Window,
    base::Disableable,
    component::{
        button::Button,
        input::{InputEvent, InputState},
    },
    div,
    prelude::*,
};

/// A Review panel's open search field.
pub(super) struct ReviewSearch {
    input: Entity<InputState>,
    _changes: Subscription,
}

impl WorkspaceCanvas {
    pub(super) fn render_review(
        &self,
        panel: &PanelId,
        node: Option<NodeId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fallback = ReviewScreen::idle(self.review.available);
        let screen = self.review.panel(panel).unwrap_or(&fallback);
        let active = screen.panel.as_ref() == Some(panel);
        let panel_id = panel.clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(self.review.available, |view| {
                view.child(
                    div()
                        .px_2()
                        .flex_none()
                        .flex()
                        .gap_1()
                        .when(!active && node.is_some(), |toolbar| {
                            let node = node.clone();
                            toolbar.child(bind_button_action(
                                Button::new("activate-review").label("Open Review"),
                                cx,
                                move |view, _, cx| {
                                    view.select_node(node.clone());
                                    cx.stop_propagation();
                                    cx.notify();
                                },
                            ))
                        })
                        .child(bind_button_action(
                            Button::new("close-review")
                                .label("Close Review Panel")
                                .disabled(!self.review.layout_editable),
                            cx,
                            move |view, _, cx| {
                                view.review_layout(Operation::RemovePanel {
                                    id: panel_id.clone(),
                                });
                                cx.stop_propagation();
                            },
                        )),
                )
            })
            .child(review::render(
                panel,
                screen,
                &review::ReviewView {
                    display: self.review_display,
                    search: self.review_search.get(panel).map(|search| &search.input),
                    terminals: &self
                        .document
                        .panels
                        .iter()
                        .filter(|(_, record)| record.kind == PanelKind::Terminal)
                        .map(|(id, _)| id.clone())
                        .collect(),
                },
                cx,
            ))
            .into_any_element()
    }

    pub(in crate::native_ui) fn review_action(&mut self, panel: PanelId, action: ReviewAction) {
        let _ = self.requests.try_send(Request::Review {
            folder: self.folder.clone(),
            panel,
            action,
        });
    }

    /// Legacy "Search files and terminals": opens the panel's filter field.
    pub(in crate::native_ui) fn open_review_search(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search files and terminals"));
        let changes = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.review_search.insert(
            panel.clone(),
            ReviewSearch {
                input,
                _changes: changes,
            },
        );
        cx.notify();
    }

    pub(in crate::native_ui) fn close_review_search(
        &mut self,
        panel: &PanelId,
        cx: &mut Context<Self>,
    ) {
        if self.review_search.remove(panel).is_some() {
            cx.notify();
        }
    }

    /// Legacy "Go to <terminal>": shows a review source's terminal panel.
    pub(in crate::native_ui) fn go_to_review_source(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.document.panels.contains_key(panel) {
            self.show_panel(panel, window, cx);
        }
    }

    /// Saves this device's Review display; every Review panel shows it once
    /// the device settings confirm it.
    pub(in crate::native_ui) fn save_review_display(&self, display: ReviewDisplay) {
        let _ = self
            .requests
            .try_send(Request::SaveReviewPreferences(display));
    }

    /// Shows this device's saved Review display.
    pub(in crate::native_ui) fn update_review_display(
        &mut self,
        display: ReviewDisplay,
        cx: &mut Context<Self>,
    ) {
        if self.review_display != display {
            self.review_display = display;
            cx.notify();
        }
    }

    fn review_layout(&self, operation: Operation) -> bool {
        self.review.layout_editable
            && self
                .requests
                .try_send(Request::ReviewLayout {
                    folder: self.folder.clone(),
                    operation: Box::new(operation),
                })
                .is_ok()
    }

    /// Whether a new Review panel was asked for.
    pub(super) fn create_review(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.review.layout_editable
            && self.create_panel(
                &REVIEW_DEFINITION,
                Default::default(),
                Self::review_layout,
                window,
                cx,
            )
    }
}
