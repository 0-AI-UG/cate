use super::*;
use cate_foundation::SigningKey;
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::fs;

fn ssh(folder: &str) -> DesktopWorkspace {
    DesktopWorkspace::Remote {
        target: MachineTarget::Ssh("ssh -p 2222 fixture@box".parse().unwrap()),
        folder: folder.into(),
    }
}

fn local(fixture: &TestRun, name: &str) -> DesktopWorkspace {
    let path = fixture.root().join(name);
    fs::create_dir(&path).unwrap();
    DesktopWorkspace::Local(path.canonicalize().unwrap())
}

fn history_file(directory: &Path) -> PathBuf {
    directory.join("local-workspace-history.json")
}

#[tokio::test]
async fn saved_ssh_and_wsl_workspaces_keep_distinct_machine_targets_for_the_same_folder() {
    let fixture = TestRun::new().unwrap();
    let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    let remote = ssh("/srv/app");
    let wsl = DesktopWorkspace::Remote {
        target: MachineTarget::Wsl {
            distribution: "Ubuntu".into(),
        },
        folder: "/srv/app".into(),
    };
    history.remember_open(remote.clone()).await.unwrap();
    history.remember_open(wsl.clone()).await.unwrap();
    let expected = WorkspaceHistorySnapshot {
        recent: vec![wsl.clone(), remote.clone()],
        sidebar: vec![remote, wsl],
    };
    assert_eq!(history.list().await.unwrap(), expected);
    let bytes = fs::read(history_file(fixture.root())).unwrap();
    let stored: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        stored["history"]["sidebar"][0]["target"],
        json!({
            "kind": "ssh", "command": "ssh -p 2222 fixture@box"
        })
    );
    assert_eq!(stored["history"]["sidebar"][0]["folder"], "/srv/app");
    assert_eq!(
        stored["history"]["sidebar"][1]["target"],
        json!({
            "kind": "wsl", "distribution": "Ubuntu"
        })
    );

    let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    assert_eq!(reopened.list().await.unwrap(), expected);
    assert_eq!(fs::read(history_file(fixture.root())).unwrap(), bytes);
}

#[tokio::test]
async fn reopening_history_preserves_mixed_manual_order_recency_and_the_pairing_pin() {
    let fixture = TestRun::new().unwrap();
    let alpha = local(&fixture, "Alpha");
    let beta = local(&fixture, "Beta");
    let machine = ssh("/srv/app");
    let scope = [12; 32];
    let direct = DesktopWorkspace::Direct { scope };
    let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    for workspace in [&alpha, &beta, &machine] {
        history.remember_open(workspace.clone()).await.unwrap();
    }

    let pair = fixture.root().join("pairing");
    cate_foundation::prepare_private_directory(&pair).unwrap();
    let path = pair.join("pairing.json");
    let pair_lock =
        PrivateFileLock::try_acquire(&pair.join("pairing.lock"), FileLockMode::Exclusive).unwrap();
    let mut store = JsonStore::new(&path, 4096, |_: &Value| true).unwrap();
    assert!(store.load_strict().unwrap().is_none());
    let (runtime, _) = SigningKey::generate().unwrap();
    let (device, _) = SigningKey::generate().unwrap();
    store
        .save(&json!({
            "format": 1,
            "workspace": scope,
            "runtime_key": runtime.public_key().as_slice(),
            "device_key": device.public_key().as_slice(),
            "direct": "127.0.0.1:4123"
        }))
        .unwrap();
    drop(pair_lock);
    let original_pin = fs::read(&path).unwrap();
    history
        .remember_direct(scope, DirectPairingPin::capture(&pair).unwrap(), true)
        .await
        .unwrap();
    assert_eq!(
        history.list().await.unwrap().sidebar,
        [alpha.clone(), beta.clone(), machine.clone(), direct.clone()]
    );
    assert!(history.remember_saved_open(alpha.clone()).await.unwrap());
    let order = [direct.clone(), alpha.clone(), machine.clone(), beta.clone()];
    assert!(history.reorder(&order).await.unwrap());
    drop(history);

    let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    let expected = WorkspaceHistorySnapshot {
        recent: vec![alpha, direct, machine, beta],
        sidebar: order.to_vec(),
    };
    assert_eq!(reopened.list().await.unwrap(), expected);
    assert_eq!(fs::read(path).unwrap(), original_pin);
}

#[tokio::test]
#[ignore = "gap: workspace-list-recency-sidebar-fallback"]
async fn history_with_no_explicit_order_seeds_the_sidebar_before_adding_a_new_workspace() {
    let fixture = TestRun::new().unwrap();
    let older = local(&fixture, "old");
    let newer = local(&fixture, "newer");
    let added = local(&fixture, "added");
    let owner = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    let mut stored =
        JsonStore::new(&history_file(fixture.root()), MAX_BYTES, |_: &Stored| true).unwrap();
    assert!(stored.load_strict().unwrap().is_none());
    let mut state = Stored {
        format: 1,
        history: WorkspaceHistory::default(),
    };
    state
        .history
        .remember_open(Location::encode(&older).unwrap())
        .unwrap();
    state
        .history
        .remember_open(Location::encode(&newer).unwrap())
        .unwrap();
    state.history.close(&Location::encode(&older).unwrap());
    state.history.close(&Location::encode(&newer).unwrap());
    stored.save(&state).unwrap();

    let before = owner.list().await.unwrap();
    assert_eq!(before.recent, [newer.clone(), older.clone()]);
    assert!(owner.remember_open(added.clone()).await.unwrap());
    let after = owner.list().await.unwrap();
    assert_eq!(after.recent, [added.clone(), newer.clone(), older.clone()]);
    assert_eq!(
        after.sidebar,
        [newer, older, added],
        "history without an explicit order should seed the sidebar in descending recency before a new row"
    );
}

