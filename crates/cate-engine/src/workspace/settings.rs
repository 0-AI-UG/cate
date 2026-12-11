//! The generic workspace settings service: get, set and subscribe by key.
//!
//! It owns every workspace key of the cate-model catalog without a dedicated
//! runtime owner ([`SettingsTable::workspace_service`]) and stores them by
//! their catalog names in `workspace-settings.json`. Loading is per key: an
//! unknown or invalid hand-edited key is dropped and the others stay. Each
//! accepted write or outside edit moves the revision by one and records the
//! keys it moved, so a subscriber one revision behind gets only that change.
//! Owners that act on a key, such as caller admission on the `cli*` policy or
//! terminals on `terminalScrollback`, read it through a [`SettingsView`].
//!
//! A corrupt or unreadable file fails closed: it moves aside as quarantine
//! evidence, the workspace warns, and every `cli*` API permission area is
//! refused until a valid file is read or written again. A missing file
//! beside retained evidence stays closed too, so a restart never widens
//! access. Other keys keep their per-key recovery or defaults.

use crate::{RuntimeEndpoint, workspace_notifications::WorkspaceNotifications};
use cate_foundation::{JsonStore, Load, StoreError};
use cate_model::{EpochId, settings::SettingsTable};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    cli_rpc::CliPolicy,
    notification_rpc::WorkspaceWarning,
    runtime_rpc::{self as rpc, WorkspaceSettingsCursor, WorkspaceSettingsFeed},
};
use cate_transport::RpcRequest;
use serde_json::{Map, Value};
use std::{io, sync::Arc, time::Duration};
use tokio::sync::{Mutex, watch};

const FILE: &str = "workspace-settings.json";
const MAX_BYTES: usize = 64 * 1024;
const POLL_WAIT: Duration = Duration::from_secs(25);

#[derive(Clone, PartialEq)]
struct State {
    epoch: EpochId,
    revision: u64,
    values: Map<String, Value>,
    /// The keys that moved at `revision`.
    patch: Map<String, Value>,
    /// The file was corrupt or unreadable and has not been valid since.
    sealed: bool,
}

impl State {
    fn snapshot(&self) -> WorkspaceSettingsFeed {
        WorkspaceSettingsFeed::Snapshot {
            epoch: self.epoch.clone(),
            revision: self.revision,
            values: self.values.clone(),
        }
    }

    fn change(&self) -> WorkspaceSettingsFeed {
        WorkspaceSettingsFeed::Change {
            epoch: self.epoch.clone(),
            revision: self.revision,
            patch: self.patch.clone(),
        }
    }

    /// The change since `after` when it is exactly one revision old.
    fn since(&self, after: &WorkspaceSettingsCursor) -> WorkspaceSettingsFeed {
        if after.epoch == self.epoch && after.revision.checked_add(1) == Some(self.revision) {
            self.change()
        } else {
            self.snapshot()
        }
    }

    /// Adopt `values` as the next revision when any key moved.
    fn advance(&self, values: Map<String, Value>) -> Result<Option<Self>, RpcError> {
        let patch: Map<String, Value> = values
            .iter()
            .filter(|(key, value)| self.values.get(*key) != Some(value))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        if patch.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            epoch: self.epoch.clone(),
            revision: self.revision.checked_add(1).ok_or_else(|| {
                error(
                    RpcErrorCode::ResourceExhausted,
                    "workspace settings revision exhausted",
                )
            })?,
            values,
            patch,
            sealed: self.sealed,
        }))
    }
}

/// `values` with every Cate API permission area refused.
fn closed(mut values: Map<String, Value>) -> Map<String, Value> {
    values.extend(CliPolicy::default().to_settings());
    values
}

/// The live settings values for an owner that acts on them.
#[derive(Clone)]
pub struct SettingsView(watch::Receiver<State>);

