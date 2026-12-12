use super::{TrustError, TrustHandle};
use cate_foundation::{JsonStore, StoreError};
use cate_model::{AgentHookMode, AgentProvider, EpochId};
use cate_protocol::agent_rpc::{HookModeChange, HookPolicyCursor, HookPolicySnapshot};
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    /// Catalog `agentHookInjection`; a missing provider is `auto`.
    #[serde(rename = "agentHookInjection", deserialize_with = "known_agents")]
    overrides: BTreeMap<AgentProvider, AgentHookMode>,
}

/// The entry of an agent Cate no longer supports is left out; the choices for
/// the others stay.
fn known_agents<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<AgentProvider, AgentHookMode>, D::Error> {
    let stored = BTreeMap::<String, AgentHookMode>::deserialize(deserializer)?;
    Ok(AgentProvider::ALL
        .into_iter()
        .filter_map(|provider| Some((provider, *stored.get(provider.as_str())?)))
        .collect())
}

pub(super) struct Preferences {
    store: JsonStore<Stored>,
    stored: Option<Stored>,
    revision: u64,
    last: Option<HookModeChange>,
}

impl Preferences {
    pub(super) fn load(path: &Path) -> Result<Self, StoreError> {
        let mut store = JsonStore::new(path, 4096, |stored: &Stored| {
            stored.format == 1
                && stored
                    .overrides
                    .values()
                    .all(|mode| *mode != AgentHookMode::Auto)
        })?;
        let stored = store.load_strict()?;
        Ok(Self {
            store,
            stored,
            revision: 0,
            last: None,
        })
    }

    fn verify(&self) -> Result<(), TrustError> {
        let persisted = self.store.read_only().map_err(|_| TrustError::Storage)?;
        if persisted != self.stored {
            return Err(TrustError::Conflict);
        }
        Ok(())
    }

    pub(super) fn mode(&self, provider: AgentProvider) -> Result<AgentHookMode, TrustError> {
        self.verify()?;
        Ok(self
            .stored
            .as_ref()
            .and_then(|stored| stored.overrides.get(&provider))
            .copied()
            .unwrap_or_default())
    }

    fn snapshot(&self, epoch: EpochId) -> HookPolicySnapshot {
        HookPolicySnapshot {
            cursor: HookPolicyCursor {
                epoch,
                revision: self.revision,
            },
            overrides: self
                .stored
                .as_ref()
                .map(|stored| stored.overrides.clone())
                .unwrap_or_default(),
        }
    }

    fn set(
        &mut self,
        epoch: EpochId,
        request: HookModeChange,
    ) -> Result<HookPolicySnapshot, TrustError> {
        self.verify()?;
        let snapshot = self.snapshot(epoch.clone());
        if self.last.as_ref() == Some(&request) {
            return Ok(snapshot);
        }
        if request.expected != snapshot.cursor {
            return Err(TrustError::Conflict);
        }
        let mut overrides = snapshot.overrides.clone();
        match request.mode {
            AgentHookMode::Auto => {
                overrides.remove(&request.provider);
            }
            mode => {
                overrides.insert(request.provider, mode);
            }
        }
        if overrides == snapshot.overrides {
            return Ok(snapshot);
        }
        let revision = self.revision.checked_add(1).ok_or(TrustError::Exhausted)?;
        let stored = Stored {
            format: 1,
            overrides,
        };
        self.store.save(&stored).map_err(|error| match error {
            StoreError::Conflict => TrustError::Conflict,
            _ => TrustError::Storage,
        })?;
        self.revision = revision;
        self.stored = Some(stored);
        self.last = Some(request);
        Ok(self.snapshot(epoch))
    }
}

impl TrustHandle {
    pub async fn agent_hook_policy(&self) -> Result<HookPolicySnapshot, TrustError> {
        self.process_work(|inner, state| {
            state.agent_hooks.verify()?;
            Ok(state.agent_hooks.snapshot(inner._endpoint.epoch().clone()))
        })
        .await?
    }

    /// The agents a start in `checkout` can give a prompt (legacy
    /// `evaluateAgentCliHooks`): their hooks are on, or set to Auto with the
    /// agent's own folder in the checkout or the workspace root.
    pub(crate) async fn hook_ready_agents(
        &self,
        checkout: Option<String>,
    ) -> Result<Vec<AgentProvider>, TrustError> {
        self.process_work_with_capacity(true, move |inner, state| {
            let root = inner._endpoint.paths().workspace();
            let mut ready = Vec::new();
            for provider in AgentProvider::ALL {
                let folder = crate::agent_hooks::folder(provider);
                let used = |root: &Path| root.join(folder).is_dir();
                if match state.agent_hooks.mode(provider)? {
                    AgentHookMode::On => true,
                    AgentHookMode::Off => false,
                    AgentHookMode::Auto => {
                        used(root)
                            || checkout
                                .as_deref()
                                .is_some_and(|path| used(Path::new(path)))
                    }
                } {
                    ready.push(provider);
                }
            }
            Ok(ready)
        })
        .await?
    }

    pub async fn set_agent_hook_mode(
        &self,
        request: HookModeChange,
    ) -> Result<HookPolicySnapshot, TrustError> {
        self.process_work(move |inner, state| {
            state
                .agent_hooks
                .set(inner._endpoint.epoch().clone(), request)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn a_choice_for_a_former_agent_does_not_lose_the_others() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let path = fixture.root().join("agent-hook-policy.json");
        std::fs::write(
            &path,
            br#"{"format":1,"agentHookInjection":{"codex":"off","grok":"on","kiro":"off"}}"#,
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut preferences = Preferences::load(&path).unwrap();
        assert_eq!(
            preferences.mode(AgentProvider::Codex).unwrap(),
            AgentHookMode::Off
        );
        let epoch = EpochId::new("epoch-a").unwrap();
        let change = HookModeChange {
            expected: HookPolicyCursor {
                epoch: epoch.clone(),
                revision: 0,
            },
            provider: AgentProvider::Pi,
            mode: AgentHookMode::Off,
        };
        let saved = preferences.set(epoch, change).unwrap();
        assert_eq!(
            saved.overrides,
            BTreeMap::from([
                (AgentProvider::Codex, AgentHookMode::Off),
                (AgentProvider::Pi, AgentHookMode::Off),
            ])
        );
    }

    #[test]
    fn hook_injection_is_stored_under_its_catalog_key() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let path = fixture.root().join("agent-hook-policy.json");
        let mut preferences = Preferences::load(&path).unwrap();
        let epoch = EpochId::new("epoch-a").unwrap();
        preferences
            .set(
                epoch.clone(),
                HookModeChange {
                    expected: HookPolicyCursor { epoch, revision: 0 },
                    provider: AgentProvider::Codex,
                    mode: AgentHookMode::Off,
                },
            )
            .unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"format": 1, "agentHookInjection": {"codex": "off"}})
        );
        let reloaded = Preferences::load(&path).unwrap();
        assert_eq!(
            reloaded.mode(AgentProvider::Codex).unwrap(),
            AgentHookMode::Off
        );
        std::fs::write(&path, br#"{"format":1,"overrides":{}}"#).unwrap();
        assert!(Preferences::load(&path).is_err());
    }
}
