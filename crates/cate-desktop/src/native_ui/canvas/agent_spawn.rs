//! The agents a new terminal can start as, in the menu over the canvas
//! toolbar's New terminal button. A pick creates a terminal that runs that
//! agent instead of a shell.

use super::WorkspaceCanvas;
use crate::native_ui::{
    agent_spawn::agent_logo,
    design::{self, Glyph, MenuRow, Picked},
    shell::{OpenSettingsPage, SettingsPage},
    worker::Request,
};
use cate_model::{AgentProvider, TERMINAL_DEFINITION};
use cate_protocol::terminal_rpc::AgentSetupAction;
use gpui_kit::{Context, Window};

impl WorkspaceCanvas {
    /// The agents that are ready, then where to set them up (legacy
    /// `AgentSpawnFlyout`).
    pub(super) fn agent_rows(&self, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let enabled = self.editable_epoch().is_some() && self.agents.starting.is_none();
        let agents = match &self.agents.agents {
            None => vec![MenuRow::note("Checking agents")],
            Some(agents) => agents
                .iter()
                .map(|&provider| {
                    let name = provider.definition().display_name;
                    let pick = cx.listener(move |view, _: &Picked, window, cx| {
                        view.open_agent_terminal(provider, None, window, cx);
                    });
                    MenuRow::new(
                        format!("canvas-new-agent-{}", provider.as_str()),
                        name,
                        pick,
                    )
                    .name(format!("New {name}"))
                    .icon(design::RowIcon::Image(agent_logo(provider)))
                    .enabled(enabled)
                })
                .collect(),
        };
        let setup = MenuRow::new("canvas-agent-setup", "Set up agents", |_, window, cx| {
            window.dispatch_action(Box::new(OpenSettingsPage(SettingsPage::Providers)), cx);
        })
        .icon(design::RowIcon::Glyph(Glyph::Settings2));
        vec![agents, vec![setup]]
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
