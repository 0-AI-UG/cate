//! Which agents work with Cate, the computer's choice, and which of them a
//! checkout is set up for.
use super::{TrustError, TrustHandle};
use cate_model::AgentProvider;
use std::path::Path;

impl TrustHandle {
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