#[tokio::test]
#[ignore = "gap: workspace-list-malformed-row-isolation"]
async fn live_history_load_keeps_valid_external_rows_and_ignores_only_the_malformed_entry() {
    let fixture = TestRun::new().unwrap();
    let first = local(&fixture, "first");
    let outside = local(&fixture, "outside");
    let owner = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    owner.remember_open(first.clone()).await.unwrap();
    let navigation = owner.observe_navigation();
    let other = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    other.remember_open(outside.clone()).await.unwrap();

    let path = history_file(fixture.root());
    let clean = fs::read(&path).unwrap();
    let mut changed: Value = serde_json::from_slice(&clean).unwrap();
    let malformed =
        json!({"target": {"kind": "ssh", "command": "-oProxyCommand=x"}, "folder": "/x"});
    for key in ["recent", "sidebar"] {
        changed["history"][key]
            .as_array_mut()
            .unwrap()
            .push(malformed.clone());
    }
    let edited = serde_json::to_vec(&changed).unwrap();
    fs::write(&path, &edited).unwrap();

    let loaded = owner.list().await;
    assert_eq!(fs::read(&path).unwrap(), edited);
    drop(navigation);
    fs::write(&path, &clean).unwrap();
    let valid = owner.list().await.unwrap();
    assert_eq!(valid.sidebar, [first, outside]);
    assert_eq!(
        loaded.as_ref().map(|snapshot| &snapshot.sidebar).ok(),
        Some(&valid.sidebar),
        "one malformed machine entry should be isolated from the remaining valid external rows: {loaded:?}"
    );
}

#[tokio::test]
async fn closing_and_reopening_local_and_machine_history_rows_appends_them_once() {
    let fixture = TestRun::new().unwrap();
    let other = local(&fixture, "other");
    let own = local(&fixture, "local");
    let remote = ssh("/srv/app");
    for selected in [own, remote] {
        let root = TestRun::new().unwrap();
        let owner = DeviceWorkspaceHistory::new(root.root().to_owned());
        owner.remember_open(other.clone()).await.unwrap();
        owner.remember_open(selected.clone()).await.unwrap();
        let front = [selected.clone(), other.clone()];
        assert!(owner.reorder(&front).await.unwrap());
        assert_eq!(owner.list().await.unwrap().sidebar, front);
        assert!(owner.remember_saved_open(selected.clone()).await.is_ok());
        assert_eq!(owner.list().await.unwrap().sidebar, front);
        assert!(owner.close(&selected).await.unwrap());
        let closed = owner.list().await.unwrap();
        assert_eq!(closed.sidebar, [other.clone()]);
        assert_eq!(closed.recent, front);
        drop(owner);

        let next = DeviceWorkspaceHistory::new(root.root().to_owned());
        assert_eq!(next.list().await.unwrap(), closed);
        assert!(next.remember_saved_open(selected.clone()).await.unwrap());
        assert_eq!(
            next.list().await.unwrap(),
            WorkspaceHistorySnapshot {
                recent: front.to_vec(),
                sidebar: vec![other.clone(), selected],
            }
        );
    }
}

#[tokio::test]
async fn thirty_five_listed_workspaces_retire_only_the_explicitly_closed_row() {
    let fixture = TestRun::new().unwrap();
    let owner = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    let mut listed = Vec::new();
    for index in 0..35 {
        let workspace = local(&fixture, &format!("workspace-{index}"));
        assert!(owner.remember_open(workspace.clone()).await.unwrap());
        listed.push(workspace);
    }

    let recent: Vec<_> = listed.iter().rev().cloned().collect();
    let selected = listed[17].clone();
    let mut navigation = owner.navigation().await.unwrap();
    let window = std::num::NonZeroU64::MIN;
    navigation.open_window(window, Some(&selected)).unwrap();
    assert_eq!(navigation.active_workspace(window), Some(&selected));
    assert_eq!(
        owner.list().await.unwrap(),
        WorkspaceHistorySnapshot {
            recent: recent.clone(),
            sidebar: listed.clone(),
        }
    );

    assert!(owner.close(&selected).await.unwrap());
    listed.remove(17);
    navigation.step().await.unwrap();
    assert_eq!(owner.list().await.unwrap().sidebar, listed);
    drop(owner);

    let reopened = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    assert_eq!(
        reopened.list().await.unwrap(),
        WorkspaceHistorySnapshot {
            recent,
            sidebar: listed,
        }
    );
}

#[tokio::test]
async fn remembering_a_closed_folder_again_reuses_its_durable_history_row() {
    let fixture = TestRun::new().unwrap();
    let folder = local(&fixture, "folder");
    let owner = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    assert!(owner.remember_open(folder.clone()).await.unwrap());
    assert!(owner.close(&folder).await.unwrap());
    assert!(owner.list().await.unwrap().sidebar.is_empty());
    drop(owner);

    let owner = DeviceWorkspaceHistory::new(fixture.root().to_owned());
    assert!(owner.remember_open(folder.clone()).await.unwrap());
    assert!(!owner.remember_open(folder.clone()).await.unwrap());
    assert_eq!(
        owner.list().await.unwrap(),
        WorkspaceHistorySnapshot {
            recent: vec![folder.clone()],
            sidebar: vec![folder],
        }
    );
}
