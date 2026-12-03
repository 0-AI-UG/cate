use cate_model::AgentProvider;
use cate_protocol::{Message, Reply, RpcError, RpcErrorCode, RpcMethod, skill_rpc as rpc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillCatalogMutation {
    Install(rpc::CatalogSkillTarget),
    Update(rpc::CatalogSkillTarget),
    Remove(rpc::InstalledCatalogSkill),
    InstallBundled(rpc::BundledSkillTarget),
    UpdateBundled(rpc::BundledSkillTarget),
    RemoveBundled(rpc::BundledSkillTarget),
}

#[derive(Debug, PartialEq, Eq)]
pub enum SkillCatalogMutationResponse {
    Installed(rpc::CatalogSkillInstallation),
    Updated(rpc::CatalogSkillInstallation),
    Removed(rpc::BundledSkillRemoval),
    InstalledBundled(rpc::BundledSkillInstallation),
    UpdatedBundled(rpc::BundledSkillInstallation),
    RemovedBundled(rpc::BundledSkillRemoval),
}

impl SkillCatalogMutation {
    fn request(&self, id: u64) -> Option<Message> {
        match self {
            Self::Install(target) if target.valid() => rpc::InstallCatalog::request(id, target),
            Self::Update(target) if target.valid() => rpc::UpdateCatalog::request(id, target),
            Self::Remove(target) if target.valid() => rpc::RemoveCatalog::request(id, target),
            Self::InstallBundled(target) if target.valid() => {
                rpc::InstallBundled::request(id, target)
            }
            Self::UpdateBundled(target) if target.valid() => {
                rpc::UpdateBundled::request(id, target)
            }
            Self::RemoveBundled(target) if target.valid() => {
                rpc::RemoveBundled::request(id, target)
            }
            _ => return None,
        }
        .ok()
    }

    fn decode(&self, value: serde_json::Value) -> Option<SkillCatalogMutationResponse> {
        use SkillCatalogMutationResponse as Response;
        match self {
            Self::Install(target) => {
                let result = rpc::InstallCatalog::decode_output(value).ok()?;
                catalog_installation_matches(target, &result).then_some(Response::Installed(result))
            }
            Self::Update(target) => {
                let result = rpc::UpdateCatalog::decode_output(value).ok()?;
                catalog_installation_matches(target, &result).then_some(Response::Updated(result))
            }
            Self::Remove(_) => rpc::RemoveCatalog::decode_output(value)
                .ok()
                .map(Response::Removed),
            Self::InstallBundled(target) => {
                let result = rpc::InstallBundled::decode_output(value).ok()?;
                bundled_installation_matches(target, &result)
                    .then_some(Response::InstalledBundled(result))
            }
            Self::UpdateBundled(target) => {
                let result = rpc::UpdateBundled::decode_output(value).ok()?;
                bundled_installation_matches(target, &result)
                    .then_some(Response::UpdatedBundled(result))
            }
            Self::RemoveBundled(_) => rpc::RemoveBundled::decode_output(value)
                .ok()
                .map(Response::RemovedBundled),
        }
    }
}

fn catalog_installation_matches(
    target: &rpc::CatalogSkillTarget,
    result: &rpc::CatalogSkillInstallation,
) -> bool {
    result.target.id == target.id
        && result.target.provider == target.provider
        && result.target.valid()
        && result.commit.len() == 40
        && result.commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        && entry_matches(target.provider, &result.target.directory, &result.entry)
}

fn bundled_installation_matches(
    target: &rpc::BundledSkillTarget,
    result: &rpc::BundledSkillInstallation,
) -> bool {
    result.id == target.id
        && result.provider == target.provider
        && target
            .id
            .strip_prefix(rpc::BUNDLED_SKILL_ID_PREFIX)
            .is_some_and(|directory| entry_matches(target.provider, directory, &result.entry))
}

fn entry_matches(provider: AgentProvider, directory: &str, entry: &str) -> bool {
    entry
        == format!(
            "{}/{directory}/SKILL.md",
            provider.definition().project_skills
        )
}

/// A workspace connection owns catalog changes independently of the browsed page.
/// Connection loss retires the request without replay and retains its outcome.
#[derive(Default)]
pub(super) struct SkillCatalogMutations {
    next: u64,
    queued: Option<(u64, Message, SkillCatalogMutation)>,
    pending: Option<(u64, SkillCatalogMutation)>,
    cancel: Option<u64>,
    result: Option<Result<SkillCatalogMutationResponse, RpcError>>,
}

impl SkillCatalogMutations {
    pub(super) fn queue(&mut self, mutation: SkillCatalogMutation) -> bool {
        if self.queued.is_some() || self.pending.is_some() || self.result.is_some() {
            return false;
        }
        let Some(id) = self.next.checked_add(1) else {
            return false;
        };
        let Some(message) = mutation.request(id) else {
            return false;
        };
        self.next = id;
        self.queued = Some((id, message, mutation));
        true
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (id, message, mutation) = self.queued.take()?;
        self.pending = Some((id, mutation));
        Some(message)
    }

    pub(super) fn take_result(&mut self) -> Option<Result<SkillCatalogMutationResponse, RpcError>> {
        self.result.take()
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        if !matches!(self.pending, Some((expected, _)) if expected == id) {
            return;
        }
        let (_, mutation) = self.pending.take().expect("matched catalog mutation");
        self.result = Some(match reply {
            Reply::Ok(value) => mutation.decode(value).ok_or_else(|| RpcError {
                code: RpcErrorCode::Internal,
                message: "Could not confirm the skill change from the runtime reply.".into(),
            }),
            Reply::Error(error) => Err(error),
        });
    }

    pub(super) fn expire(&mut self, id: u64) {
        if matches!(self.pending, Some((expected, _)) if expected == id) {
            self.pending = None;
            self.cancel = Some(id);
            self.result = Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: "Timed out before the runtime confirmed the skill change.".into(),
            }));
        }
    }

    pub(super) fn disconnect(&mut self) {
        let message = if self.pending.take().is_some() {
            Some("The workspace disconnected before confirming the skill change.")
        } else if self.queued.take().is_some() {
            Some("The workspace disconnected before sending the skill change.")
        } else {
            None
        };
        self.cancel = None;
        if let Some(message) = message {
            self.result = Some(Err(RpcError {
                code: RpcErrorCode::Cancelled,
                message: message.into(),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> rpc::CatalogSkillTarget {
        rpc::CatalogSkillTarget {
            id: "remote/fixture".into(),
            provider: AgentProvider::Codex,
        }
    }

    fn installed() -> rpc::CatalogSkillInstallation {
        let target = target();
        rpc::CatalogSkillInstallation {
            target: rpc::InstalledCatalogSkill {
                id: target.id,
                provider: target.provider,
                directory: "fixture".into(),
            },
            commit: "a".repeat(40),
            entry: format!(
                "{}/fixture/SKILL.md",
                target.provider.definition().project_skills
            ),
            reused: false,
        }
    }

    #[test]
    fn skill_catalog_mutation_preserves_results_and_fences_foreign_targets() {
        let mut mutations = SkillCatalogMutations::default();
        assert!(mutations.queue(SkillCatalogMutation::Install(target())));
        assert!(matches!(
            mutations.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == rpc::INSTALL_CATALOG
        ));
        assert!(!mutations.queue(SkillCatalogMutation::Update(target())));

        let mut foreign = installed();
        foreign.target.id = "remote/other".into();
        mutations.receive(1, rpc::InstallCatalog::reply(&foreign).unwrap());
        assert!(matches!(
            mutations.take_result(),
            Some(Err(RpcError {
                code: RpcErrorCode::Internal,
                ..
            }))
        ));

        assert!(mutations.queue(SkillCatalogMutation::Update(target())));
        assert!(matches!(
            mutations.take_request(),
            Some(Message::Request { id: 2, method, .. }) if method == rpc::UPDATE_CATALOG
        ));
        mutations.receive(2, rpc::UpdateCatalog::reply(&installed()).unwrap());
        mutations.disconnect();
        assert_eq!(
            mutations.take_result(),
            Some(Ok(SkillCatalogMutationResponse::Updated(installed())))
        );
    }

    #[test]
    fn skill_catalog_mutation_retirement_reports_unknown_outcome_without_replay() {
        let mut mutations = SkillCatalogMutations::default();
        let target = rpc::BundledSkillTarget {
            id: "cate/fixture".into(),
            provider: AgentProvider::Codex,
        };
        assert!(mutations.queue(SkillCatalogMutation::InstallBundled(target.clone())));
        assert!(matches!(
            mutations.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == rpc::INSTALL_BUNDLED
        ));
        mutations.disconnect();
        assert!(mutations.take_request().is_none());
        assert!(matches!(
            mutations.take_result(),
            Some(Err(RpcError {
                code: RpcErrorCode::Cancelled,
                ..
            }))
        ));

        assert!(mutations.queue(SkillCatalogMutation::RemoveBundled(target)));
        assert!(matches!(
            mutations.take_request(),
            Some(Message::Request { id: 2, method, .. }) if method == rpc::REMOVE_BUNDLED
        ));
        mutations.expire(2);
        assert_eq!(mutations.take_request(), Some(Message::Cancel { id: 2 }));
        mutations.receive(
            2,
            rpc::RemoveBundled::reply(&rpc::BundledSkillRemoval::Removed).unwrap(),
        );
        assert!(matches!(
            mutations.take_result(),
            Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                ..
            }))
        ));
    }
}
