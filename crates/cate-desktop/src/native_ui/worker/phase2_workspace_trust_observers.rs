use super::*;
use cate_client::{TrustConnectionIssue, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, trust_rpc::TrustHealth};
use std::{future::Future, io::Write, os::unix::fs::OpenOptionsExt};
use tokio::time::timeout;

struct TrustWindow {
    requests: mpsc::Sender<Request>,
    snapshots: watch::Receiver<Snapshot>,
    first: WorkspacePaths,
    second: WorkspacePaths,
}

async fn with_trust_window<F, Fut, T>(check: F) -> T
where
    F: FnOnce(TrustWindow) -> Fut,
    Fut: Future<Output = T>,
{
    timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let data = run.root().join("d");
            fs::create_dir(run.root().join("home")).unwrap();
            let directory = |name| {
                let path = run.root().join(name);
                fs::create_dir(&path).unwrap();
                WorkspacePaths::new(&path, &DataPaths::new(&data).unwrap()).unwrap()
            };
            let first = directory("first");
            let second = directory("second");
            let engine_root = run.root().join("empty-engine-root");
            prepare_private_directory(&engine_root).unwrap();
            let runtimes = [
                start_fixture_runtime(run.root(), first.workspace(), &data).await,
                start_fixture_runtime(run.root(), second.workspace(), &data).await,
            ];
            let (key, _) = SigningKey::generate().unwrap();
            let mut device = DesktopDevice::open(DesktopDeviceConfig {
                data_root: data,
                engine_root,
                release_key: *key.public_key(),
                client_name: "trust observer fixture".into(),
                client_features: Vec::new(),
                idle_grace: Duration::from_secs(5),
                feed: None,
                bundled_engine: None,
            })
            .await
            .unwrap();
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, mut snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input: watch::channel(None).1,
                drafts,
                editor_generation: 0,
                ssh_launcher: run.root().join("unused-ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompts: run.root().to_owned().into(),
                ssh_scope: None,
                ssh_releases: None,
                computer: Default::default(),
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = async {
                snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Welcome))
                    .await
                    .unwrap();
                let result = check(TrustWindow {
                    requests,
                    snapshots,
                    first,
                    second,
                })
                .await;
                shutdown.send_replace(true);
                result
            };
            let (served, result) =
                tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
            served.unwrap();
            assert!(device.finish_exit().await.unwrap().is_empty());
            for mut runtime in runtimes {
                let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
                kill_process(pid, Signal::TERM).unwrap();
                assert!(runtime.wait().await.unwrap().success());
            }
            result
        }),
    )
    .await
    .expect("private trust observer fixture deadline")
}

#[tokio::test]
#[ignore = "gap: desktop-trust-unreadable-state-has-no-question"]
async fn unreadable_trust_blocks_execution_but_still_offers_an_explicit_decline() {
    let offered = with_trust_window(|mut window| async move {
        // Corrupt the durable record only after the actual runtime finished
        // startup. This exercises a failed read, not a failed answer or bind.
        let record = window.first.directory().join("trust.json");
        let malformed = br#"{"format":1,"trusted":true"#;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&record)
            .unwrap()
            .write_all(malformed)
            .unwrap();
        let mut observer = LocalDocumentSession::new(ClientId::new("trust-read-observer").unwrap());
        observer.enable_trust().unwrap();
        observer
            .connect(
                &window.first.socket(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![93],
                    name: "private trust-read observer".into(),
                    features: vec![],
                },
            )
            .await
            .unwrap();
        while observer.trust().unwrap().state() != TrustState::Blocked
            || observer.core().projection().is_none()
        {
            observer.step().await.unwrap();
        }
        let blocked = observer.trust().unwrap().snapshot().unwrap();
        assert_eq!(blocked.health, TrustHealth::Blocked);
        assert!(!blocked.trusted && !blocked.decided);
        assert!(!observer.workspace_ready());
        assert!(matches!(
            observer.decide_trust(true),
            Err(TrustConnectionIssue::NotReady)
        ));

        let damaged = DesktopWorkspace::Local(window.first.workspace().to_owned());
        window
            .requests
            .send(Request::Open(window.first.workspace().to_owned()))
            .await
            .unwrap();
        window
            .snapshots
            .wait_for(|state| !matches!(state.screen, Screen::Welcome))
            .await
            .unwrap();
        let offered = {
            let prompt = timeout(
                Duration::from_millis(750),
                window.snapshots.wait_for(|state| {
                    matches!(
                        state.screen,
                        Screen::Trust { .. }
                            | Screen::Workspace { .. }
                            | Screen::OpeningFailed { .. }
                    )
                }),
            )
            .await;
            if let Ok(Ok(snapshot)) = prompt {
                match &snapshot.screen {
                    Screen::Trust { folder, request } => {
                        assert_eq!(folder, &damaged);
                        Some(*request)
                    }
                    Screen::OpeningFailed { folder, .. } => {
                        assert_eq!(folder, &damaged);
                        None
                    }
                    Screen::Workspace { .. } => {
                        panic!("unreadable trust opened an active workspace")
                    }
                    _ => unreachable!(),
                }
            } else {
                None
            }
        };
        assert!(!window.snapshots.borrow().history.listed.contains(&damaged));

        if let Some(request) = offered {
            window
                .requests
                .send(Request::AnswerTrust {
                    request,
                    trusted: false,
                })
                .await
                .unwrap();
        }
        window.requests.send(Request::Back).await.unwrap();
        window
            .snapshots
            .wait_for(|state| matches!(state.screen, Screen::Welcome))
            .await
            .unwrap();
        let healthy = window.second.workspace().to_owned();
        open_after_trust(
            &window.requests,
            &mut window.snapshots,
            healthy,
            offered,
            false,
        )
        .await;
        assert_eq!(fs::read(&record).unwrap(), malformed);
        observer.disconnect();
        offered.is_some()
    })
    .await;
    assert!(
        offered,
        "the trust read was Blocked and untrusted, but the native opening never offered a question"
    );
}

