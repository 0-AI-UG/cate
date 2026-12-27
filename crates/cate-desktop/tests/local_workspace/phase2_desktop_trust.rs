use super::*;
use cate_client::TrustState;
use std::num::NonZeroU64;

async fn fixture_desktop(fixture: &TestRun, paths: &WorkspacePaths) -> DesktopDevice {
    let root = fixture.root().join("engines");
    let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
    let desktop = DesktopDevice::open(DesktopDeviceConfig {
        data_root: paths.data_root().to_owned(),
        engine_root: root,
        release_key: key,
        client_name: "isolated window trust".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(1),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    desktop
        .workspaces()
        .engine_pins()
        .select_current(&InstalledEngineVerifier::new(), &installed)
        .await
        .unwrap();
    desktop
}

async fn finish_without_new_prompt(
    opening: &mut DesktopOpeningWorkspace,
    host: &LocalWorkspaceHost,
) -> cate_desktop::DesktopWorkspaceConnection {
    loop {
        assert!(
            opening.trust_prompt().is_none(),
            "a second trust question appeared"
        );
        if let Some(SelectedWorkspaceProgress::HistoryRecorded(result)) =
            Box::pin(opening.step(host)).await.unwrap()
        {
            result.unwrap();
            return opening.take_connection().unwrap();
        }
    }
}

#[test]
fn desktop_reopens_a_persistently_trusted_workspace_without_a_second_question() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let mut desktop = fixture_desktop(&fixture, &paths).await;
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = NonZeroU64::MIN;
        navigation.open_window(window, None).unwrap();

        let mut first = Box::pin(
            navigation
                .begin_workspace_open(window)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let prompt = Box::pin(next_first_open_trust(&mut first, host)).await;
        first.answer_trust(prompt, true).unwrap();
        let mut first = Box::pin(finish_without_new_prompt(&mut first, host)).await;
        let before = first
            .client_mut()
            .unwrap()
            .session()
            .trust()
            .unwrap()
            .snapshot()
            .unwrap()
            .clone();
        assert!(before.decided && before.trusted);
        let saved = fs::read(paths.directory().join("trust.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&saved).unwrap()["trusted"],
            true
        );

        let client = first.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(first);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;

        let mut reopened = Box::pin(
            navigation
                .begin_workspace_open(window)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let mut reopened = Box::pin(finish_without_new_prompt(&mut reopened, host)).await;
        let client = reopened.client_mut().unwrap();
        let trust = client.session().trust().unwrap();
        assert_eq!(trust.state(), TrustState::Trusted);
        let after = trust.snapshot().unwrap();
        assert!(after.decided && after.trusted);
        assert_ne!(after.cursor.epoch, before.cursor.epoch);
        assert_eq!(
            fs::read(paths.directory().join("trust.json")).unwrap(),
            saved
        );
        client.leave().await;
        client.persist().await.unwrap();
        drop(reopened);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn an_open_scope_without_a_live_window_cannot_launch_or_grant_a_workspace() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let mut desktop = fixture_desktop(&fixture, &paths).await;
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = NonZeroU64::MIN;
        assert!(matches!(
            navigation.begin_workspace_open(window),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        ));
        navigation.open_window(window, None).unwrap();
        let retired = navigation.begin_workspace_open(window).unwrap();
        assert!(navigation.close_window(window));
        let result = Box::pin(retired.open_local(workspaces, paths.workspace())).await;
        assert!(matches!(
            result,
            Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::Interrupted
        ));
        assert_eq!(host.tracked_jobs().unwrap(), 0);
        assert!(!paths.socket().exists());
        assert!(!paths.directory().join("trust.json").exists());
        assert!(
            workspaces
                .history()
                .list()
                .await
                .unwrap()
                .sidebar
                .is_empty()
        );
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
#[ignore = "gap: desktop-trust-duplicates-concurrent-workspace-questions"]
fn concurrent_opens_of_one_workspace_share_a_single_trust_question() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let mut desktop = fixture_desktop(&fixture, &paths).await;
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let first = NonZeroU64::MIN;
        let second = NonZeroU64::new(2).unwrap();
        navigation.open_window(first, None).unwrap();
        navigation.open_window(second, None).unwrap();
        let mut one = Box::pin(
            navigation
                .begin_workspace_open(first)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let prompt = Box::pin(next_first_open_trust(&mut one, host)).await;
        let mut two = Box::pin(
            navigation
                .begin_workspace_open(second)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let duplicate = timeout(
            Duration::from_millis(800),
            Box::pin(next_first_open_trust(&mut two, host)),
        )
        .await
        .ok();
        if let Some(duplicate) = &duplicate {
            assert_eq!(duplicate.workspace(), prompt.workspace());
        }
        let chose_duplicate = duplicate.is_some();
        one.answer_trust(prompt, true).unwrap();
        let mut first_connection = Box::pin(finish_without_new_prompt(&mut one, host)).await;
        let mut second_connection = loop {
            if let Some(SelectedWorkspaceProgress::HistoryRecorded(result)) =
                Box::pin(two.step(host)).await.unwrap()
            {
                result.unwrap();
                break two.take_connection().unwrap();
            }
        };
        let first = first_connection.client_mut().unwrap();
        let second = second_connection.client_mut().unwrap();
        let first_trust = first.session().trust().unwrap().snapshot().unwrap();
        let second_trust = second.session().trust().unwrap().snapshot().unwrap();
        assert_eq!(first_trust, second_trust);
        assert!(first_trust.decided && first_trust.trusted);
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(paths.directory().join("trust.json")).unwrap())
                .unwrap();
        assert_eq!(saved["trusted"], true);
        first.stop();
        second.stop();
        first.persist().await.unwrap();
        second.persist().await.unwrap();
        drop((first_connection, second_connection));
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
        assert!(
            !chose_duplicate,
            "two native windows both displayed a live question for the same workspace"
        );
    }));
}

#[test]
#[ignore = "gap: desktop-trust-questions-do-not-queue-across-workspaces"]
fn concurrent_trust_questions_for_distinct_workspaces_are_serialized() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let other_path = fixture.root().join("other project");
        fs::create_dir(&other_path).unwrap();
        let other_path = other_path.canonicalize().unwrap();
        let mut desktop = fixture_desktop(&fixture, &paths).await;
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let first = NonZeroU64::MIN;
        let second = NonZeroU64::new(2).unwrap();
        navigation.open_window(first, None).unwrap();
        navigation.open_window(second, None).unwrap();
        let mut one = Box::pin(
            navigation
                .begin_workspace_open(first)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let first_prompt = Box::pin(next_first_open_trust(&mut one, host)).await;
        let mut two = Box::pin(
            navigation
                .begin_workspace_open(second)
                .unwrap()
                .open_local(workspaces, &other_path),
        )
        .await
        .unwrap();
        let early_second = timeout(
            Duration::from_millis(1500),
            Box::pin(next_first_open_trust(&mut two, host)),
        )
        .await
        .ok();
        let appeared_early = early_second.is_some();
        assert_eq!(
            first_prompt.workspace(),
            &DesktopWorkspace::Local(paths.workspace().to_owned())
        );
        one.answer_trust(first_prompt, false).unwrap();
        let mut first_connection = Box::pin(finish_without_new_prompt(&mut one, host)).await;
        let second_prompt = match early_second {
            Some(prompt) => prompt,
            None => Box::pin(next_first_open_trust(&mut two, host)).await,
        };
        assert_eq!(
            second_prompt.workspace(),
            &DesktopWorkspace::Local(other_path)
        );
        two.answer_trust(second_prompt, true).unwrap();
        let mut second_connection = Box::pin(finish_without_new_prompt(&mut two, host)).await;
        let first = first_connection.client_mut().unwrap();
        let second = second_connection.client_mut().unwrap();
        assert_eq!(
            first.session().trust().unwrap().state(),
            TrustState::Untrusted
        );
        assert_eq!(
            second.session().trust().unwrap().state(),
            TrustState::Trusted
        );
        first.stop();
        second.stop();
        first.persist().await.unwrap();
        second.persist().await.unwrap();
        drop((first_connection, second_connection));
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
        assert!(
            !appeared_early,
            "the second native question appeared before the first workspace was answered"
        );
    }));
}

