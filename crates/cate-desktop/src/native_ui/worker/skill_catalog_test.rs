use super::*;
use crate::native_ui::skill_catalog::{Action, MutationOperation};
use cate_model::AgentProvider;
use cate_protocol::skill_rpc::{
    BundledSkillTarget, CatalogInstallationTarget, MAX_SKILL_CATALOG_PAGE, SkillCatalogPage,
};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};
use tokio::time::timeout;

#[tokio::test]
async fn desktop_skills_pages_and_filters_the_offline_catalog_through_the_workspace() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let project = root.join("p");
        fs::create_dir(&project).unwrap();
        let folder = DesktopWorkspace::Local(project.clone());
        let mut device = lifecycle_test::fixture_device_with_skills(&root, root.join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(None);
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input: watch::channel(None).1,
            drafts,
            editor_generation: 0,
            ssh_launcher: PathBuf::from("/usr/bin/ssh"),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: root,
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = async {
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = snapshots
                .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                .await
                .unwrap()
                .screen
                .clone()
            else {
                unreachable!()
            };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            snapshots.wait_for(|state| matches!(state.screen, Screen::Workspace { .. }))
                .await.unwrap();
            let send = |intent| requests.send(Request::SkillCatalog { folder: folder.clone(), intent });
            send(SkillCatalogIntent::Toggle).await.unwrap();
            let (generation, first) = wait_for_page(&mut snapshots, |page| {
                page.skills.len() == MAX_SKILL_CATALOG_PAGE && page.next.is_some()
            }).await;
            let cursor = first.next.clone().unwrap();
            send(SkillCatalogIntent::Action { generation, action: Action::Next(cursor.clone()) }).await.unwrap();
            let (_, next) = wait_for_page(&mut snapshots, |page| {
                page.next.as_ref().is_some_and(|next| next != &cursor)
            }).await;
            assert!(next.skills.iter().all(|next| first.skills.iter().all(|first| first.id != next.id)));

            send(SkillCatalogIntent::Action { generation, action: Action::Search("cate-cli".into()) }).await.unwrap();
            let (_, filtered) = wait_for_page(&mut snapshots, |page| {
                page.skills.len() == 1 && page.skills[0].id == "cate/cate-cli"
            }).await;
            assert!(filtered.next.is_none());
            assert_eq!(filtered.skills[0].origin, cate_protocol::skill_rpc::SkillCatalogOrigin::Bundled);
            let id = filtered.skills[0].id.clone();
            let provider = AgentProvider::Codex;
            let act = |generation, action| send(SkillCatalogIntent::Action { generation, action });
            act(generation, Action::Manage(id.clone())).await.unwrap();
            act(generation, Action::Provider { id: id.clone(), provider }).await.unwrap();
            assert_eq!(wait_for_installation(&mut snapshots, &id, provider, false).await, None);

            let destination = project.join(".codex/skills/cate-cli");
            let entry = destination.join("SKILL.md");
            let local = b"# User-owned skill";
            fs::create_dir_all(&destination).unwrap();
            fs::write(&entry, local).unwrap();
            let install = || Action::Mutate {
                id: id.clone(),
                provider,
                operation: MutationOperation::Install,
                expected: None,
            };
            act(generation, install()).await.unwrap();
            {
                let state = snapshots.wait_for(|state| matches!(&state.screen,
                    Screen::Workspace { skills, .. } if skills.catalog.mutation_outcome().is_some()
                )).await.unwrap();
                let Screen::Workspace { skills, .. } = &state.screen else {
                    unreachable!()
                };
                assert!(matches!(skills.catalog.mutation_outcome(),
                    Some(Err(message)) if message == "skill destination already exists or changed"
                ));
            }
            assert_eq!(fs::read(&entry).unwrap(), local);
            assert!(!destination.join(".cate-skill.json").exists());
            assert_eq!(wait_for_installation(&mut snapshots, &id, provider, false).await, None);
            fs::remove_file(&entry).unwrap();
            fs::remove_dir(&destination).unwrap();

            act(generation, install()).await.unwrap();
            send(SkillCatalogIntent::Toggle).await.unwrap();
            snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace { skills, .. } if !skills.catalog.open)).await.unwrap();
            send(SkillCatalogIntent::Toggle).await.unwrap();
            wait_for_page(&mut snapshots, |page| page.skills.iter().any(|entry| entry.id == id)).await;
            wait_for_mutation(&mut snapshots, "Installed at").await;
            assert!(entry.is_file());

            let stopped = stop_catalog_runtime(&requests, &mut snapshots, &folder).await;
            let initial_epoch = stopped.epoch.clone();
            requests.send(Request::StartRuntime(folder.clone(), stopped)).await.unwrap();
            snapshots.wait_for(|state| matches!(state.screen, Screen::Workspace { .. })).await.unwrap();
            send(SkillCatalogIntent::Toggle).await.unwrap();
            let (generation, _) = wait_for_page(&mut snapshots, |page| page.skills.iter().any(|entry| entry.id == id)).await;
            act(generation, Action::Manage(id.clone())).await.unwrap();
            act(generation, Action::Provider { id: id.clone(), provider }).await.unwrap();
            let expected = Some(CatalogInstallationTarget::Bundled(BundledSkillTarget { id: id.clone(), provider }));
            assert_eq!(wait_for_installation(&mut snapshots, &id, provider, true).await, expected);
            act(generation, Action::Mutate { id: id.clone(), provider, operation: MutationOperation::Update, expected: expected.clone() }).await.unwrap();
            wait_for_mutation(&mut snapshots, "Already current at").await;
            assert_eq!(wait_for_installation(&mut snapshots, &id, provider, true).await, expected);
            fs::write(&entry, b"local fixture edit").unwrap();
            act(generation, Action::Mutate { id: id.clone(), provider, operation: MutationOperation::Remove, expected }).await.unwrap();
            wait_for_mutation(&mut snapshots, "Skill removed. Local files were kept.").await;
            assert_eq!(wait_for_installation(&mut snapshots, &id, provider, false).await, None);
            assert_eq!(fs::read(entry).unwrap(), b"local fixture edit");
            let stopped = stop_catalog_runtime(&requests, &mut snapshots, &folder).await;
            assert_ne!(stopped.epoch, initial_epoch);
            shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        result.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            let status = timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        break status;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await;
            if status.is_err() {
                let _ = child.kill();
                let _ = child.wait();
            }
            assert!(status.unwrap().success());
        }
    }).await.unwrap();
}

