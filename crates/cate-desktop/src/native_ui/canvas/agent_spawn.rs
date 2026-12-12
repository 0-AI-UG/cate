//! The agents a new terminal can start as: a row of agent logos in the canvas
//! toolbar. A pick creates a terminal that runs that agent instead of a shell.

use super::WorkspaceCanvas;
use crate::native_ui::{agent_spawn::agent_logo, bind_button_action, worker::Request};
use cate_model::{AgentProvider, Operation, PanelId, TERMINAL_DEFINITION};
use cate_protocol::{
    agent_rpc::{EditCheckout, ReviewPromptRequest},
    terminal_rpc::{AgentSetupAction, SessionId},
};
use gpui_kit::{
    AnyElement, Context, IntoElement, Role, Window,
    base::Disableable,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div, img,
    prelude::*,
    px,
};

impl WorkspaceCanvas {
    pub(super) fn agent_spawn_row(&self, cx: &Context<Self>) -> AnyElement {
        let editable = self.editable_epoch().is_some();
        let starting = self.agents.starting;
        let row = div()
            .id("canvas-agent-spawn")
            .role(Role::Menu)
            .aria_label("Start an agent")
            .flex()
            .items_center()
            .gap(px(1.0))
            .on_hover(cx.listener(|view, hovered: &bool, _, _| {
                // Re-ask on approach so a CLI installed meanwhile appears.
                if *hovered {
                    let _ = view.requests.try_send(Request::RefreshAgents {
                        folder: view.folder.clone(),
                    });
                }
            }));
        let Some(agents) = self.agents.agents.as_ref() else {
            return row.into_any_element();
        };
        row.children(agents.iter().map(|&provider| {
            let name = format!("New {}", provider.definition().display_name);
            bind_button_action(
                Button::new(format!("canvas-new-agent-{}", provider.as_str()))
                    .ghost()
                    .small()
                    .compact()
                    .tooltip(name.clone())
                    .accessibility_label(name)
                    .loading(starting == Some(provider))
                    .disabled(!editable || starting.is_some())
                    .child(img(agent_logo(provider)).size(px(16.0)).flex_none()),
                cx,
                move |view, window, cx| view.spawn_agent(provider, window, cx),
            )
        }))
        .into_any_element()
    }

    fn spawn_agent(
        &mut self,
        provider: AgentProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_agent_terminal(provider, None, window, cx);
        cx.stop_propagation();
    }

    /// A new terminal that runs an agent CLI's installer or sign-in command
    /// (Settings › Providers). False when the canvas cannot place it.
    pub(crate) fn start_agent_setup(
        &mut self,
        provider: AgentProvider,
        action: AgentSetupAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_agent_terminal(provider, Some(action), window, cx)
    }

    /// A new terminal in the Review panel's worktree whose agent reviews the
    /// recorded edits of `source`, or of every terminal.
    pub(in crate::native_ui) fn review_with_agent(
        &mut self,
        review: &PanelId,
        provider: AgentProvider,
        source: Option<SessionId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let worktree = self
            .document
            .panels
            .get(review)
            .and_then(|record| record.worktree.clone());
        let scope = ReviewPromptRequest {
            checkout: Some(EditCheckout::of(worktree.as_ref())),
            source,
        };
        self.layout_send_failed = !self.create_panel(
            &TERMINAL_DEFINITION,
            Default::default(),
            move |view, mut operation| {
                if let Operation::CreatePanel { panel, .. } = &mut operation {
                    panel.worktree = worktree;
                }
                view.requests
                    .try_send(Request::ReviewWithAgent {
                        folder: view.folder.clone(),
                        epoch,
                        provider,
                        scope,
                        operation: Box::new(operation),
                    })
                    .is_ok()
            },
            window,
            cx,
        );
    }

    fn open_agent_terminal(
        &mut self,
        provider: AgentProvider,
        setup: Option<AgentSetupAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return false;
        };
        self.layout_send_failed = !self.create_panel(
            &TERMINAL_DEFINITION,
            Default::default(),
            move |view, operation| {
                view.requests
                    .try_send(Request::SpawnAgent {
                        folder: view.folder.clone(),
                        epoch,
                        provider,
                        setup,
                        operation: Box::new(operation),
                    })
                    .is_ok()
            },
            window,
            cx,
        );
        !self.layout_send_failed
    }
}
