use super::WorkspaceCanvas;
use crate::native_ui::{
    bind_button_action,
    terminal_session::{LiveUsagePane, UsageAction},
    worker::Request,
};
use cate_protocol::{RpcErrorCode, external_api::TerminalResource};
use gpui_kit::{
    AnyElement, Context, IntoElement,
    base::{Disableable, StyledExt},
    component::{ActiveTheme, button::Button},
    div,
    prelude::*,
};

impl WorkspaceCanvas {
    pub(super) fn usage_button(
        &self,
        target: TerminalResource,
        label: &'static str,
        action: UsageAction,
        cx: &Context<Self>,
    ) -> Button {
        let folder = self.folder.clone();
        let id = format!("live-usage-{label}-{}", target.session.panel.as_str());
        bind_button_action(Button::new(id).label(label), cx, move |view, _, cx| {
            let _ = view.requests.try_send(Request::TerminalUsage {
                folder: folder.clone(),
                target: target.clone(),
                action,
            });
            cx.stop_propagation();
        })
    }

    pub(super) fn render_terminal_usage(
        &self,
        pane: &LiveUsagePane,
        cx: &Context<Self>,
    ) -> AnyElement {
        let content = match pane.result.as_ref() {
            Some(Ok(snapshot)) if !snapshot.models.is_empty() => div()
                .id(format!(
                    "live-usage-models-{}",
                    pane.target.session.panel.as_str()
                ))
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .gap_3()
                .p_2()
                .children(snapshot.models.iter().map(|model| {
                    let counts = [
                        ("Uncached input", model.uncached_input),
                        ("Cache read", model.cache_read),
                        ("Cache write", model.cache_write),
                        ("Output", model.output),
                        ("Reasoning in output", model.reasoning),
                    ];
                    div()
                        .text_sm()
                        .child(div().font_semibold().child(model.model.clone()))
                        .children(
                            counts
                                .into_iter()
                                .map(|(label, total)| div().child(format!("{label} · {total}"))),
                        )
                }))
                .into_any_element(),
            result => {
                let status = match result {
                    None => "Loading token usage…",
                    Some(Ok(_)) => "No token usage has been recorded for this conversation.",
                    Some(Err(RpcErrorCode::Gone)) => {
                        "This conversation has no available usage transcript."
                    }
                    Some(Err(RpcErrorCode::Unauthorized)) => {
                        "Workspace trust is required to read usage."
                    }
                    Some(Err(RpcErrorCode::Conflict)) => {
                        "The conversation or its transcript changed during the usage scan."
                    }
                    Some(Err(RpcErrorCode::ResourceExhausted)) => {
                        "The runtime could not complete the usage scan within its limits."
                    }
                    Some(Err(RpcErrorCode::MethodNotFound | RpcErrorCode::Incompatible)) => {
                        "This runtime does not support live usage."
                    }
                    Some(Err(_)) => "Token usage could not be loaded.",
                };
                div().p_2().text_sm().child(status).into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(self.usage_button(
                        pane.target.clone(),
                        "Back to Conversation",
                        UsageAction::Close,
                        cx,
                    ))
                    .child(div().font_semibold().child("Live token usage"))
                    .child(
                        self.usage_button(pane.target.clone(), "Refresh", UsageAction::Refresh, cx)
                            .disabled(pane.result.is_none()),
                    ),
            )
            .child(content)
            .into_any_element()
    }
}
