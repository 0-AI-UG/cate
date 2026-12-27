//! Which agents work with Cate, the computer's choice, and which of them a
//! checkout is set up for.
use super::{TrustError, TrustHandle};
use cate_model::AgentProvider;
use std::path::Path;

/// The agent CLIs on the computer, and the `cate` their hooks run.
#[derive(Default, Clone)]
pub(crate) struct AgentClis {
    pub bridge: Option<std::path::PathBuf>,
    pub installed: Vec<AgentProvider>,
    /// Codex's CLI, which a typed one is asked about its configuration with.
    pub codex: Option<std::path::PathBuf>,
}

/// Whether `provider` is in use in a terminal's checkout: the terminal starts
/// it, its CLI is on the computer, or its own folder is in the checkout or the
/// workspace root.
fn in_use(
    clis: &AgentClis,
    provider: AgentProvider,
    launched: Option<AgentProvider>,
    checkout: &Path,
    workspace: &Path,
) -> bool {
    let folder = crate::agent_hooks::folder(provider);
    launched == Some(provider)
        || clis.installed.contains(&provider)
        || checkout.join(folder).is_dir()
        || workspace.join(folder).is_dir()
}

/// Writes Cate's hooks for every agent in use into the checkout a terminal
/// starts in, so that a CLI typed by hand has them, and takes out those of an
/// agent that is off. A file that cannot be written never keeps the terminal
/// from starting. Returns whether Codex got its hooks.
pub(super) fn prepare_checkout(
    settings: &crate::workspace::SettingsView,
    clis: &AgentClis,
    launched: Option<AgentProvider>,
    checkout: &Path,
    identity: (u64, u64),
    workspace: &Path,
    home: Option<&Path>,
) -> bool {
    // The person's home holds the CLIs' own configuration, never Cate's.
    if std::env::home_dir().is_some_and(|home| home == checkout) || home == Some(checkout) {
        return false;
    }
    let mut codex = false;
    for provider in AgentProvider::ALL {
        let bridge = if !settings.hooks_on(provider) {
            None
        } else if let Some(bridge) = clis
            .bridge
            .as_deref()
            .filter(|_| in_use(clis, provider, launched, checkout, workspace))
        {
            Some(bridge)
        } else {
            continue;
        };
        let written =
            crate::agent_hooks::configure_matching(checkout, identity, provider, bridge).is_ok();
        // In a linked worktree Codex reads the main checkout's. Only inside
        // the workspace, which is all the person trusted.
        if provider == AgentProvider::Codex
            && let Some(main) = crate::agent_hooks::main_checkout(checkout)
            && main.starts_with(workspace)
        {
            let _ = crate::agent_hooks::configure(&main, provider, bridge);
        }
        codex |= provider == AgentProvider::Codex && written && bridge.is_some();
    }
    codex
}

impl TrustHandle {
    /// What the terminals started from now on set their checkouts up for.
    pub(crate) fn set_agent_clis(&self, clis: AgentClis) {
        *self
            .inner
            .agent_clis
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = clis;
    }

    /// Whether the person left `provider` on.
    pub(crate) fn hooks_on(&self, provider: AgentProvider) -> bool {
        self.inner.settings.hooks_on(provider)
    }

    /// The agents with their own config folder in `checkout` or in the
    /// workspace root.
    pub(crate) async fn configured_agents(
        &self,
        checkout: Option<String>,
    ) -> Result<Vec<AgentProvider>, TrustError> {
        self.process_work_with_capacity(true, move |inner, _| {
            let root = inner._endpoint.paths().workspace();
            AgentProvider::ALL
                .into_iter()
                .filter(|&provider| {
                    let folder = crate::agent_hooks::folder(provider);
                    let used = |root: &Path| root.join(folder).is_dir();
                    used(root)
                        || checkout
                            .as_deref()
                            .is_some_and(|path| used(Path::new(path)))
                })
                .collect()
        })
        .await
    }
}