async fn stop_catalog_runtime(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
) -> WorkspaceStopped {
    snapshots.wait_for(|state| matches!(&state.screen,
        Screen::Workspace { runtime_stop: Some(control), .. } if **control == RuntimeStopControl::Ready
    )).await.unwrap();
    requests
        .send(Request::AskRuntimeStop(folder.clone()))
        .await
        .unwrap();
    let stop = {
        let state = snapshots
            .wait_for(|state| lifecycle_test::stop_confirmation(&state.screen).is_some())
            .await
            .unwrap();
        lifecycle_test::stop_confirmation(&state.screen).unwrap()
    };
    requests
        .send(Request::AnswerRuntimeStop {
            folder: folder.clone(),
            request: stop,
            approved: true,
        })
        .await
        .unwrap();
    let state = snapshots
        .wait_for(|state| matches!(&state.screen, Screen::RuntimeStopped { .. }))
        .await
        .unwrap();
    let Screen::RuntimeStopped { stopped, .. } = &state.screen else {
        unreachable!()
    };
    stopped.clone()
}

async fn wait_for_installation(
    snapshots: &mut watch::Receiver<Snapshot>,
    id: &str,
    provider: AgentProvider,
    installed: bool,
) -> Option<CatalogInstallationTarget> {
    let state = snapshots
        .wait_for(|state| {
            matches!(&state.screen,
                Screen::Workspace { skills, .. }
                    if skills.catalog.managed_installation(id, provider) == Some(installed)
            )
        })
        .await
        .unwrap();
    let Screen::Workspace { skills, .. } = &state.screen else {
        unreachable!()
    };
    skills.catalog.managed_target(id, provider).unwrap()
}

async fn wait_for_mutation(snapshots: &mut watch::Receiver<Snapshot>, prefix: &str) {
    let state = snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { skills, .. }
                if skills.catalog.mutation_outcome().is_some_and(|result| match result {
                    Ok(message) => message.starts_with(prefix),
                    Err(_) => true,
                })
            )
        })
        .await
        .unwrap();
    let Screen::Workspace { skills, .. } = &state.screen else {
        unreachable!()
    };
    let message = skills.catalog.mutation_outcome().unwrap();
    assert!(
        matches!(message, Ok(message) if message.starts_with(prefix)),
        "{message:?}"
    );
}

async fn wait_for_page(
    snapshots: &mut watch::Receiver<Snapshot>,
    predicate: impl Fn(&SkillCatalogPage) -> bool,
) -> (u64, SkillCatalogPage) {
    let state = snapshots
        .wait_for(|state| {
            matches!(
                &state.screen,
                Screen::Workspace { skills, .. }
                    if skills.catalog.page().is_some_and(&predicate)
            )
        })
        .await
        .unwrap();
    let Screen::Workspace { skills, .. } = &state.screen else {
        unreachable!()
    };
    let skill_catalog = &skills.catalog;
    (
        skill_catalog.generation(),
        skill_catalog.page().unwrap().clone(),
    )
}
