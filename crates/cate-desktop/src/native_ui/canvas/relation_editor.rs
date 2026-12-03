use super::{WorkspaceCanvas, bind_button_action, relations::kind_label};
use crate::native_ui::{relation_session::RelationChange, worker::Request};
use cate_model::{EpochId, NodeId, PanelId, Placement, Relation, RelationId, RelationKind};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, MouseButton, Role, SharedString, Task, Window,
    base::{Disableable, Selectable},
    component::{
        ActiveTheme,
        button::Button,
        input::{Input, InputState},
    },
    div,
    prelude::*,
    px,
};
use tokio::sync::oneshot;

pub(super) enum RelationEditor {
    Pick {
        epoch: EpochId,
        from: Option<(NodeId, PanelId)>,
    },
    Draft(Box<Draft>),
}

pub(super) struct Draft {
    epoch: EpochId,
    id: RelationId,
    expected: Option<Relation>,
    relation: Relation,
    label: Entity<InputState>,
    pending: Option<Task<()>>,
    error: Option<&'static str>,
}

impl WorkspaceCanvas {
    pub(super) fn reconcile_relation_source(&mut self) {
        if let Some(RelationEditor::Pick { from, .. }) = &mut self.relation_editor
            && let Some((node, panel)) = from
        {
            let placement = self
                .document
                .placements()
                .ok()
                .and_then(|mut placements| placements.remove(panel));
            match placement {
                Some(Placement::Canvas {
                    canvas,
                    node: current,
                    ..
                }) if Some(&canvas) == self.canvas.as_ref() => {
                    *node = current;
                }
                _ => *from = None,
            }
        }
    }

    /// An open relation editor owns Command-Z until its change is being
    /// saved; a saving editor has nothing left to undo locally.
    pub(super) fn relation_editor_holds_history(&self) -> bool {
        match &self.relation_editor {
            None => false,
            Some(RelationEditor::Pick { .. }) => true,
            Some(RelationEditor::Draft(draft)) => draft.pending.is_none(),
        }
    }

    pub(super) fn close_relation_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.relation_editor.take().is_none() {
            return false;
        }
        self.focus.focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn render_panel_title(
        &self,
        node: &NodeId,
        panel: &PanelId,
        title: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let title = if title.is_empty() {
            panel.as_str()
        } else {
            title
        };
        if let Some(RelationEditor::Pick { epoch, from }) = &self.relation_editor {
            let blocked = Some(epoch) != self.editable_epoch()
                || from.as_ref().is_some_and(|(source, _)| source == node);
            let (node, panel) = (node.clone(), panel.clone());
            return bind_button_action(
                Button::new(format!("canvas-relation-panel-{}", panel.as_str()))
                    .label(title.to_owned())
                    .disabled(blocked)
                    .w_full()
                    .flex_none(),
                cx,
                move |view, window, cx| {
                    cx.stop_propagation();
                    view.pick_relation_endpoint(&node, &panel, window, cx);
                },
            )
            .into_any_element();
        }
        // The tab sets the legacy compact size; the title only truncates.
        div().truncate().child(title.to_owned()).into_any_element()
    }

    pub(super) fn pick_relation_endpoint(
        &mut self,
        node: &NodeId,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editable = self.editable_epoch().cloned();
        let Some(RelationEditor::Pick { epoch, from }) = &mut self.relation_editor else {
            return;
        };
        if Some(&*epoch) != editable.as_ref() {
            return;
        }
        let Some((source_node, source)) = from else {
            *from = Some((node.clone(), panel.clone()));
            cx.notify();
            return;
        };
        if source_node == node {
            return;
        }
        let mut nonce = [0u8; 16];
        if cate_foundation::fill_random(&mut nonce).is_err() {
            return;
        }
        let id = RelationId::new(format!("relation-{:032x}", u128::from_le_bytes(nonce)))
            .expect("valid generated relation ID");
        let relation = Relation {
            from: source.clone(),
            to: panel.clone(),
            kind: RelationKind::Context,
            label: None,
            from_side: None,
            to_side: None,
            waypoint: None,
        };
        self.begin_relation_draft(id, None, relation, window, cx);
    }

    pub(super) fn edit_relation(
        &mut self,
        id: &RelationId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.relation_editor.is_none()
            && self.terminal_caption.is_none()
            && let Some(relation) = self.document.relations.get(id)
        {
            self.begin_relation_draft(
                id.clone(),
                Some(relation.clone()),
                relation.clone(),
                window,
                cx,
            );
        }
    }

