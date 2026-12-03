use cate_desktop::{LocalReconnectSession, SkillCatalogMutation, SkillCatalogMutationResponse};
use cate_model::{AgentProvider, EpochId};
use cate_protocol::{RpcError, skill_rpc as rpc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::native_ui) enum Operation {
    Install,
    Update,
    Remove,
}

impl Operation {
    fn pending(self) -> &'static str {
        match self {
            Self::Install => "Installing skill…",
            Self::Update => "Updating skill…",
            Self::Remove => "Removing skill…",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Selection {
    pub id: String,
    pub title: String,
    pub origin: rpc::SkillCatalogOrigin,
    pub provider: Option<AgentProvider>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Screen {
    pub selected: Option<Selection>,
    pub trusted: bool,
    pub busy: Option<&'static str>,
    pub outcome: Option<Result<String, String>>,
    pub inventory: Option<Result<rpc::CatalogInstallationsSnapshot, String>>,
}

impl Screen {
    pub(super) fn target(
        &self,
        id: &str,
        provider: AgentProvider,
    ) -> Option<Option<&rpc::CatalogInstallationTarget>> {
        if !self.trusted
            || self.busy.is_some()
            || self
                .selected
                .as_ref()
                .is_none_or(|selected| selected.id != id)
        {
            return None;
        }
        let inventory = self.inventory.as_ref()?.as_ref().ok()?;
        (inventory.id == id).then(|| {
            inventory
                .targets
                .iter()
                .find(|target| target.provider() == provider)
        })
    }

    #[cfg(test)]
    pub fn installed(&self, id: &str, provider: AgentProvider) -> Option<bool> {
        self.target(id, provider).map(|target| target.is_some())
    }

    pub fn can_update(&self, selection: &Selection, provider: AgentProvider) -> bool {
        match self.target(&selection.id, provider).flatten() {
            Some(rpc::CatalogInstallationTarget::Bundled(_)) => {
                selection.origin == rpc::SkillCatalogOrigin::Bundled
            }
            Some(rpc::CatalogInstallationTarget::External(_)) => {
                selection.origin != rpc::SkillCatalogOrigin::Bundled
            }
            None => false,
        }
    }

    pub fn select(&mut self, entry: &rpc::SkillCatalogEntry) {
        self.inventory = None;
        self.selected = Some(Selection {
            id: entry.id.clone(),
            title: entry.name.clone(),
            origin: entry.origin,
            provider: None,
        });
    }

    pub fn close(&mut self) {
        self.selected = None;
        self.inventory = None;
    }
}

#[derive(Default)]
pub(super) struct Mutations {
    epoch: Option<EpochId>,
    queued: Option<Work>,
    pending: Option<Work>,
}

struct Work {
    epoch: EpochId,
    operation: Operation,
    command: SkillCatalogMutation,
}

impl Mutations {
    pub fn request(
        &mut self,
        screen: &mut Screen,
        id: String,
        provider: AgentProvider,
        operation: Operation,
        expected: Option<&rpc::CatalogInstallationTarget>,
    ) {
        let Some(selection) = &screen.selected else {
            return;
        };
        let Some(epoch) = self.epoch.clone() else {
            return;
        };
        if !screen.trusted
            || screen.busy.is_some()
            || selection.id != id
            || selection.provider != Some(provider)
        {
            return;
        }
        let Some(target) = screen.target(&id, provider) else {
            return;
        };
        if target != expected {
            return;
        }
        use rpc::CatalogInstallationTarget::{Bundled, External};
        let command = match (target, operation) {
            (None, Operation::Install) if selection.origin == rpc::SkillCatalogOrigin::Bundled => {
                SkillCatalogMutation::InstallBundled(rpc::BundledSkillTarget { id, provider })
            }
            (None, Operation::Install) => {
                SkillCatalogMutation::Install(rpc::CatalogSkillTarget { id, provider })
            }
            (Some(Bundled(target)), Operation::Update)
                if screen.can_update(selection, provider) =>
            {
                SkillCatalogMutation::UpdateBundled(target.clone())
            }
            (Some(External(_)), Operation::Update) if screen.can_update(selection, provider) => {
                SkillCatalogMutation::Update(rpc::CatalogSkillTarget { id, provider })
            }
            (Some(Bundled(target)), Operation::Remove) => {
                SkillCatalogMutation::RemoveBundled(target.clone())
            }
            (Some(External(target)), Operation::Remove) => {
                SkillCatalogMutation::Remove(target.clone())
            }
            _ => return,
        };
        self.queued = Some(Work {
            epoch,
            operation,
            command,
        });
        screen.inventory = None;
        screen.outcome = None;
        screen.busy = Some(operation.pending());
    }

    pub fn observe(&mut self, screen: &mut Screen, epoch: Option<&EpochId>, trusted: bool) {
        screen.trusted = trusted;
        if let Some(epoch) = epoch
            && self.epoch.as_ref() != Some(epoch)
        {
            if self.epoch.is_some() {
                screen.close();
                if self.queued.take().is_some() || self.pending.take().is_some() {
                    screen.busy = None;
                    screen.outcome = Some(Err(
                        "The workspace runtime changed during the skill operation.".into(),
                    ));
                }
            }
            self.epoch = Some(epoch.clone());
        }
    }

    pub fn step(&mut self, screen: &mut Screen, client: &mut LocalReconnectSession) {
        if let Some(result) = client.take_skill_catalog_mutation_reply()
            && let Some(work) = self.pending.take()
        {
            self.complete(screen, work, result);
        }
        if let Some(work) = self.queued.take() {
            if screen.trusted
                && self.epoch.as_ref() == Some(&work.epoch)
                && client.request_skill_catalog_mutation(work.command.clone())
            {
                self.pending = Some(work);
            } else {
                screen.busy = None;
                screen.outcome = Some(Err(
                    "The workspace could not start this skill operation.".into()
                ));
            }
        }
    }

    fn complete(
        &self,
        screen: &mut Screen,
        work: Work,
        result: Result<SkillCatalogMutationResponse, RpcError>,
    ) {
        screen.busy = None;
        if self.epoch.as_ref() != Some(&work.epoch) {
            screen.outcome = Some(Err(
                "The workspace runtime changed during the skill operation.".into(),
            ));
            return;
        }
        let result = result.map_err(|error| error.message).map(|response| {
            use SkillCatalogMutationResponse as Response;
            match response {
                Response::Installed(result) | Response::Updated(result) => {
                    install_notice(work.operation, &result.entry, result.reused)
                }
                Response::InstalledBundled(result) | Response::UpdatedBundled(result) => {
                    install_notice(work.operation, &result.entry, result.reused)
                }
                Response::Removed(result) | Response::RemovedBundled(result) => match result {
                    rpc::BundledSkillRemoval::Removed => "Skill removed.",
                    rpc::BundledSkillRemoval::RemovedKeepingLocalEntries => {
                        "Skill removed. Local files were kept."
                    }
                    rpc::BundledSkillRemoval::AlreadyUnmanaged => {
                        "No managed installation was found."
                    }
                }
                .into(),
            }
        });
        screen.outcome = Some(result);
    }
}

fn install_notice(operation: Operation, entry: &str, reused: bool) -> String {
    if reused {
        format!("Already current at {entry}")
    } else if operation == Operation::Update {
        format!("Updated at {entry}")
    } else {
        format!("Installed at {entry}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_catalog_mutation_requires_current_selection_and_live_inventory() {
        let epoch = EpochId::new("first-epoch").unwrap();
        let next_epoch = EpochId::new("next-epoch").unwrap();
        let provider = AgentProvider::Codex;
        let id = "example/skill";
        let mut screen = Screen {
            selected: Some(Selection {
                id: id.into(),
                title: "Example".into(),
                origin: rpc::SkillCatalogOrigin::Curated,
                provider: Some(provider),
            }),
            ..Screen::default()
        };
        let mut mutations = Mutations::default();
        mutations.observe(&mut screen, Some(&epoch), false);
        mutations.request(&mut screen, id.into(), provider, Operation::Install, None);
        assert!(mutations.queued.is_none());

        mutations.observe(&mut screen, Some(&epoch), true);
        mutations.request(
            &mut screen,
            "example/stale".into(),
            provider,
            Operation::Install,
            None,
        );
        mutations.request(
            &mut screen,
            id.into(),
            AgentProvider::Pi,
            Operation::Install,
            None,
        );
        mutations.request(&mut screen, id.into(), provider, Operation::Remove, None);
        mutations.request(&mut screen, id.into(), provider, Operation::Install, None);
        assert!(mutations.queued.is_none());

        screen.inventory = Some(Ok(rpc::CatalogInstallationsSnapshot {
            id: id.into(),
            targets: Vec::new(),
        }));
        assert_eq!(screen.installed(id, provider), Some(false));
        mutations.request(&mut screen, id.into(), provider, Operation::Install, None);
        let work = mutations.queued.take().unwrap();
        assert!(
            matches!(&work.command, SkillCatalogMutation::Install(target)
            if target.id == id && target.provider == provider)
        );
        let target = rpc::InstalledCatalogSkill {
            id: id.into(),
            provider,
            directory: "managed-directory".into(),
        };
        mutations.complete(
            &mut screen,
            work,
            Ok(SkillCatalogMutationResponse::Installed(
                rpc::CatalogSkillInstallation {
                    target: target.clone(),
                    commit: "a".repeat(40),
                    entry: ".codex/skills/managed-directory/SKILL.md".into(),
                    reused: false,
                },
            )),
        );
        assert_eq!(screen.installed(id, provider), None);
        mutations.request(&mut screen, id.into(), provider, Operation::Remove, None);
        assert!(mutations.queued.is_none());

        screen.inventory = Some(Ok(rpc::CatalogInstallationsSnapshot {
            id: id.into(),
            targets: vec![rpc::CatalogInstallationTarget::External(target.clone())],
        }));
        assert_eq!(screen.installed(id, provider), Some(true));
        let stale = rpc::CatalogInstallationTarget::External(rpc::InstalledCatalogSkill {
            directory: "previous-directory".into(),
            ..target.clone()
        });
        mutations.request(
            &mut screen,
            id.into(),
            provider,
            Operation::Remove,
            Some(&stale),
        );
        assert!(mutations.queued.is_none());
        let expected = rpc::CatalogInstallationTarget::External(target.clone());
        mutations.request(
            &mut screen,
            id.into(),
            provider,
            Operation::Remove,
            Some(&expected),
        );
        let work = mutations.queued.take().unwrap();
        assert!(
            matches!(&work.command, SkillCatalogMutation::Remove(installed) if installed == &target)
        );
        mutations.observe(&mut screen, Some(&next_epoch), true);
        mutations.complete(
            &mut screen,
            work,
            Ok(SkillCatalogMutationResponse::Removed(
                rpc::BundledSkillRemoval::Removed,
            )),
        );
        assert!(screen.selected.is_none());
        assert_eq!(screen.installed(id, provider), None);
        assert!(matches!(screen.outcome, Some(Err(_))));
    }
}