impl SettingsView {
    /// Catalog defaults that never change, for owners opened without a
    /// workspace settings service.
    #[cfg(test)]
    pub(crate) fn defaults() -> Self {
        let (_, view) = watch::channel(State {
            epoch: EpochId::new("defaults").expect("valid epoch"),
            revision: 0,
            values: SettingsTable::workspace_service().defaults(),
            patch: Map::new(),
            sealed: false,
        });
        Self(view)
    }

    /// The Cate API policy callers are admitted under.
    pub(crate) fn cli_policy(&self) -> CliPolicy {
        CliPolicy::from_settings(&self.0.borrow().values)
    }

    /// The history lines a workspace terminal keeps (`terminalScrollback`).
    pub(crate) fn terminal_scrollback(&self) -> u16 {
        self.0
            .borrow()
            .values
            .get("terminalScrollback")
            .and_then(Value::as_u64)
            .and_then(|lines| u16::try_from(lines).ok())
            .expect("the catalog bounds terminalScrollback")
    }

    /// The `usagePriceOverrides` object: model ID to catalog-shaped rate.
    pub(crate) fn usage_price_overrides(&self) -> Value {
        self.0
            .borrow()
            .values
            .get("usagePriceOverrides")
            .cloned()
            .unwrap_or_default()
    }

