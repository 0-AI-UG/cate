use crate::{RuntimeEndpoint, runtime_rpc::Freeze};
use cate_foundation::{JsonStore, StoreError};
use cate_model::settings::SettingsTable;
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, runtime_rpc as rpc};
use cate_transport::RpcRequest;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, sync::Arc, time::Duration};
use tokio::sync::{Mutex, watch};

const KEEP_RUNNING_WHILE: &str = "keepRunningWhile";

/// Stored as the catalog key `keepRunningWhile`: `always` is
/// always-available, `agents`, `commands` and `clients` are the idle
/// activity. A hand-edited file keeps each valid key: an unknown key is
/// ignored and an invalid value takes the catalog default. Only an unknown
/// format rejects the file.
#[derive(Clone, Serialize, Deserialize)]
#[serde(from = "Value", into = "Value")]
struct Stored {
    format: u32,
    always_available: bool,
    activity: rpc::LifetimeActivity,
}

impl From<Value> for Stored {
    fn from(value: Value) -> Self {
        let table = SettingsTable::workspace();
        let keep = value
            .get(KEEP_RUNNING_WHILE)
            .filter(|keep| table.validate(KEEP_RUNNING_WHILE, keep))
            .cloned()
            .or_else(|| table.default_value(KEEP_RUNNING_WHILE))
            .unwrap_or_default();
        let has = |item: &str| {
            keep.as_array()
                .is_some_and(|items| items.iter().any(|value| value == item))
        };
        Self {
            format: value
                .get("format")
                .and_then(Value::as_u64)
                .and_then(|format| u32::try_from(format).ok())
                .unwrap_or(0),
            always_available: has("always"),
            activity: rpc::LifetimeActivity {
                agents: has("agents"),
                commands: has("commands"),
                clients: has("clients"),
            },
        }
    }
}

impl From<Stored> for Value {
    fn from(stored: Stored) -> Self {
        let keep: Vec<&str> = [
            (stored.activity.agents, "agents"),
            (stored.activity.commands, "commands"),
            (stored.activity.clients, "clients"),
            (stored.always_available, "always"),
        ]
        .into_iter()
        .filter_map(|(on, item)| on.then_some(item))
        .collect();
        serde_json::json!({ "format": stored.format, KEEP_RUNNING_WHILE: keep })
    }
}

#[derive(PartialEq, Eq)]
enum Change {
    Always(rpc::LifetimeChange),
    Activity(rpc::LifetimeActivityChange),
}

struct Writer {
    store: JsonStore<Stored>,
    last: Option<Change>,
    stopping: bool,
}

#[derive(Clone)]
pub(crate) struct LifetimeSettings {
    // A canceled RPC leaves its actual blocking writer responsible for the lease.
    _endpoint: Arc<RuntimeEndpoint>,
    writer: Arc<Mutex<Writer>>,
    state: watch::Sender<rpc::LifetimeSnapshot>,
}