struct PromptObserver {
    updates: watch::Receiver<Snapshot>,
    current: Option<(DesktopWorkspace, u64)>,
    notifications: Vec<Option<(DesktopWorkspace, u64)>>,
}

impl PromptObserver {
    fn new(updates: watch::Receiver<Snapshot>) -> Self {
        Self {
            updates,
            current: None,
            notifications: Vec::new(),
        }
    }

    async fn until(&mut self, ready: impl Fn(&Screen) -> bool) {
        loop {
            let updates = self.updates.borrow_and_update();
            let next = match &updates.screen {
                Screen::Trust { folder, request } => Some((folder.clone(), *request)),
                _ => None,
            };
            if self.current != next {
                self.current.clone_from(&next);
                self.notifications.push(next);
            }
            if ready(&updates.screen) {
                return;
            }
            drop(updates);
            self.updates.changed().await.unwrap();
        }
    }
}

#[tokio::test]
async fn native_trust_observers_receive_one_appearance_and_one_retirement_per_question() {
    with_trust_window(|window| async move {
        let mut a = PromptObserver::new(window.snapshots.clone());
        let mut b = PromptObserver::new(window.snapshots);
        let mut expected = Vec::new();
        for (paths, trusted) in [(window.first, false), (window.second, true)] {
            let folder = DesktopWorkspace::Local(paths.workspace().to_owned());
            window.requests.send(Request::Open(paths.workspace().to_owned())).await.unwrap();
            let visible = |screen: &Screen| matches!(screen, Screen::Trust { folder: shown, .. } if shown == &folder);
            tokio::join!(a.until(visible), b.until(visible));
            let exact = a.current.clone().unwrap();
            assert_eq!(b.current.as_ref(), Some(&exact));
            assert_eq!(exact.0, folder);
            expected.push(Some(exact.clone()));
            assert_eq!(a.notifications, expected);
            assert_eq!(b.notifications, expected);
            window.requests.send(Request::AnswerTrust { request: exact.1, trusted }).await.unwrap();
            let welcome = |screen: &Screen| matches!(screen, Screen::Welcome);
            // Legacy "Don't open": a declined workspace does not open.
            let ready = |screen: &Screen| if trusted {
                matches!(screen, Screen::Workspace {
                    folder: shown, status, document: Some(_), ..
                } if shown == &folder && *status == TRUSTED_STATUS)
            } else {
                welcome(screen)
            };
            tokio::join!(a.until(ready), b.until(ready));
            expected.push(None);
            assert_eq!(a.notifications, expected);
            assert_eq!(b.notifications, expected);
            if trusted {
                window.requests.send(Request::Back).await.unwrap();
                tokio::join!(a.until(welcome), b.until(welcome));
            }
        }
    }).await;
}

#[tokio::test]
async fn the_native_trust_card_has_no_question_on_welcome_or_on_reopening_a_trusted_workspace() {
    with_trust_window(|mut window| async move {
        assert!(matches!(window.snapshots.borrow().screen, Screen::Welcome));
        let folder = DesktopWorkspace::Local(window.first.workspace().to_owned());
        let approved = open_after_trust(
            &window.requests,
            &mut window.snapshots,
            window.first.workspace().to_owned(),
            None,
            true,
        )
        .await;
        window.requests.send(Request::Back).await.unwrap();
        window
            .snapshots
            .wait_for(|state| matches!(state.screen, Screen::Welcome))
            .await
            .unwrap();

        let record = window.first.directory().join("trust.json");
        let value: serde_json::Value = serde_json::from_slice(&fs::read(record).unwrap()).unwrap();
        assert_eq!(value["trusted"], true);

        window
            .requests
            .send(Request::Open(window.first.workspace().to_owned()))
            .await
            .unwrap();
        loop {
            let state = window.snapshots.borrow_and_update();
            match &state.screen {
                Screen::Welcome | Screen::Opening { .. } => {}
                Screen::Workspace {
                    folder: shown,
                    status,
                    document: Some(_),
                    connection_problem: None,
                    ..
                } if shown == &folder => {
                    assert_eq!(*status, TRUSTED_STATUS);
                    break;
                }
                Screen::Trust { request, .. } => {
                    panic!("approved question {approved} returned as new question {request}");
                }
                _ => panic!("a previously trusted workspace did not open its document"),
            }
            drop(state);
            window.snapshots.changed().await.unwrap();
        }
    })
    .await;
}