    /// Whether relations give agents context (`panelRelationsEnabled`).
    pub(crate) fn panel_relations_enabled(&self) -> bool {
        self.0
            .borrow()
            .values
            .get("panelRelationsEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    /// Whether idle hidden terminals are suspended (`autoSuspendIdleTerminals`).
    pub(crate) fn auto_suspend_idle_terminals(&self) -> bool {
        self.0
            .borrow()
            .values
            .get("autoSuspendIdleTerminals")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    /// The workspace default shell (`defaultShellPath`); empty means the
    /// runtime's resolved shell.
    pub(crate) fn default_shell_path(&self) -> Option<std::path::PathBuf> {
        self.0
            .borrow()
            .values
            .get("defaultShellPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(Into::into)
    }

    /// Wait for the next accepted change. Fails once the service stopped.
    pub(crate) async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.0.changed().await
    }
}

#[derive(Clone)]
pub struct WorkspaceSettings {
    endpoint: Arc<RuntimeEndpoint>,
    store: Arc<Mutex<JsonStore<Value>>>,
    state: watch::Sender<State>,
    warnings: WorkspaceNotifications,
}

impl WorkspaceSettings {
    /// Open with warnings nobody observes, for owners tested on their own.
    pub async fn open(endpoint: Arc<RuntimeEndpoint>) -> io::Result<Self> {
        let warnings = WorkspaceNotifications::new(endpoint.epoch().clone());
        Self::open_reporting(endpoint, warnings).await
    }

    /// Open and publish the quarantine warning to the workspace `warnings`.
    pub(crate) async fn open_reporting(
        endpoint: Arc<RuntimeEndpoint>,
        warnings: WorkspaceNotifications,
    ) -> io::Result<Self> {
        tokio::task::spawn_blocking(move || {
            let mut store = store(&endpoint)?;
            // Unreadable JSON moves aside as quarantine evidence; the
            // workspace opens with defaults and the API areas closed.
            let (stored, sealed) = match store.load().map_err(io::Error::other)? {
                Load::Value(value) => (value, false),
                Load::Missing => (
                    Value::Null,
                    store.has_quarantined_artifact().map_err(io::Error::other)?,
                ),
                Load::Quarantined { .. } => (Value::Null, true),
            };
            let values = SettingsTable::workspace_service().normalize(&stored);
            let (state, _) = watch::channel(State {
                epoch: endpoint.epoch().clone(),
                revision: 0,
                values: if sealed { closed(values) } else { values },
                patch: Map::new(),
                sealed,
            });
            if sealed {
                warnings.publish(WorkspaceWarning::SettingsQuarantined);
            }
            Ok(Self {
                endpoint,
                store: Arc::new(Mutex::new(store)),
                state,
                warnings,
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    pub fn view(&self) -> SettingsView {
        SettingsView(self.state.subscribe())
    }

    /// Adopt outside edits once a second, even without subscribers.
    pub(crate) async fn drive_disk(&self) -> io::Result<()> {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.refresh_external().await?;
        }
    }

    /// Adopt a readable outside edit, per key. Corrupt JSON moves aside as
    /// quarantine evidence and an unreadable file stays in place; both close
    /// the API areas until a valid file is read or written.
    pub(crate) async fn refresh_external(&self) -> io::Result<bool> {
        let Ok(mut current) = self.store.clone().try_lock_owned() else {
            return Ok(false);
        };
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut fresh = store(&owner.endpoint)?;
            let current_values = owner.state.borrow().values.clone();
            let (values, sealed) = match fresh.load() {
                Ok(Load::Value(stored)) => {
                    (SettingsTable::workspace_service().normalize(&stored), false)
                }
                // Removing the file restores nothing while the seal holds.
                Ok(Load::Missing) if owner.state.borrow().sealed => (current_values, true),
                Ok(Load::Missing) => (
                    SettingsTable::workspace_service().normalize(&Value::Null),
                    false,
                ),
                Ok(Load::Quarantined { .. }) => {
                    owner
                        .warnings
                        .publish(WorkspaceWarning::SettingsQuarantined);
                    (closed(current_values), true)
                }
                Err(StoreError::Conflict) => return Ok(false),
                Err(_) => {
                    owner.adopt(closed(current_values), true)?;
                    return Ok(false);
                }
            };
            *current = fresh;
            owner.adopt(values, sealed)?;
            Ok(true)
        })
        .await
        .map_err(io::Error::other)?
    }

    /// Publish `values` as the next revision and record the seal; lifting
    /// the seal withdraws the quarantine warning.
    fn adopt(&self, values: Map<String, Value>, sealed: bool) -> io::Result<()> {
        let next = self
            .state
            .borrow()
            .advance(values)
            .map_err(|failure| io::Error::other(failure.message))?;
        match next {
            Some(mut next) => {
                next.sealed = sealed;
                self.state.send_replace(next);
            }
            None => {
                self.state.send_if_modified(|state| {
                    std::mem::replace(&mut state.sealed, sealed) != sealed
                });
            }
        }
        if !sealed {
            self.warnings.retract(WorkspaceWarning::SettingsQuarantined);
        }
        Ok(())
    }

    pub(crate) async fn set(
        &self,
        change: rpc::WorkspaceSettingChange,
    ) -> Result<WorkspaceSettingsFeed, RpcError> {
        if !SettingsTable::workspace_service().validate(&change.key, &change.value) {
            return Err(error(
                RpcErrorCode::InvalidRequest,
                "not a valid workspace setting",
            ));
        }
        let mut store = self.store.clone().try_lock_owned().map_err(|_| {
            error(
                RpcErrorCode::ResourceExhausted,
                "workspace settings publication is busy",
            )
        })?;
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            let current = owner.state.borrow().clone();
            let mut values = current.values.clone();
            values.insert(change.key, change.value);
            let Some(next) = current.advance(values)? else {
                return Ok(WorkspaceSettingsFeed::Change {
                    epoch: current.epoch,
                    revision: current.revision,
                    patch: Map::new(),
                });
            };
            store
                .save(&Value::Object(next.values.clone()))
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
            // A valid file is on disk again; the closed areas it holds stay.
            let change = next.change();
            owner.adopt(next.values, false).map_err(|_| {
                error(
                    RpcErrorCode::Internal,
                    "workspace settings revision exhausted",
                )
            })?;
            Ok(change)
        })
        .await
        .map_err(|_| error(RpcErrorCode::Internal, "workspace settings worker failed"))?
    }

    /// Grant `policy` through the `cli*` settings.
    #[cfg(test)]
    pub(crate) async fn set_cli_policy(&self, policy: &CliPolicy) {
        for (key, value) in policy.to_settings() {
            self.set(rpc::WorkspaceSettingChange { key, value })
                .await
                .expect("valid CLI policy setting");
        }
    }

    async fn poll(
        &self,
        after: WorkspaceSettingsCursor,
    ) -> Result<WorkspaceSettingsFeed, RpcError> {
        let mut updates = self.state.subscribe();
        let current = updates.borrow_and_update().clone();
        if after.epoch == current.epoch && after.revision > current.revision {
            return Err(error(
                RpcErrorCode::Conflict,
                "workspace settings revision is ahead of the runtime",
            ));
        }
        if after.epoch != current.epoch || after.revision < current.revision {
            return Ok(current.since(&after));
        }
        if let Ok(Err(_)) = tokio::time::timeout(POLL_WAIT, updates.changed()).await {
            return Err(error(
                RpcErrorCode::Gone,
                "workspace settings owner stopped",
            ));
        }
        Ok(updates.borrow().since(&after))
    }

    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        match rpc::Call::decode(request.method, request.params) {
            Ok(rpc::Call::WorkspaceSettings(())) => {
                reply::<rpc::WorkspaceSettings>(Ok(self.state.borrow().snapshot()))
            }
            Ok(rpc::Call::SetWorkspaceSetting(change)) => {
                reply::<rpc::SetWorkspaceSetting>(self.set(change).await)
            }
            Ok(rpc::Call::PollWorkspaceSettings(after)) => {
                reply::<rpc::PollWorkspaceSettings>(self.poll(after).await)
            }
            Ok(_) => unreachable!("workspace settings dispatch"),
            Err(error) => Reply::Error(error),
        }
    }
}

fn store(endpoint: &RuntimeEndpoint) -> io::Result<JsonStore<Value>> {
    JsonStore::new(&endpoint.paths().directory().join(FILE), MAX_BYTES, |_| {
        true
    })
    .map_err(io::Error::other)
}

fn reply<M: RpcMethod<Output = WorkspaceSettingsFeed>>(
    result: Result<WorkspaceSettingsFeed, RpcError>,
) -> Reply {
    match result {
        Ok(feed) => M::reply(&feed).expect("workspace settings serialize"),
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
    use serde_json::json;
    use std::{
        fs,
        future::Future,
        os::unix::fs::PermissionsExt,
        path::Path,
        pin::Pin,
        task::{Context, Waker},
    };

    struct Fixture {
        _run: TestRun,
        endpoint: Arc<RuntimeEndpoint>,
    }

    impl Fixture {
        fn new() -> Self {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = run.root().join("project");
            fs::create_dir(&project).unwrap();
            let config = crate::EngineConfig::new(&project, &run.root().join("d")).unwrap();
            let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
            Self {
                _run: run,
                endpoint,
            }
        }

        fn path(&self) -> std::path::PathBuf {
            self.endpoint.paths().directory().join(FILE)
        }

        fn write(&self, bytes: &[u8]) {
            fs::write(self.path(), bytes).unwrap();
            fs::set_permissions(self.path(), fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn set(key: &str, value: Value) -> rpc::WorkspaceSettingChange {
        rpc::WorkspaceSettingChange {
            key: key.into(),
            value,
        }
    }

    fn values(feed: &WorkspaceSettingsFeed) -> &Map<String, Value> {
        match feed {
            WorkspaceSettingsFeed::Snapshot { values, .. } => values,
            WorkspaceSettingsFeed::Change { patch, .. } => patch,
        }
    }

    fn pending(future: Pin<&mut impl Future>) -> bool {
        future
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    }

    #[tokio::test]
    async fn the_browser_homepage_persists_by_its_catalog_name_and_publishes_one_change() {
        let fixture = Fixture::new();
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        let initial = settings.state.borrow().snapshot();
        assert_eq!(values(&initial)["browserHomepage"], json!(""));
        assert_eq!(
            values(&initial).len(),
            SettingsTable::workspace_service().keys().count()
        );

        let changed = settings
            .set(set("browserHomepage", json!("https://example.test/")))
            .await
            .unwrap();
        assert_eq!(
            changed,
            WorkspaceSettingsFeed::Change {
                epoch: initial.cursor().epoch.clone(),
                revision: 1,
                patch: [("browserHomepage".into(), json!("https://example.test/"))]
                    .into_iter()
                    .collect(),
            }
        );
        let stored: Value = serde_json::from_slice(&fs::read(fixture.path()).unwrap()).unwrap();
        assert_eq!(stored["browserHomepage"], json!("https://example.test/"));
        // A subscriber one revision behind gets only the change; an older or
        // foreign cursor gets the full snapshot.
        assert_eq!(settings.poll(initial.cursor()).await.unwrap(), changed);
        let foreign = WorkspaceSettingsCursor {
            epoch: EpochId::new("other").unwrap(),
            revision: 0,
        };
        assert!(matches!(
            settings.poll(foreign).await.unwrap(),
            WorkspaceSettingsFeed::Snapshot { revision: 1, .. }
        ));
        // Setting the same value again changes nothing.
        let same = settings
            .set(set("browserHomepage", json!("https://example.test/")))
            .await
            .unwrap();
        assert_eq!(values(&same).len(), 0);
        assert_eq!(same.cursor().revision, 1);

        drop(settings);
        let reopened = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        assert_eq!(
            values(&reopened.state.borrow().snapshot())["browserHomepage"],
            json!("https://example.test/")
        );
    }

    #[tokio::test]
    async fn distinct_workspace_edits_publish_one_patch_each_and_skip_duplicate_writes() {
        let fixture = Fixture::new();
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        let initial = settings.state.borrow().snapshot();
        let revision_zero = initial.cursor();
        assert_eq!(revision_zero.revision, 0);
        assert_eq!(values(&initial)["browserHomepage"], json!(""));
        assert_eq!(values(&initial)["panelRelationsEnabled"], json!(true));

        let homepage = set("browserHomepage", json!("https://example.test/"));
        let (write, first) =
            tokio::join!(settings.set(homepage.clone()), settings.poll(revision_zero));
        let first = first.unwrap();
        assert_eq!(write.unwrap(), first);
        let revision_one = first.cursor();
        assert_eq!(revision_one.revision, 1);
        assert_eq!(
            values(&first),
            json!({"browserHomepage": "https://example.test/"})
                .as_object()
                .unwrap()
        );

        let unchanged = settings.set(homepage).await.unwrap();
        assert_eq!(unchanged.cursor(), revision_one);
        assert!(values(&unchanged).is_empty());

        let (write, second) = tokio::join!(
            settings.set(set("panelRelationsEnabled", json!(false))),
            settings.poll(revision_one),
        );
        let second = second.unwrap();
        assert_eq!(write.unwrap(), second);
        assert_eq!(second.cursor().revision, 2);
        assert_eq!(
            values(&second),
            json!({"panelRelationsEnabled": false}).as_object().unwrap()
        );
    }

    #[tokio::test]
    async fn the_catalog_refuses_unknown_invalid_and_typed_keys() {
        let fixture = Fixture::new();
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        for change in [
            set("browserSearchEngine", json!("altavista")),
            set("browserHomepage", json!(7)),
            set("noSuchSetting", json!(true)),
            set("cliEnabled", json!("yes")),
            set("keepRunningWhile", json!(["always"])),
            set("uiScale", json!(1.0)),
        ] {
            let refused = settings.set(change).await.unwrap_err();
            assert_eq!(refused.code, RpcErrorCode::InvalidRequest);
        }
        assert_eq!(settings.state.borrow().revision, 0);
        assert!(!fixture.path().exists());
    }

    #[tokio::test]
    async fn a_fresh_workspace_admits_callers_under_the_catalog_policy() {
        let fixture = Fixture::new();
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        let view = settings.view();
        let policy = view.cli_policy();
        assert_eq!(
            policy,
            CliPolicy::from_settings(&SettingsTable::workspace().defaults())
        );
        assert!(policy.enabled && policy.panels.control && policy.skills);
        assert!(!policy.passwords && !policy.terminal.control);
        settings
            .set(set("cliTerminalInputEnabled", json!(true)))
            .await
            .unwrap();
        assert!(view.cli_policy().terminal.control);
        let stored: Value = serde_json::from_slice(&fs::read(fixture.path()).unwrap()).unwrap();
        assert_eq!(stored["cliTerminalInputEnabled"], json!(true));
    }

    #[tokio::test]
    async fn hand_edits_keep_valid_keys_and_publish_while_running() {
        let fixture = Fixture::new();
        fixture.write(
            br#"{"browserHomepage":"https://a.test/","browserSearchEngine":"nope","junk":1}"#,
        );
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        let initial = settings.state.borrow().snapshot();
        assert_eq!(
            values(&initial)["browserHomepage"],
            json!("https://a.test/")
        );
        assert_eq!(values(&initial)["browserSearchEngine"], json!("google"));

        fixture.write(br#"{"browserHomepage":"https://b.test/","panelRelationsEnabled":false}"#);
        assert!(settings.refresh_external().await.unwrap());
        let change = settings.poll(initial.cursor()).await.unwrap();
        assert_eq!(change.cursor().revision, 1);
        assert_eq!(
            Value::Object(values(&change).clone()),
            json!({"browserHomepage": "https://b.test/", "panelRelationsEnabled": false})
        );
        // An unchanged file publishes nothing; the next write takes the new
        // baseline without a conflict.
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(settings.state.borrow().revision, 1);
        settings
            .set(set("closeWorktreePanelsOnDelete", json!(false)))
            .await
            .unwrap();
        let stored: Value = serde_json::from_slice(&fs::read(fixture.path()).unwrap()).unwrap();
        assert_eq!(stored["browserHomepage"], json!("https://b.test/"));
        assert_eq!(stored["closeWorktreePanelsOnDelete"], json!(false));
    }

    #[tokio::test]
    async fn settings_poll_ignores_a_disk_echo_and_releases_a_cancelled_observer() {
        let fixture = Fixture::new();
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        let local = settings
            .set(set("browserHomepage", json!("https://local.test/")))
            .await
            .unwrap();
        let cursor = local.cursor();
        let mut observing = Box::pin(settings.poll(cursor.clone()));
        assert!(pending(observing.as_mut()));
        assert_eq!(settings.state.receiver_count(), 1);
        fixture.write(&fs::read(fixture.path()).unwrap());
        assert!(settings.refresh_external().await.unwrap());
        assert!(
            pending(observing.as_mut()),
            "a file echo advanced the live observer"
        );
        assert_eq!(settings.state.borrow().revision, cursor.revision);
        fixture.write(br#"{"browserHomepage":"https://external.test/"}"#);
        assert!(settings.refresh_external().await.unwrap());
        let external = observing.await.unwrap();
        assert_eq!(settings.state.receiver_count(), 0);
        assert_eq!(
            external,
            WorkspaceSettingsFeed::Change {
                epoch: cursor.epoch,
                revision: cursor.revision + 1,
                patch: json!({"browserHomepage": "https://external.test/"})
                    .as_object()
                    .unwrap()
                    .clone(),
            }
        );

        let mut cancelled = Box::pin(settings.poll(external.cursor()));
        assert!(pending(cancelled.as_mut()));
        assert_eq!(settings.state.receiver_count(), 1);
        drop(cancelled);
        fixture.write(br#"{"browserHomepage":"https://later.test/"}"#);
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(settings.state.receiver_count(), 0);
        let later = settings.poll(external.cursor()).await.unwrap();
        assert_eq!(later.cursor().revision, external.cursor().revision + 1);
        assert_eq!(
            values(&later)["browserHomepage"],
            json!("https://later.test/")
        );
    }

    #[test]
    fn pending_settings_publication_preserves_outside_changes_and_ignores_old_disk_observations() {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = Fixture::new();
                fixture.write(br#"{"browserHomepage":"https://initial.test/"}"#);
                let settings = WorkspaceSettings::open(fixture.endpoint.clone())
                    .await
                    .unwrap();
                let initial = settings.state.borrow().snapshot().cursor();

                // Pause the blocking worker after set acquires the store
                // mutex, before it can compare and publish its disk revision.
                let (ready, entered) = tokio::sync::oneshot::channel();
                let (release, proceed) = tokio::sync::oneshot::channel();
                let blocking = tokio::task::spawn_blocking(move || {
                    ready.send(()).unwrap();
                    proceed.blocking_recv().unwrap();
                });
                entered.await.unwrap();
                let (stale, ()) = tokio::join!(
                    biased;
                    settings.set(set("browserHomepage", json!("https://stale.test/"))),
                    async {
                        fixture.write(br#"{"browserHomepage":"https://outside.test/"}"#);
                        assert!(!settings.refresh_external().await.unwrap());
                        release.send(()).unwrap();
                    }
                );
                blocking.await.unwrap();
                assert_eq!(stale.unwrap_err().code, RpcErrorCode::Conflict);
                assert!(settings.refresh_external().await.unwrap());
                let outside = settings.poll(initial.clone()).await.unwrap();
                assert_eq!(outside.cursor().revision, initial.revision + 1);
                assert_eq!(
                    values(&outside)["browserHomepage"],
                    json!("https://outside.test/")
                );
                assert_eq!(
                    fs::read(fixture.path()).unwrap(),
                    br#"{"browserHomepage":"https://outside.test/"}"#
                );

                let (ready, entered) = tokio::sync::oneshot::channel();
                let (release, proceed) = tokio::sync::oneshot::channel();
                let blocking = tokio::task::spawn_blocking(move || {
                    ready.send(()).unwrap();
                    proceed.blocking_recv().unwrap();
                });
                entered.await.unwrap();
                let (newest, ()) = tokio::join!(
                    biased;
                    settings.set(set("browserHomepage", json!("https://final.test/"))),
                    async {
                        // The previous accepted bytes are still on disk.
                        assert!(!settings.refresh_external().await.unwrap());
                        release.send(()).unwrap();
                    }
                );
                blocking.await.unwrap();
                let newest = newest.unwrap();
                assert_eq!(newest.cursor().revision, outside.cursor().revision + 1);
                assert!(settings.refresh_external().await.unwrap());
                let current = settings.state.borrow().snapshot();
                assert_eq!(current.cursor(), newest.cursor());
                assert_eq!(
                    values(&current)["browserHomepage"],
                    json!("https://final.test/")
                );
                let disk: Value =
                    serde_json::from_slice(&fs::read(fixture.path()).unwrap()).unwrap();
                assert_eq!(disk["browserHomepage"], json!("https://final.test/"));
            });
    }

    fn quarantined(fixture: &Fixture) -> usize {
        fs::read_dir(fixture.endpoint.paths().directory())
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                let name = name.to_string_lossy();
                name.starts_with(FILE) && name != FILE
            })
            .count()
    }

    #[tokio::test]
    async fn a_corrupt_file_refuses_every_api_area_until_a_valid_file_returns() {
        let fixture = Fixture::new();
        // A corrupt file that would grant terminal input never widens access.
        fixture.write(br#"{"cliTerminalInputEnabled":true,"browserHomepage":"#);
        let warnings = WorkspaceNotifications::new(fixture.endpoint.epoch().clone());
        let settings =
            WorkspaceSettings::open_reporting(fixture.endpoint.clone(), warnings.clone())
                .await
                .unwrap();
        let view = settings.view();
        let refused = CliPolicy::default();
        assert_eq!(view.cli_policy(), refused);
        assert_eq!(warnings.warnings(), [WorkspaceWarning::SettingsQuarantined]);
        assert!(!fixture.path().exists());
        assert_eq!(quarantined(&fixture), 1);
        let defaults = SettingsTable::workspace_service().defaults();
        let values = settings.state.borrow().values.clone();
        for (key, value) in &defaults {
            if !key.starts_with("cli") {
                assert_eq!(values.get(key), Some(value), "{key} uses its default");
            }
        }

        // The quarantine left no file; neither polling nor a restart treats
        // that as a repair.
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(view.cli_policy(), refused);
        let restarted = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        assert_eq!(restarted.view().cli_policy(), refused);
        drop(restarted);

        // A repaired file restores the catalog policy and the warning goes.
        fixture.write(br#"{"browserHomepage":"https://a.test/"}"#);
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(
            view.cli_policy(),
            CliPolicy::from_settings(&SettingsTable::workspace().defaults())
        );
        assert!(view.cli_policy().enabled);
        assert!(warnings.warnings().is_empty());
        assert_eq!(
            settings.state.borrow().values["browserHomepage"],
            json!("https://a.test/")
        );
    }

    #[tokio::test]
    async fn corruption_while_running_closes_the_api_and_a_later_write_keeps_it_closed() {
        let fixture = Fixture::new();
        fixture.write(br#"{"cliTerminalInputEnabled":true}"#);
        let warnings = WorkspaceNotifications::new(fixture.endpoint.epoch().clone());
        let settings =
            WorkspaceSettings::open_reporting(fixture.endpoint.clone(), warnings.clone())
                .await
                .unwrap();
        let view = settings.view();
        assert!(view.cli_policy().terminal.control);

        fixture.write(b"{not json");
        assert!(settings.refresh_external().await.unwrap());
        assert_eq!(view.cli_policy(), CliPolicy::default());
        assert_eq!(warnings.warnings(), [WorkspaceWarning::SettingsQuarantined]);
        assert_eq!(quarantined(&fixture), 1);

        // An unrelated edit writes a valid file that keeps the areas closed.
        settings
            .set(set("browserHomepage", json!("https://b.test/")))
            .await
            .unwrap();
        assert!(warnings.warnings().is_empty());
        assert_eq!(view.cli_policy(), CliPolicy::default());
        let reopened = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        assert_eq!(reopened.view().cli_policy(), CliPolicy::default());
        assert_eq!(
            reopened.state.borrow().values["browserHomepage"],
            json!("https://b.test/")
        );
    }

    #[tokio::test]
    async fn an_unreadable_file_closes_the_api_until_it_reads_again() {
        let fixture = Fixture::new();
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        settings
            .set(set("cliTerminalInputEnabled", json!(true)))
            .await
            .unwrap();
        let view = settings.view();
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o000)).unwrap();
        assert!(!settings.refresh_external().await.unwrap());
        assert_eq!(view.cli_policy(), CliPolicy::default());
        assert!(fixture.path().exists());
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(settings.refresh_external().await.unwrap());
        assert!(view.cli_policy().terminal.control);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_subscription_answers_with_its_snapshot_at_the_heartbeat() {
        let fixture = Fixture::new();
        let settings = WorkspaceSettings::open(fixture.endpoint.clone())
            .await
            .unwrap();
        let initial = settings.state.borrow().snapshot();
        assert_eq!(settings.poll(initial.cursor()).await.unwrap(), initial);
        let ahead = WorkspaceSettingsCursor {
            revision: 5,
            ..initial.cursor()
        };
        assert_eq!(
            settings.poll(ahead).await.unwrap_err().code,
            RpcErrorCode::Conflict
        );
    }
}