impl LifetimeSettings {
    pub(crate) async fn open(endpoint: Arc<RuntimeEndpoint>) -> io::Result<Self> {
        tokio::task::spawn_blocking(move || {
            let mut store = settings_store(&endpoint)?;
            let stored = store.load_strict().map_err(io::Error::other)?;
            let (state, _) = watch::channel(rpc::LifetimeSnapshot {
                epoch: endpoint.epoch().clone(),
                revision: 0,
                always_available: stored
                    .as_ref()
                    .is_some_and(|stored| stored.always_available),
                activity: stored
                    .map_or_else(rpc::LifetimeActivity::default, |stored| stored.activity),
            });
            Ok(Self {
                _endpoint: endpoint,
                writer: Arc::new(Mutex::new(Writer {
                    store,
                    last: None,
                    stopping: false,
                })),
                state,
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<rpc::LifetimeSnapshot> {
        self.state.subscribe()
    }

    pub(crate) async fn drive_disk(&self) -> io::Result<()> {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.refresh_external().await?;
        }
    }

    /// A successful observation holds the same writer lock as a command. It
    /// waits for another holder: an expired idle grace that met the poll of
    /// `drive_disk` here would otherwise start again in full.
    /// A fresh store keeps missing or invalid reads from changing its baseline.
    pub(crate) async fn refresh_external(&self) -> io::Result<bool> {
        let mut writer = self.writer.clone().lock_owned().await;
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            if writer.stopping {
                return Ok(false);
            }
            let mut store = settings_store(&owner._endpoint)?;
            let Ok(Some(external)) = store.load_strict() else {
                return Ok(true);
            };
            let mut next = owner.state.borrow().clone();
            if next.always_available == external.always_available
                && next.activity == external.activity
            {
                writer.store = store;
                return Ok(true);
            }
            next.revision = next
                .revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("workspace lifetime revision exhausted"))?;
            next.always_available = external.always_available;
            next.activity = external.activity;
            writer.store = store;
            writer.last = None;
            owner.state.send_replace(next);
            Ok(true)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) fn freeze_idle(
        &self,
        freeze: impl FnOnce(rpc::LifetimeActivity) -> io::Result<Freeze>,
    ) -> io::Result<Freeze> {
        let Ok(mut writer) = self.writer.try_lock() else {
            return Ok(Freeze::LockHeld);
        };
        let policy = self.state.borrow();
        if policy.always_available {
            return Ok(Freeze::Refused);
        }
        let frozen = freeze(policy.activity)?;
        writer.stopping |= frozen == Freeze::Frozen;
        Ok(frozen)
    }

    async fn set(&self, change: Change) -> Result<rpc::LifetimeSnapshot, RpcError> {
        let mut writer = self.writer.clone().try_lock_owned().map_err(|_| {
            error(
                RpcErrorCode::ResourceExhausted,
                "workspace settings publication is busy",
            )
        })?;
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            if writer.stopping {
                return Err(error(RpcErrorCode::Gone, "workspace is stopping"));
            }
            let current = owner.state.borrow().clone();
            if writer.last.as_ref() == Some(&change) {
                return Ok(current);
            }
            let mut next = current.clone();
            let (epoch, expected_revision) = match &change {
                Change::Always(change) => {
                    next.always_available = change.always_available;
                    (&change.epoch, change.expected_revision)
                }
                Change::Activity(change) => {
                    next.activity = change.activity;
                    (&change.epoch, change.expected_revision)
                }
            };
            if *epoch != current.epoch || expected_revision != current.revision {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "workspace lifetime policy changed",
                ));
            }
            if next == current {
                return Ok(current);
            }
            next.revision = current.revision.checked_add(1).ok_or_else(|| {
                error(
                    RpcErrorCode::ResourceExhausted,
                    "workspace lifetime revision exhausted",
                )
            })?;
            writer
                .store
                .save(&Stored {
                    format: 1,
                    always_available: next.always_available,
                    activity: next.activity,
                })
                .map_err(|failure| {
                    if matches!(failure, StoreError::Conflict) {
                        error(
                            RpcErrorCode::Conflict,
                            "workspace settings changed outside the runtime",
                        )
                    } else {
                        error(
                            RpcErrorCode::Internal,
                            "workspace settings could not be persisted",
                        )
                    }
                })?;
            writer.last = Some(change);
            owner.state.send_replace(next.clone());
            Ok(next)
        })
        .await
        .map_err(|_| error(RpcErrorCode::Internal, "workspace settings worker failed"))?
    }
    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        match rpc::Call::decode(request.method, request.params) {
            Ok(rpc::Call::LifetimePolicy(())) => {
                reply::<rpc::LifetimePolicy>(Ok(self.state.borrow().clone()))
            }
            Ok(rpc::Call::SetAlwaysAvailable(change)) => {
                reply::<rpc::SetAlwaysAvailable>(self.set(Change::Always(change)).await)
            }
            Ok(rpc::Call::SetLifetimeActivity(change)) => {
                reply::<rpc::SetLifetimeActivity>(self.set(Change::Activity(change)).await)
            }
            Ok(rpc::Call::PollLifetimePolicy(after)) => {
                reply::<rpc::PollLifetimePolicy>(self.poll(after).await)
            }
            Ok(_) => unreachable!("lifetime dispatch"),
            Err(error) => Reply::Error(error),
        }
    }

    async fn poll(&self, after: rpc::LifetimeCursor) -> Result<rpc::LifetimeSnapshot, RpcError> {
        let mut updates = self.subscribe();
        let snapshot = updates.borrow_and_update().clone();
        if after.epoch != snapshot.epoch || after.revision < snapshot.revision {
            return Ok(snapshot);
        }
        if after.revision > snapshot.revision {
            return Err(error(
                RpcErrorCode::Conflict,
                "lifetime policy revision is ahead of the runtime",
            ));
        }
        if let Ok(Err(_)) = tokio::time::timeout(Duration::from_secs(25), updates.changed()).await {
            return Err(error(
                RpcErrorCode::Gone,
                "workspace settings owner stopped",
            ));
        }
        Ok(updates.borrow().clone())
    }
}