    fn begin_relation_draft(
        &mut self,
        id: RelationId,
        expected: Option<Relation>,
        relation: Relation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let label = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Optional label");
            input.set_value(relation.label.as_deref().unwrap_or_default(), window, cx);
            input
        });
        self.arrangement_open = false;
        self.relation_editor = Some(RelationEditor::Draft(Box::new(Draft {
            epoch,
            id,
            expected,
            relation,
            label,
            pending: None,
            error: None,
        })));
        self.terminal_focus = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn relation_title(&self, id: &PanelId) -> String {
        self.document
            .panels
            .get(id)
            .filter(|panel| !panel.title.is_empty())
            .map_or_else(|| id.as_str().to_owned(), |panel| panel.title.clone())
    }

    pub(super) fn render_relation_editor(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let editor = self.relation_editor.as_ref()?;
        let mut overlay = div()
            .id("canvas-relation-editor")
            .absolute()
            .top_2()
            .right_2()
            .max_w(px(380.0))
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation());
        overlay = match editor {
            RelationEditor::Pick { epoch, from } => {
                let message = if Some(epoch) != self.editable_epoch() {
                    "Relation editing is unavailable.".to_owned()
                } else if let Some((_, from)) = from {
                    format!(
                        "Choose a destination panel for {}.",
                        self.relation_title(from)
                    )
                } else {
                    "Choose a source panel.".to_owned()
                };
                overlay.child(status_text("canvas-relation-status", message))
            }
            RelationEditor::Draft(draft) => {
                let pending = draft.pending.is_some();
                let writable = !pending && Some(&draft.epoch) == self.editable_epoch();
                let kinds = [
                    RelationKind::Use,
                    RelationKind::Context,
                    RelationKind::Verify,
                    RelationKind::Trigger,
                ];
                overlay
                    .child(
                        status_text(
                            "canvas-relation-direction",
                            format!(
                                "{} → {}",
                                self.relation_title(&draft.relation.from),
                                self.relation_title(&draft.relation.to)
                            ),
                        )
                        .truncate(),
                    )
                    .child(div().flex().gap_1().children(kinds.into_iter().map(|kind| {
                        bind_button_action(
                            Button::new(format!("canvas-relation-kind-{}", kind_label(kind)))
                                .label(kind_label(kind))
                                .selected(draft.relation.kind == kind)
                                .disabled(!writable),
                            cx,
                            move |view, _, cx| {
                                if let Some(RelationEditor::Draft(draft)) =
                                    &mut view.relation_editor
                                {
                                    draft.relation.kind = kind;
                                    cx.notify();
                                }
                            },
                        )
                    })))
                    .child(
                        Input::new(&draft.label)
                            .aria_label("Relation label")
                            .disabled(!writable),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(bind_button_action(
                                Button::new("canvas-relation-save")
                                    .label(if pending {
                                        "Saving…"
                                    } else {
                                        "Save Relation"
                                    })
                                    .disabled(!writable),
                                cx,
                                |view, window, cx| view.submit_relation(false, window, cx),
                            ))
                            .when(draft.expected.is_some(), |row| {
                                row.child(bind_button_action(
                                    Button::new("canvas-relation-remove")
                                        .label("Remove Relation")
                                        .disabled(!writable),
                                    cx,
                                    |view, window, cx| view.submit_relation(true, window, cx),
                                ))
                            }),
                    )
                    .when_some(draft.error, |view, error| {
                        view.child(status_text("canvas-relation-error", error))
                    })
            }
        };
        Some(
            overlay
                .child(bind_button_action(
                    Button::new("canvas-relation-close").label("Close"),
                    cx,
                    |view, window, cx| {
                        view.close_relation_editor(window, cx);
                    },
                ))
                .into_any_element(),
        )
    }

    fn submit_relation(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        let editable = self.editable_epoch().cloned();
        let Some(canvas) = self.canvas.clone() else {
            return;
        };
        let Some(RelationEditor::Draft(draft)) = &mut self.relation_editor else {
            return;
        };
        if draft.pending.is_some() || Some(&draft.epoch) != editable.as_ref() {
            return;
        }
        let label = draft.label.read(cx).value();
        if !remove && label.len() > cate_model::MAX_RELATION_LABEL_BYTES {
            draft.error = Some("The relation label is too long.");
            cx.notify();
            return;
        }
        let replacement = (!remove).then(|| Relation {
            label: (!label.is_empty()).then(|| label.to_string()),
            ..draft.relation.clone()
        });
        if draft.expected == replacement {
            self.close_relation_editor(window, cx);
            return;
        }
        let (reply, pending) = oneshot::channel();
        let request = Request::Relation {
            folder: self.folder.clone(),
            change: Box::new(RelationChange {
                epoch: draft.epoch.clone(),
                canvas,
                id: draft.id.clone(),
                expected: draft.expected.clone(),
                replacement,
            }),
            reply,
        };
        if self.requests.try_send(request).is_err() {
            draft.error = Some("The workspace is busy. Try again.");
            cx.notify();
            return;
        }
        draft.error = None;
        draft.pending = Some(cx.spawn(async move |view, cx| {
            let result = pending
                .await
                .unwrap_or(Err("The workspace closed before confirming the edit."));
            let _ = view.update(cx, |view, cx| {
                if let Some(RelationEditor::Draft(draft)) = &mut view.relation_editor {
                    match result {
                        Ok(()) => view.relation_editor = None,
                        Err(error) => {
                            draft.pending = None;
                            draft.error = Some(error);
                        }
                    }
                    cx.notify();
                }
            });
        }));
        self.focus.focus(window, cx);
        cx.notify();
    }
}

/// Editor guidance and errors are status text that assistive technology reads.
fn status_text(
    id: &'static str,
    message: impl Into<SharedString>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let message = message.into();
    div()
        .id(id)
        .role(Role::Label)
        .aria_value(message.clone())
        .text_sm()
        .child(message)
}
