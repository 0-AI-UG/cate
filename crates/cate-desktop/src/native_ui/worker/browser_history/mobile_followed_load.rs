use super::*;
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Batch, BrowserTab, BrowserTabOperation, ClientId, DockId, Operation, Panel, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{ClientDeclaration, browser_history_rpc::HistoryQuery};
use cate_test_support::{FixtureProcess, TestRun};
use std::{
    collections::BTreeSet, fs, path::Path, process::Command as ProcessCommand, time::Duration,
};
use tokio::time::timeout;

const X: &str = "http://localhost:3000/x";
const Y: &str = "http://localhost:3000/y";
const REDIRECT: &str = "http://localhost:3000/y?r";
const Z: &str = "http://localhost:3000/z";

#[tokio::test]
async fn the_native_browser_reports_local_visits_and_does_not_publish_a_followed_redirect() {
    timeout(Duration::from_secs(18), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("h");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let paths =
            WorkspacePaths::new(&workspace, &DataPaths::new(&root.join("d")).unwrap()).unwrap();
        let mut command = ProcessCommand::new(
            std::env::var_os("CATE_TEST_ENGINE").expect("inject fixture engine"),
        );
        command
            .env_clear()
            .env("HOME", &home)
            .current_dir(&root)
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(home);
        let mut runtime = FixtureProcess::spawn(&mut command).unwrap();
        assert_eq!(
            runtime.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        let declaration = |name: &str, key, features| ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features,
        };
        let mut owner = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("local-browser").unwrap()),
            paths.socket(),
            declaration("private Browser owner", 75, vec!["pageDriver".into()]),
        );
        owner.enable_trust().unwrap();
        while owner.repository_connection().is_none() {
            if owner.session().core().state() == DocumentConnectionState::Live
                && owner
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            {
                owner.decide_trust(true).unwrap();
            }
            owner.step().await.unwrap();
        }
        let mut peer = LocalDocumentSession::new(ClientId::new("peer-browser").unwrap());
        peer.enable_trust().unwrap();
        peer.connect(
            &paths.socket(),
            declaration("private Browser peer", 76, vec![]),
        )
        .await
        .unwrap();
        while !peer.workspace_ready() {
            peer.step().await.unwrap();
        }
        let panel = PanelId::new("browser").unwrap();
        owner
            .submit(batch(Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("url".into(), serde_json::json!("http://localhost:3000/"))].into(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("browser-stack").unwrap(),
                },
            }))
            .unwrap();
        while confirmed_tab(&owner, &panel).is_none() {
            owner.step().await.unwrap();
        }
        let demand = |navigation| BrowserCanvasDemand {
            attachment: 1,
            panel: panel.clone(),
            tab: 1,
            navigation,
            generation: navigation + 1,
            width: 640,
            height: 480,
            scale: 1000,
        };
        let focus = NavigationFocus {
            attachment: 1,
            panel: Some(panel.clone()),
            viewed: BTreeSet::from([panel.clone()]),
        };
        let mut history = BrowserHistory::default();
        local_visit(&mut owner, &mut history, &demand(1), &focus, X, "X").await;
        assert_eq!(visits(&mut owner).await, [(X.into(), "X".into(), 1)]);

        while peer
            .browser_page_target(&panel, 1)
            .is_none_or(|target| target.navigation != 1)
        {
            peer.step().await.unwrap();
        }
        let edit = peer.submit(navigate(&panel, 1, Y)).unwrap();
        while !peer.core().projection().unwrap().exact_edit_accepted(edit) {
            peer.step().await.unwrap();
        }
        while confirmed_tab(&owner, &panel).is_none_or(|tab| tab.navigation != 2) {
            owner.step().await.unwrap();
        }
        let confirmed = owner
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .clone();
        assert_eq!(confirmed_tab(&owner, &panel).unwrap().url, Y);

        history.loaded(&owner, &demand(2), REDIRECT, Some("Y".into()));
        history.reconcile(Some(&mut owner), Some(&demand(2)), Some(&focus));
        assert!(history.pending_panel().is_none());
        assert!(matches!(history.command, Command::Idle));
        assert_eq!(visits(&mut owner).await, [(X.into(), "X".into(), 1)]);
        assert_eq!(
            owner.session().core().projection().unwrap().confirmed(),
            &confirmed
        );

        local_visit(&mut owner, &mut history, &demand(3), &focus, Z, "").await;
        let mut final_visits = visits(&mut owner).await;
        final_visits.sort_unstable();
        assert_eq!(
            final_visits,
            [(X.into(), "X".into(), 1), (Z.into(), "".into(), 1)]
        );
        assert_eq!(confirmed_tab(&owner, &panel).unwrap().url, Z);
    })
    .await
    .expect("native Browser history fixture deadline");
}

fn confirmed_tab(owner: &LocalReconnectSession, panel: &PanelId) -> Option<BrowserTab> {
    let snapshot = owner.session().core().projection()?.confirmed();
    let target = BrowserPageTarget::capture(snapshot, panel, 1)?;
    target.tab_at(snapshot)
}

fn batch(operation: Operation) -> Batch {
    Batch {
        operations: vec![operation],
        discard: Default::default(),
    }
}

fn navigate(panel: &PanelId, expected_navigation: u64, url: &str) -> Batch {
    batch(Operation::EditBrowser {
        id: panel.clone(),
        operation: BrowserTabOperation::Navigate {
            tab: 1,
            expected_navigation,
            url: url.into(),
        },
    })
}

async fn local_visit(
    owner: &mut LocalReconnectSession,
    history: &mut BrowserHistory,
    demand: &BrowserCanvasDemand,
    focus: &NavigationFocus,
    url: &str,
    title: &str,
) {
    let previous_navigation = demand.navigation - 1;
    let edit = owner
        .submit(navigate(&demand.panel, previous_navigation, url))
        .unwrap();
    history.track(HistoryNavigation {
        owner: owner.repository_connection().unwrap(),
        attachment: demand.attachment,
        panel: demand.panel.clone(),
        tab: demand.tab,
        previous_navigation,
        url: url.into(),
        edit,
    });
    while confirmed_tab(owner, &demand.panel).is_none_or(|tab| tab.navigation != demand.navigation)
    {
        owner.step().await.unwrap();
    }
    history.loaded(owner, demand, url, Some(title.into()));
    loop {
        history.reconcile(Some(owner), Some(demand), Some(focus));
        if history.pending_panel().is_none() && matches!(history.command, Command::Idle) {
            return;
        }
        owner.step().await.unwrap();
    }
}

async fn visits(owner: &mut LocalReconnectSession) -> Vec<(String, String, u64)> {
    assert!(owner.query_browser_history(HistoryQuery {
        query: String::new(),
        limit: 8
    }));
    loop {
        if let Some(page) = owner.session().browser_history().page() {
            let entries = page
                .unwrap()
                .iter()
                .map(|entry| (entry.url.clone(), entry.title.clone(), entry.visit_count))
                .collect();
            owner.stop_browser_history_query();
            return entries;
        }
        owner.step().await.unwrap();
    }
}