#[test]
#[ignore = "gap: desktop-trust-withdraws-question-after-storage-refusal"]
fn a_refused_trust_write_keeps_the_native_question_available_for_another_answer() {
    use cate_desktop::{DocumentTransportProgress, LocalDocumentSession, LocalReconnectProgress};
    use cate_model::ClientId;
    use cate_protocol::trust_rpc::TrustHealth;

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let mut desktop = fixture_desktop(&fixture, &paths).await;
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = NonZeroU64::MIN;
        navigation.open_window(window, None).unwrap();
        let mut opening = Box::pin(
            navigation
                .begin_workspace_open(window)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let prompt = Box::pin(next_first_open_trust(&mut opening, host)).await;

        let mut observer =
            LocalDocumentSession::new(ClientId::new("trust-storage-observer").unwrap());
        observer.enable_trust().unwrap();
        observer
            .connect(
                &paths.socket(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![93],
                    name: "private trust storage observer".into(),
                    features: vec![],
                },
            )
            .await
            .unwrap();
        while observer.trust().unwrap().state() != TrustState::AwaitingDecision {
            observer.step().await.unwrap();
        }

        let storage = paths.directory().join("trust.json");
        fs::create_dir(&storage).unwrap();
        fs::write(storage.join("sentinel"), b"keep private obstruction").unwrap();
        opening.answer_trust(prompt, true).unwrap();
        let see_refusal = async {
            loop {
                let progress = Box::pin(opening.step(host)).await.unwrap();
                assert!(!matches!(
                    progress,
                    Some(SelectedWorkspaceProgress::HistoryRecorded(_))
                ));
                if matches!(
                    progress,
                    Some(SelectedWorkspaceProgress::Connection(
                        LocalReconnectProgress::Document(DocumentTransportProgress::TrustReceived)
                    ))
                ) {
                    return;
                }
            }
        };
        let see_blocked = async {
            while observer.trust().unwrap().state() != TrustState::Blocked {
                observer.step().await.unwrap();
            }
        };
        tokio::join!(see_refusal, see_blocked);
        let trust = observer.trust().unwrap().snapshot().unwrap();
        assert_eq!(trust.health, TrustHealth::Blocked);
        assert!(!trust.trusted);
        assert!(opening.take_connection().is_none());
        assert_eq!(
            fs::read(storage.join("sentinel")).unwrap(),
            b"keep private obstruction"
        );
        assert!(
            workspaces
                .history()
                .list()
                .await
                .unwrap()
                .sidebar
                .is_empty()
        );
        let remained_available = opening.trust_prompt().is_some();

        observer.disconnect();
        drop(opening);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
        assert!(
            remained_available,
            "a refused trust write removed the exact native question instead of allowing a second answer"
        );
    }));
}
