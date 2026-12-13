use super::{BundledSkills, Publication, installed_ownership};
use cate_foundation::{ConfinedFileWriter, DirectoryEntryKind};
use cate_model::AgentProvider;
use cate_protocol::{RpcError, RpcErrorCode, skill_rpc::BundledSkillTarget};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SeedIntent {
    Wanted,
    Removed,
}

impl SeedIntent {
    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Wanted => b"wanted-v1\n",
            Self::Removed => b"removed-v1\n",
        }
    }
}

fn state_path(target: &BundledSkillTarget) -> PathBuf {
    let name = target
        .id
        .strip_prefix(cate_protocol::skill_rpc::BUNDLED_SKILL_ID_PREFIX)
        .expect("validated skill ID");
    state_directory(target.provider).join(name)
}

fn state_directory(provider: AgentProvider) -> PathBuf {
    Path::new(".cate/bundled-skill-seeds").join(provider.as_str())
}

fn tracked_targets(writer: &ConfinedFileWriter) -> Vec<BundledSkillTarget> {
    let mut targets = Vec::new();
    for provider in AgentProvider::ALL {
        let Ok(mut listing) = writer.list_unaliased(&state_directory(provider)) else {
            continue;
        };
        let max = cate_protocol::file_rpc::MAX_DIRECTORY_ENTRIES;
        let Ok(page) = listing.next_page(max, max * 255) else {
            continue;
        };
        if !page.complete {
            continue;
        }
        targets.extend(page.entries.into_iter().filter_map(|entry| {
            if entry.kind != DirectoryEntryKind::File {
                return None;
            }
            let name = entry.name.into_string().ok()?;
            let target = BundledSkillTarget {
                id: format!(
                    "{}{name}",
                    cate_protocol::skill_rpc::BUNDLED_SKILL_ID_PREFIX
                ),
                provider,
            };
            target.valid().then_some(target)
        }));
    }
    targets.sort_unstable_by(|left, right| {
        (&left.id, left.provider.as_str()).cmp(&(&right.id, right.provider.as_str()))
    });
    targets
}

fn state_error() -> RpcError {
    RpcError {
        code: RpcErrorCode::Conflict,
        message: "skill seeding state could not be verified".into(),
    }
}

fn read_intent(writer: &ConfinedFileWriter, path: &Path) -> Result<Option<SeedIntent>, RpcError> {
    match writer.read_unaliased(path, 32) {
        Ok(bytes) if bytes == SeedIntent::Wanted.bytes() => Ok(Some(SeedIntent::Wanted)),
        Ok(bytes) if bytes == SeedIntent::Removed.bytes() => Ok(Some(SeedIntent::Removed)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(state_error()),
    }
}

pub(super) fn was_removed(
    writer: &ConfinedFileWriter,
    target: &BundledSkillTarget,
) -> Result<bool, RpcError> {
    Ok(read_intent(writer, &state_path(target))? == Some(SeedIntent::Removed))
}

pub(super) fn set_intent(
    writer: &ConfinedFileWriter,
    target: &BundledSkillTarget,
    next: SeedIntent,
) -> Result<(), RpcError> {
    let path = state_path(target);
    let previous = read_intent(writer, &path)?;
    if previous != Some(next) {
        writer
            .replace_if_matches(&path, previous.map(SeedIntent::bytes), next.bytes())
            .map_err(|_| state_error())?;
    }
    Ok(())
}

/// The agent's project folder (`.claude`, `.codex`) says it is used here.
pub(super) fn has_tool_directory(
    writer: &ConfinedFileWriter,
    provider: AgentProvider,
) -> Result<bool, RpcError> {
    let directory = Path::new(provider.definition().project_skills)
        .parent()
        .expect("provider skill path has a tool directory");
    writer
        .has_unaliased_directory(directory)
        .map_err(super::installation_error)
}

impl BundledSkills {
    pub(crate) async fn reconcile(self: &Arc<Self>, trust: &crate::TrustHandle) {
        if !trust.current().trusted {
            return;
        }
        self.seed(trust).await;
        let storage = trust.skill_state_directory().to_owned();
        let _ = trust
            .write_project_skill(false, move |root, writer| {
                let targets = tracked_targets(&writer);
                if !targets.is_empty() {
                    super::mirror::reconcile(root, &writer, targets);
                }
                super::mirror::reconcile_catalogs(root, &storage, &writer, None);
                Ok(())
            })
            .await;
    }

    async fn seed(self: &Arc<Self>, trust: &crate::TrustHandle) {
        if self.skills.is_empty() || !trust.current().trusted {
            return;
        }
        let catalog = self.clone();
        let _ = trust
            .write_project_skill(true, move |_, writer| {
                for id in catalog.skills.keys() {
                    for provider in AgentProvider::ALL {
                        let target = BundledSkillTarget {
                            id: id.clone(),
                            provider,
                        };
                        if target.valid() {
                            // A local conflict for one provider must not stop other targets.
                            let _ = catalog.seed_target(&writer, target);
                        }
                    }
                }
                Ok(())
            })
            .await;
    }

    fn seed_target(
        &self,
        writer: &ConfinedFileWriter,
        target: BundledSkillTarget,
    ) -> Result<(), RpcError> {
        let intent = read_intent(writer, &state_path(&target))?;
        if intent == Some(SeedIntent::Removed) {
            return Ok(());
        }
        let name = target
            .id
            .strip_prefix(cate_protocol::skill_rpc::BUNDLED_SKILL_ID_PREFIX)
            .expect("validated skill ID");
        let provider = Path::new(target.provider.definition().project_skills);
        let destination = provider.join(name);
        if installed_ownership(writer, &destination, &target)?.is_some() {
            self.install(writer, target, Publication::Update)?;
            return Ok(());
        }

        // Managed under another directory name: that copy is the installed one.
        if !super::mirror::catalog::managed(writer, &target.id, target.provider)?.is_empty() {
            return Ok(());
        }

        let legacy = if intent.is_none() {
            super::legacy::legacy_seed_intent(writer, &target).map_err(|_| state_error())?
        } else {
            None
        };
        if legacy == Some(SeedIntent::Removed) {
            return set_intent(writer, &target, SeedIntent::Removed);
        }
        let directory_exists = |path| {
            writer
                .has_unaliased_directory(path)
                .map_err(super::installation_error)
        };
        if legacy == Some(SeedIntent::Wanted) && directory_exists(&destination)? {
            self.adopt_legacy(writer, target.clone())?;
            self.install(writer, target, Publication::Update)?;
            return Ok(());
        }

        if intent.is_none() && legacy.is_none() && !has_tool_directory(writer, target.provider)? {
            return Ok(());
        }
        if directory_exists(&destination)? {
            return Ok(());
        }
        set_intent(writer, &target, SeedIntent::Wanted)?;
        self.install(writer, target, Publication::New)?;
        Ok(())
    }
}
