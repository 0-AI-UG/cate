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
    /// The agent the latest skill operation targets.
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
    /// The remaining updates of one "Update installed copies", last first.
    rest: Vec<Work>,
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
        if !screen.trusted || screen.busy.is_some() || selection.id != id {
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
        if let Some(selection) = &mut screen.selected {
            selection.provider = Some(provider);
        }
        screen.inventory = None;
        screen.outcome = None;
        screen.busy = Some(operation.pending());
    }

    /// Updates every installed copy of the selected skill from its source,
    /// one agent after another.
    pub fn update_all(&mut self, screen: &mut Screen, id: &str) {
        let Some(selection) = screen
            .selected
            .clone()
            .filter(|selection| selection.id == id)
        else {
            return;
        };
        let Some(epoch) = self.epoch.clone() else {
            return;
        };
        if !screen.trusted || screen.busy.is_some() {
            return;
        }
        use rpc::CatalogInstallationTarget::{Bundled, External};
        let mut works: Vec<_> = AgentProvider::ALL
            .into_iter()
            .filter(|provider| screen.can_update(&selection, *provider))
            .filter_map(|provider| {
                let command = match screen.target(id, provider).flatten()? {
                    Bundled(target) => SkillCatalogMutation::UpdateBundled(target.clone()),
                    External(_) => SkillCatalogMutation::Update(rpc::CatalogSkillTarget {
                        id: id.to_owned(),
                        provider,
                    }),
                };
                Some(Work {
                    epoch: epoch.clone(),
                    operation: Operation::Update,
                    command,
                })
            })
            .collect();
        works.reverse();
        let Some(first) = works.pop() else {
            return;
        };
        self.queued = Some(first);
        self.rest = works;
        screen.inventory = None;
        screen.outcome = None;
        screen.busy = Some(Operation::Update.pending());
    }

    pub fn observe(&mut self, screen: &mut Screen, epoch: Option<&EpochId>, trusted: bool) {
        screen.trusted = trusted;
        if let Some(epoch) = epoch
            && self.epoch.as_ref() != Some(epoch)
        {
            if self.epoch.is_some() {
                screen.close();
                self.rest.clear();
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
        if self.pending.is_none() && self.queued.is_none() {
            self.queued = self.rest.pop();
        }
        if let Some(work) = self.queued.take() {
            if screen.trusted
                && self.epoch.as_ref() == Some(&work.epoch)
                && client.request_skill_catalog_mutation(work.command.clone())
            {
                self.pending = Some(work);
            } else {
                self.rest.clear();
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
        if !self.rest.is_empty() {
            // Later copies of one update keep going; a failure stays shown.
            if let Err(error) = result {
                screen.outcome = Some(Err(match screen.outcome.take() {
                    Some(Err(previous)) => format!("{previous}\n{}", error.message),
                    _ => error.message,
                }));
            }
            return;
        }
        let failed = match screen.outcome.take() {
            Some(Err(previous)) => Some(previous),
            _ => None,
        };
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
        screen.outcome = Some(match (failed, result) {
            (Some(previous), Err(error)) => Err(format!("{previous}\n{error}")),
            (Some(previous), Ok(_)) => Err(previous),
            (None, result) => result,
        });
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
    fn skill_catalog_updates_and_removes_the_selected_provider_copy() {
        let id = "example/skill";
        let codex = AgentProvider::Codex;
        let claude = AgentProvider::ClaudeCode;
        let target = |provider, directory: &str| rpc::InstalledCatalogSkill {
            id: id.into(),
            provider,
            directory: directory.into(),
        };
        let codex_copy = target(codex, "codex-example");
        let codex_target = rpc::CatalogInstallationTarget::External(codex_copy.clone());
        let inventory = rpc::CatalogInstallationsSnapshot {
            id: id.into(),
            targets: vec![
                rpc::CatalogInstallationTarget::External(target(claude, "claude-example")),
                codex_target.clone(),
            ],
        };
        assert!(inventory.valid());
        let mut screen = Screen {
            selected: Some(Selection {
                id: id.into(),
                title: "Example skill".into(),
                origin: rpc::SkillCatalogOrigin::Curated,
                provider: Some(codex),
            }),
            inventory: Some(Ok(inventory.clone())),
            ..Screen::default()
        };
        let mut mutations = Mutations::default();
        mutations.observe(&mut screen, Some(&EpochId::new("catalog").unwrap()), true);
        assert_eq!(screen.installed(id, codex), Some(true));
        assert_eq!(screen.installed(id, claude), Some(true));

        mutations.request(
            &mut screen,
            id.into(),
            codex,
            Operation::Update,
            Some(&codex_target),
        );
        let work = mutations.queued.take().unwrap();
        assert!(
            matches!(work.command, SkillCatalogMutation::Update(ref target)
            if target.id == id && target.provider == codex)
        );
        let entry = ".codex/skills/codex-example/SKILL.md";
        mutations.complete(
            &mut screen,
            work,
            Ok(SkillCatalogMutationResponse::Updated(
                rpc::CatalogSkillInstallation {
                    target: codex_copy.clone(),
                    commit: "a".repeat(40),
                    entry: entry.into(),
                    reused: false,
                },
            )),
        );
        assert_eq!(screen.outcome, Some(Ok(format!("Updated at {entry}"))));

        screen.inventory = Some(Ok(inventory));
        mutations.request(
            &mut screen,
            id.into(),
            codex,
            Operation::Remove,
            Some(&codex_target),
        );
        assert!(
            matches!(mutations.queued.unwrap().command, SkillCatalogMutation::Remove(target)
            if target == codex_copy)
        );
    }

    #[test]
    fn updating_installed_copies_updates_each_agent_in_turn_and_keeps_failures() {
        let id = "example/skill";
        let (claude, codex) = (AgentProvider::ClaudeCode, AgentProvider::Codex);
        let target = |provider| {
            rpc::CatalogInstallationTarget::External(rpc::InstalledCatalogSkill {
                id: id.into(),
                provider,
                directory: format!("{}-example", provider.as_str()),
            })
        };
        let mut screen = Screen {
            selected: Some(Selection {
                id: id.into(),
                title: "Example skill".into(),
                origin: rpc::SkillCatalogOrigin::Curated,
                provider: None,
            }),
            inventory: Some(Ok(rpc::CatalogInstallationsSnapshot {
                id: id.into(),
                targets: vec![target(claude), target(codex)],
            })),
            ..Screen::default()
        };
        let mut mutations = Mutations::default();
        mutations.observe(&mut screen, Some(&EpochId::new("catalog").unwrap()), true);
        mutations.update_all(&mut screen, "example/other");
        assert!(mutations.queued.is_none());

        mutations.update_all(&mut screen, id);
        assert_eq!(screen.busy, Some("Updating skill…"));
        let updated = |work: &Work| match &work.command {
            SkillCatalogMutation::Update(target) if target.id == id => target.provider,
            _ => panic!("expected a catalog update"),
        };
        let first = mutations.queued.take().unwrap();
        assert_eq!(updated(&first), claude);
        mutations.complete(
            &mut screen,
            first,
            Err(RpcError {
                code: cate_protocol::RpcErrorCode::Internal,
                message: "network down".into(),
            }),
        );
        assert_eq!(screen.busy, Some("Updating skill…"));
        let second = mutations.rest.pop().unwrap();
        assert_eq!(updated(&second), codex);
        mutations.complete(
            &mut screen,
            second,
            Ok(SkillCatalogMutationResponse::Updated(
                rpc::CatalogSkillInstallation {
                    target: rpc::InstalledCatalogSkill {
                        id: id.into(),
                        provider: codex,
                        directory: "codex-example".into(),
                    },
                    commit: "a".repeat(40),
                    entry: ".codex/skills/codex-example/SKILL.md".into(),
                    reused: false,
                },
            )),
        );
        assert_eq!(screen.busy, None);
        assert_eq!(screen.outcome, Some(Err("network down".into())));
    }

    #[test]
    fn skill_catalog_surfaces_the_selected_install_failure() {
        let id = "example/skill";
        let provider = AgentProvider::ClaudeCode;
        let mut screen = Screen {
            selected: Some(Selection {
                id: id.into(),
                title: "Example skill".into(),
                origin: rpc::SkillCatalogOrigin::Curated,
                provider: Some(provider),
            }),
            inventory: Some(Ok(rpc::CatalogInstallationsSnapshot {
                id: id.into(),
                targets: Vec::new(),
            })),
            ..Screen::default()
        };
        let mut mutations = Mutations::default();
        mutations.observe(&mut screen, Some(&EpochId::new("catalog").unwrap()), true);
        mutations.request(&mut screen, id.into(), provider, Operation::Install, None);
        let work = mutations.queued.take().unwrap();
        assert!(
            matches!(work.command, SkillCatalogMutation::Install(ref target)
            if target.id == id && target.provider == provider)
        );
        assert_eq!(screen.busy, Some("Installing skill…"));

        mutations.complete(
            &mut screen,
            work,
            Err(RpcError {
                code: cate_protocol::RpcErrorCode::Internal,
                message: "disk full".into(),
            }),
        );
        assert_eq!(screen.outcome, Some(Err("disk full".into())));
        assert_eq!(screen.busy, None);
        assert_eq!(screen.selected.unwrap().provider, Some(provider));
    }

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