fn settings_store(endpoint: &RuntimeEndpoint) -> io::Result<JsonStore<Stored>> {
    JsonStore::new(
        &endpoint.paths().directory().join("settings.json"),
        4096,
        |value: &Stored| value.format == 1,
    )
    .map_err(io::Error::other)
}

fn reply<M: RpcMethod<Output = rpc::LifetimeSnapshot>>(
    result: Result<rpc::LifetimeSnapshot, RpcError>,
) -> Reply {
    match result {
        Ok(snapshot) => M::reply(&snapshot).expect("lifetime policy serializes"),
        Err(error) => Reply::Error(error),
    }
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};
    use tokio::time::Instant;

    const EVERY_ACTIVITY: rpc::LifetimeActivity = rpc::LifetimeActivity {
        agents: true,
        commands: true,
        clients: true,
    };

    #[test]
    fn lifetime_settings_decode_supported_triggers_independently_of_order() {
        for (triggers, always, agents, commands, clients) in [
            (
                &["clients", "commands", "agents"][..],
                false,
                true,
                true,
                true,
            ),
            (
                &["agents", "commands", "clients"][..],
                false,
                true,
                true,
                true,
            ),
            (&["always"][..], true, false, false, false),
            (&["agents", "always"][..], true, true, false, false),
            (&["clients"][..], false, false, false, true),
            (&["commands"][..], false, false, true, false),
            (&[][..], false, false, false, false),
        ] {
            let stored: Stored = serde_json::from_value(serde_json::json!({
                "format": 1,
                "keepRunningWhile": triggers,
            }))
            .unwrap();
            assert_eq!(stored.format, 1);
            assert_eq!(stored.always_available, always, "{triggers:?}");
            assert_eq!(
                stored.activity,
                rpc::LifetimeActivity {
                    agents,
                    commands,
                    clients
                },
                "{triggers:?}"
            );
        }
    }

    #[test]
    #[ignore = "gap: runtime-lifetime-command-only-rejects-agent"]
    fn legacy_lifetime_retains_only_the_selected_kind_of_work() {
        use crate::workspace::ProcessLifetime;

        let from_triggers = |trigger| {
            serde_json::from_value::<Stored>(serde_json::json!({
                "format": 1,
                "keepRunningWhile": [trigger],
            }))
            .unwrap()
        };
        let mut command = ProcessLifetime::default();
        command.command_active = true;
        let mut agent = ProcessLifetime::default();
        agent.agent_active = true;

        let agents = from_triggers("agents");
        assert!(!command.retains(agents.activity));
        assert!(agent.retains(agents.activity));

        let commands = from_triggers("commands");
        assert!(command.retains(commands.activity));
        assert!(
            !agent.retains(commands.activity),
            "the command-only policy retained a live agent turn"
        );
    }

    #[test]
    #[ignore = "gap: runtime-availability-agent-only-retention"]
    fn finish_without_commands_still_preserves_agents_separately_from_stop() {
        let stop = serde_json::json!({"format":1,"keepRunningWhile":["clients"]});
        let finish = serde_json::json!({"format":1,"keepRunningWhile":["clients","agents"]});
        let round_trip = |value| {
            let stored: Stored = serde_json::from_value(value).unwrap();
            serde_json::to_value(stored).unwrap()
        };
        let stopped = round_trip(stop.clone());
        assert_eq!(stopped, stop);
        let saved = round_trip(finish);
        assert!(
            saved["keepRunningWhile"]
                .as_array()
                .unwrap()
                .contains(&Value::String("clients".into()))
        );
        assert_ne!(
            saved, stopped,
            "finish without running commands must retain an agent turn, unlike stop"
        );
    }

    #[tokio::test]
    async fn legacy_hand_edited_workspace_settings_keep_valid_keys_beside_unknown_keys() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let path = endpoint.paths().directory().join("settings.json");
        fs::write(
            &path,
            br#"{"format":1,"keepRunningWhile":["agents","commands","clients","always"],"junk":1}"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let settings = LifetimeSettings::open(endpoint)
            .await
            .expect("an unknown setting must not hide valid hand-edited settings");
        let snapshot = settings.subscribe().borrow().clone();
        assert!(snapshot.always_available);
        assert_eq!(snapshot.activity, EVERY_ACTIVITY);
    }

    #[tokio::test]
    async fn an_invalid_hand_edited_key_takes_its_default_beside_valid_keys() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let path = endpoint.paths().directory().join("settings.json");
        let edited = br#"{"format":1,"keepRunningWhile":["agents","sometimes"]}"#;
        fs::write(&path, edited).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let settings = LifetimeSettings::open(endpoint).await.unwrap();
        let snapshot = settings.subscribe().borrow().clone();
        assert!(!snapshot.always_available);
        assert_eq!(snapshot.activity, rpc::LifetimeActivity::default());
        assert_eq!(fs::read(&path).unwrap(), edited);
    }

    #[tokio::test(start_paused = true)]
    async fn unchanged_policy_returns_its_snapshot_at_the_heartbeat() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let path = endpoint.paths().directory().join("settings.json");
        fs::write(
            &path,
            br#"{"format":1,"keepRunningWhile":["agents","commands","clients","always"]}"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let settings = LifetimeSettings::open(endpoint).await.unwrap();
        let initial = settings.state.borrow().clone();
        assert!(initial.always_available);
        assert_eq!(initial.activity, EVERY_ACTIVITY);
        let start = Instant::now();
        assert_eq!(settings.poll(initial.cursor()).await.unwrap(), initial);
        assert_eq!(start.elapsed(), Duration::from_secs(25));
    }

    #[tokio::test]
    async fn an_expired_idle_grace_waits_for_a_running_settings_poll() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let settings = LifetimeSettings::open(Arc::new(config.acquire_local_endpoint().unwrap()))
            .await
            .unwrap();
        let freeze = || settings.freeze_idle(|_| Ok(Freeze::Frozen));

        let polling = settings.writer.clone().lock_owned().await;
        let observed = settings.refresh_external();
        tokio::pin!(observed);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut observed)
                .await
                .is_err()
        );
        assert_eq!(freeze().unwrap(), Freeze::LockHeld);
        drop(polling);
        assert!(observed.await.unwrap());

        let polling = settings.writer.clone().lock_owned().await;
        let (frozen, ()) =
            tokio::join!(crate::runtime_rpc::freeze_past_locks(freeze), async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                drop(polling);
            });
        assert!(frozen.unwrap());
        assert!(!settings.refresh_external().await.unwrap());
    }

    #[tokio::test]
    async fn external_validation_keeps_policy_and_refreshes_an_equivalent_write_baseline() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let path = endpoint.paths().directory().join("settings.json");
        fs::write(
            &path,
            br#"{"format":1,"keepRunningWhile":["agents","commands","clients","always"]}"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let settings = LifetimeSettings::open(endpoint).await.unwrap();
        let initial = settings.state.borrow().clone();
        let disable = rpc::LifetimeChange {
            epoch: initial.epoch.clone(),
            expected_revision: initial.revision,
            always_available: false,
        };
        let invalid = br#"{"format":2,"keepRunningWhile":[]}"#;
        fs::write(&path, invalid).unwrap();
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(*settings.state.borrow(), initial);
        assert_eq!(fs::read(&path).unwrap(), invalid);
        assert_eq!(
            settings
                .set(Change::Always(disable.clone()))
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::Conflict
        );

        fs::remove_file(&path).unwrap();
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(*settings.state.borrow(), initial);
        assert_eq!(
            settings
                .set(Change::Always(disable.clone()))
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::Conflict
        );
        assert!(!path.exists());

        fs::write(
            &path,
            br#"{ "format": 1, "keepRunningWhile": ["commands", "clients", "agents", "always"] }"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(*settings.state.borrow(), initial);
        let next = settings.set(Change::Always(disable)).await.unwrap();
        assert_eq!(next.revision, initial.revision + 1);
        assert!(!next.always_available);
        let stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"format": 1, "keepRunningWhile": ["agents", "commands", "clients"]})
        );
    }
}
