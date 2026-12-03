use super::{TrustError, TrustHandle};
use cate_foundation::{JsonStore, StoreError};
use cate_model::EpochId;
use cate_protocol::cli_rpc::*;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The policy as flat catalog keys (`cliEnabled`, `cliPanelReadEnabled`, ...).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    format: u32,
    cli_enabled: bool,
    cli_panel_read_enabled: bool,
    cli_panel_control_enabled: bool,
    cli_canvas_read_enabled: bool,
    cli_canvas_control_enabled: bool,
    cli_terminal_read_enabled: bool,
    cli_terminal_input_enabled: bool,
    cli_browser_read_enabled: bool,
    cli_browser_control_enabled: bool,
    cli_editor_read_enabled: bool,
    cli_editor_control_enabled: bool,
    cli_agent_read_enabled: bool,
    cli_agent_control_enabled: bool,
    cli_notification_read_enabled: bool,
    cli_notification_control_enabled: bool,
    cli_browser_passwords_enabled: bool,
    cli_skill_install_enabled: bool,
}
impl Stored {
    fn new(policy: &CliPolicy) -> Self {
        Self {
            format: 1,
            cli_enabled: policy.enabled,
            cli_panel_read_enabled: policy.panels.read,
            cli_panel_control_enabled: policy.panels.control,
            cli_canvas_read_enabled: policy.canvas.read,
            cli_canvas_control_enabled: policy.canvas.control,
            cli_terminal_read_enabled: policy.terminal.read,
            cli_terminal_input_enabled: policy.terminal.control,
            cli_browser_read_enabled: policy.browser.read,
            cli_browser_control_enabled: policy.browser.control,
            cli_editor_read_enabled: policy.editor.read,
            cli_editor_control_enabled: policy.editor.control,
            cli_agent_read_enabled: policy.agent.read,
            cli_agent_control_enabled: policy.agent.control,
            cli_notification_read_enabled: policy.notification.read,
            cli_notification_control_enabled: policy.notification.control,
            cli_browser_passwords_enabled: policy.passwords,
            cli_skill_install_enabled: policy.skills,
        }
    }
    fn policy(&self) -> CliPolicy {
        let area = |read, control| AreaPolicy { read, control };
        CliPolicy {
            enabled: self.cli_enabled,
            panels: area(self.cli_panel_read_enabled, self.cli_panel_control_enabled),
            canvas: area(
                self.cli_canvas_read_enabled,
                self.cli_canvas_control_enabled,
            ),
            terminal: area(
                self.cli_terminal_read_enabled,
                self.cli_terminal_input_enabled,
            ),
            browser: area(
                self.cli_browser_read_enabled,
                self.cli_browser_control_enabled,
            ),
            editor: area(
                self.cli_editor_read_enabled,
                self.cli_editor_control_enabled,
            ),
            agent: area(self.cli_agent_read_enabled, self.cli_agent_control_enabled),
            notification: area(
                self.cli_notification_read_enabled,
                self.cli_notification_control_enabled,
            ),
            passwords: self.cli_browser_passwords_enabled,
            skills: self.cli_skill_install_enabled,
        }
    }
}
pub(super) struct CliState {
    store: JsonStore<Stored>,
    stored: Option<Stored>,
    revision: u64,
    blocked: bool,
    last: Option<(CliChange, CliSnapshot)>,
}
impl CliState {
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let mut store = JsonStore::new(path, 4096, |s: &Stored| s.format == 1)?;
        let stored = store.load_strict()?;
        Ok(Self {
            store,
            stored,
            revision: 0,
            blocked: false,
            last: None,
        })
    }
    pub fn snapshot(&mut self, epoch: EpochId) -> CliSnapshot {
        if !self.blocked && !matches!(self.store.read_only(), Ok(value) if value == self.stored) {
            self.blocked = true;
        }
        CliSnapshot {
            cursor: CliCursor {
                epoch,
                revision: self.revision,
            },
            policy: self.stored.as_ref().map(Stored::policy).unwrap_or_default(),
            health: if self.blocked {
                CliHealth::Blocked
            } else {
                CliHealth::Ready
            },
        }
    }
    fn change(&mut self, epoch: EpochId, request: CliChange) -> Result<CliSnapshot, TrustError> {
        let current = self.snapshot(epoch);
        if current.health != CliHealth::Ready {
            return Err(TrustError::Storage);
        }
        if let Some((previous, reply)) = &self.last
            && previous == &request
        {
            return Ok(reply.clone());
        }
        if request.expected != current.cursor {
            return Err(TrustError::Conflict);
        }
        if request.policy == current.policy {
            return Ok(current);
        }
        let Some(revision) = self.revision.checked_add(1) else {
            self.blocked = true;
            return Err(TrustError::Exhausted);
        };
        let stored = Stored::new(&request.policy);
        if self.store.save(&stored).is_err() {
            self.blocked = true;
            return Err(TrustError::Storage);
        }
        self.revision = revision;
        self.stored = Some(stored);
        let reply = self.snapshot(current.cursor.epoch);
        if reply.health != CliHealth::Ready {
            return Err(TrustError::Storage);
        }
        self.last = Some((request, reply.clone()));
        Ok(reply)
    }
}
impl TrustHandle {
    pub async fn cli_snapshot(&self) -> Result<CliSnapshot, TrustError> {
        self.process_work(|inner, state| state.cli.snapshot(inner._endpoint.epoch().clone()))
            .await
    }
    pub async fn change_cli_policy(&self, request: CliChange) -> Result<CliSnapshot, TrustError> {
        self.process_work(move |inner, state| {
            let result = state.cli.change(inner._endpoint.epoch().clone(), request);
            inner.agent_changes.send_replace(());
            result
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, sync::Arc, time::Duration};
    #[test]
    fn canceled_policy_observer_keeps_actual_durable_work_and_exact_receipt() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(15), async {
                    let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("p");
                    std::fs::create_dir(&root).unwrap();
                    let config =
                        crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let owner = Arc::new(config.acquire_local_endpoint().unwrap())
                        .open_trust()
                        .await
                        .unwrap();
                    let handle = owner.handle();
                    let initial = handle.cli_snapshot().await.unwrap();
                    let mut request = CliChange {
                        expected: initial.cursor,
                        policy: initial.policy,
                    };
                    request.policy.enabled = true;
                    request.policy.panels.read = true;
                    let original = request.clone();
                    let worker = handle.clone();
                    let (entered, entry) = std::sync::mpsc::channel();
                    let (release, released) = std::sync::mpsc::channel();
                    let observer = tokio::spawn(async move {
                        worker
                            .process_work(move |inner, state| {
                                let result =
                                    state.cli.change(inner._endpoint.epoch().clone(), request);
                                entered.send(()).unwrap();
                                released.recv_timeout(Duration::from_secs(10)).unwrap();
                                result
                            })
                            .await
                    });
                    tokio::task::spawn_blocking(move || {
                        entry.recv_timeout(Duration::from_secs(10)).unwrap()
                    })
                    .await
                    .unwrap();
                    observer.abort();
                    assert!(observer.await.unwrap_err().is_cancelled());
                    assert_eq!(handle.cli_snapshot().await, Err(TrustError::Capacity));
                    release.send(()).unwrap();
                    let observed = loop {
                        match handle.cli_snapshot().await {
                            Err(TrustError::Capacity) => {
                                tokio::time::sleep(Duration::from_millis(2)).await
                            }
                            result => break result.unwrap(),
                        }
                    };
                    assert_eq!(observed.policy, original.policy);
                    assert_eq!(observed.cursor.revision, 1);
                    assert_eq!(handle.change_cli_policy(original).await.unwrap(), observed);
                    let stored: serde_json::Value = serde_json::from_slice(
                        &std::fs::read(config.runtime.directory().join("cli-policy.json")).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(stored["cliEnabled"], true);
                    assert_eq!(stored["cliPanelReadEnabled"], true);
                    assert_eq!(stored["cliTerminalInputEnabled"], false);
                    assert!(stored.get("policy").is_none());
                    owner.shutdown().await.unwrap();
                })
                .await
                .unwrap();
            });
    }
    #[test]
    fn policy_revision_exhaustion_blocks_cli_without_wrapping_or_rewriting_evidence() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let path = fixture.root().join("policy.json");
        let epoch = EpochId::new("e").unwrap();
        let mut state = CliState::load(&path).unwrap();
        state.revision = u64::MAX;
        let current = state.snapshot(epoch.clone());
        let mut policy = current.policy;
        policy.enabled = true;
        assert_eq!(
            state.change(
                epoch.clone(),
                CliChange {
                    expected: current.cursor,
                    policy
                }
            ),
            Err(TrustError::Exhausted)
        );
        assert_eq!(state.snapshot(epoch).health, CliHealth::Blocked);
        assert!(!path.exists());
    }
}
