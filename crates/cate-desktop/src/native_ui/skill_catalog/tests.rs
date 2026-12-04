use super::*;

fn send(catalog: &mut SkillCatalog, action: Action) {
    catalog.act(SkillCatalogIntent::Action {
        generation: catalog.screen.generation,
        action,
    });
}

fn page(id: &'static str, next: bool) -> rpc::SkillCatalogPage {
    rpc::SkillCatalogPage {
        curated_at: "2026-11-23".into(),
        skills: vec![rpc::SkillCatalogEntry {
            id: id.into(),
            name: id.into(),
            origin: rpc::SkillCatalogOrigin::Bundled,
            source: None,
            stars: None,
            updated_at: None,
        }],
        next: next.then(|| rpc::SkillCatalogCursor {
            id: id.into(),
            revision: "a".repeat(64),
        }),
    }
}

fn start(catalog: &mut SkillCatalog) {
    assert!(catalog.pending.is_none());
    catalog.pending = Some(catalog.queued.take().expect("one queued request"));
}

fn complete(catalog: &mut SkillCatalog, result: Result<SkillCatalogResponse, RpcError>) {
    let work = catalog.pending.take().expect("one active request");
    catalog.complete(work, result);
}

fn connect(catalog: &mut SkillCatalog, epoch: &str) {
    catalog.observe_connection(Some(EpochId::new(epoch).unwrap()));
}

#[test]
fn skill_catalog_waits_for_the_selected_runtime_and_distinguishes_errors_from_empty_results() {
    let mut catalog = SkillCatalog::default();
    catalog.act(SkillCatalogIntent::Toggle);
    catalog.reconcile(None);
    assert_eq!(
        catalog.screen.status(),
        Some("Waiting for the workspace connection…")
    );
    assert!(catalog.pending.is_none());
    connect(&mut catalog, "catalog");
    assert_eq!(catalog.screen.status(), Some("Loading skills…"));
    start(&mut catalog);
    complete(
        &mut catalog,
        Err(RpcError {
            code: RpcErrorCode::Internal,
            message: "Runtime unavailable".into(),
        }),
    );
    assert_eq!(catalog.screen.status(), Some("Runtime unavailable"));
    assert!(catalog.screen.page.is_none());
    send(&mut catalog, Action::Search("missing".into()));
    start(&mut catalog);
    let mut empty = page("cate/fixture", false);
    empty.skills.clear();
    complete(&mut catalog, Ok(SkillCatalogResponse::Page(empty)));
    assert_eq!(catalog.screen.status(), Some("No skills found."));
}

#[test]
fn skill_catalog_replaces_queries_and_rejects_cursors_from_older_results() {
    let mut catalog = SkillCatalog::default();
    connect(&mut catalog, "catalog");
    catalog.act(SkillCatalogIntent::Toggle);
    start(&mut catalog);
    send(&mut catalog, Action::Search("old query".into()));
    send(&mut catalog, Action::Search("final query".into()));
    assert!(catalog.cancel);
    assert!(catalog.pending.is_none());
    assert!(matches!(&catalog.queued,
        Some(SkillCatalogCommand::Page(request)) if request.query.as_deref() == Some("final query") && request.after.is_none()));
    start(&mut catalog);
    let first = page("cate/result", true);
    let next = first.next.clone().unwrap();
    complete(&mut catalog, Ok(SkillCatalogResponse::Page(first)));
    send(&mut catalog, Action::Next(next.clone()));
    start(&mut catalog);
    assert!(matches!(&catalog.pending,
        Some(SkillCatalogCommand::Page(request)) if request.query.as_deref() == Some("final query") && request.after.as_ref() == Some(&next)));
    complete(
        &mut catalog,
        Err(RpcError {
            code: RpcErrorCode::Conflict,
            message: "Catalog changed".into(),
        }),
    );
    assert!(catalog.screen.page.is_none());
    assert!(matches!(&catalog.queued,
        Some(SkillCatalogCommand::Page(request)) if request.query.as_deref() == Some("final query") && request.after.is_none()));
    start(&mut catalog);
    complete(
        &mut catalog,
        Ok(SkillCatalogResponse::Page(page("cate/fresh", true))),
    );
    send(&mut catalog, Action::Next(next));
    assert!(catalog.queued.is_none());
    assert_eq!(
        catalog.screen.page.as_ref().unwrap().skills[0].id,
        "cate/fresh"
    );
}

#[test]
fn skill_catalog_refresh_keeps_results_on_failure_and_rereads_the_filter_on_success() {
    use rpc::CatalogRefreshStatus as Status;

    let mut catalog = SkillCatalog::default();
    connect(&mut catalog, "catalog");
    catalog.act(SkillCatalogIntent::Toggle);
    send(&mut catalog, Action::Search("fixture".into()));
    start(&mut catalog);
    let first = page("cate/fixture-first", true);
    let next = first.next.clone().unwrap();
    complete(&mut catalog, Ok(SkillCatalogResponse::Page(first)));
    send(&mut catalog, Action::Next(next));
    start(&mut catalog);
    let second = page("cate/fixture-second", true);
    complete(&mut catalog, Ok(SkillCatalogResponse::Page(second.clone())));
    assert!(catalog.screen.later_page);

    for result in [
        Ok(SkillCatalogResponse::Refresh(Status::Busy)),
        Ok(SkillCatalogResponse::Refresh(Status::Unavailable)),
        Err(RpcError {
            code: RpcErrorCode::DeadlineExceeded,
            message: "Refresh timed out.".into(),
        }),
    ] {
        send(&mut catalog, Action::Refresh);
        assert!(matches!(catalog.queued, Some(SkillCatalogCommand::Refresh)));
        assert_eq!(catalog.screen.page(), Some(&second));
        start(&mut catalog);
        send(&mut catalog, Action::Refresh);
        assert!(catalog.queued.is_none());
        complete(&mut catalog, result);
        assert!(!catalog.screen.loading);
        assert!(catalog.screen.error.is_some());
        assert!(catalog.screen.later_page);
        assert_eq!(catalog.screen.page(), Some(&second));
        assert!(catalog.queued.is_none());
    }

    send(&mut catalog, Action::Refresh);
    start(&mut catalog);
    complete(
        &mut catalog,
        Ok(SkillCatalogResponse::Refresh(Status::Refreshed)),
    );
    assert!(catalog.screen.loading);
    assert!(catalog.screen.error.is_none());
    assert!(catalog.screen.page().is_none());
    assert!(!catalog.screen.later_page);
    assert!(
        matches!(&catalog.queued, Some(SkillCatalogCommand::Page(request))
        if request.query.as_deref() == Some("fixture") && request.after.is_none())
    );
}

#[test]
fn skill_catalog_closing_preview_or_reconnecting_retires_the_current_result() {
    let mut catalog = SkillCatalog::default();
    connect(&mut catalog, "catalog");
    catalog.act(SkillCatalogIntent::Toggle);
    start(&mut catalog);
    complete(
        &mut catalog,
        Ok(SkillCatalogResponse::Page(page("cate/fixture", false))),
    );
    send(&mut catalog, Action::Preview("cate/fixture".into()));
    start(&mut catalog);
    send(&mut catalog, Action::ClosePreview("cate/fixture".into()));
    assert!(catalog.screen.preview.is_none());
    assert!(catalog.cancel);
    assert!(catalog.pending.is_none());

    send(&mut catalog, Action::Preview("cate/fixture".into()));
    start(&mut catalog);
    complete(
        &mut catalog,
        Ok(SkillCatalogResponse::Preview(rpc::SkillPreview {
            id: "cate/fixture".into(),
            origin: rpc::SkillCatalogOrigin::Bundled,
            markdown: "# Fixture skill".into(),
        })),
    );
    assert!(matches!(&catalog.screen.preview,
        Some(preview) if matches!(&preview.content, PreviewContent::Ready(text) if &**text == "# Fixture skill")));

    connect(&mut catalog, "new-runtime");
    assert!(catalog.screen.preview.is_none());
    assert!(catalog.screen.page.is_none());
    assert!(
        matches!(&catalog.queued, Some(SkillCatalogCommand::Page(request)) if request.after.is_none())
    );
    let previous = catalog.screen.generation;
    catalog.act(SkillCatalogIntent::Toggle);
    catalog.act(SkillCatalogIntent::Toggle);
    catalog.act(SkillCatalogIntent::Action {
        generation: previous,
        action: Action::Search("old window".into()),
    });
    assert!(
        matches!(&catalog.queued, Some(SkillCatalogCommand::Page(request)) if request.query.is_none())
    );
}

#[test]
fn skill_catalog_management_discards_inventory_for_the_previous_selection() {
    let mut catalog = SkillCatalog::default();
    connect(&mut catalog, "catalog");
    catalog.act(SkillCatalogIntent::Toggle);
    start(&mut catalog);
    let mut entries = page("cate/first", false);
    entries.skills.extend(page("cate/second", false).skills);
    complete(&mut catalog, Ok(SkillCatalogResponse::Page(entries)));
    catalog.screen.management.trusted = true;
    let provider = AgentProvider::Codex;

    send(&mut catalog, Action::Manage("cate/first".into()));
    catalog.pending = Some(SkillCatalogCommand::Installations(
        rpc::CatalogInstallationsRequest {
            id: "cate/first".into(),
        },
    ));
    send(&mut catalog, Action::Manage("cate/second".into()));
    assert!(catalog.cancel);
    assert!(catalog.pending.is_none());
    catalog.complete(
        SkillCatalogCommand::Installations(rpc::CatalogInstallationsRequest {
            id: "cate/first".into(),
        }),
        Ok(SkillCatalogResponse::Installations(
            rpc::CatalogInstallationsSnapshot {
                id: "cate/first".into(),
                targets: Vec::new(),
            },
        )),
    );
    assert_eq!(
        catalog.screen.managed_installation("cate/second", provider),
        None
    );
    catalog.complete(
        SkillCatalogCommand::Installations(rpc::CatalogInstallationsRequest {
            id: "cate/second".into(),
        }),
        Ok(SkillCatalogResponse::Installations(
            rpc::CatalogInstallationsSnapshot {
                id: "cate/second".into(),
                targets: Vec::new(),
            },
        )),
    );
    assert_eq!(
        catalog.screen.managed_installation("cate/second", provider),
        Some(false)
    );
    send(
        &mut catalog,
        Action::RefreshManagement {
            id: "cate/second".into(),
        },
    );
    assert_eq!(
        catalog.screen.managed_installation("cate/second", provider),
        None
    );
}

#[test]
fn a_skill_install_target_is_withdrawn_when_the_workspace_detaches() {
    let mut catalog = SkillCatalog::default();
    let id = "cate/fixture";
    let provider = AgentProvider::Codex;
    let epoch = EpochId::new("catalog").unwrap();
    catalog.observe_connection(Some(epoch.clone()));
    catalog.act(SkillCatalogIntent::Toggle);
    start(&mut catalog);
    complete(
        &mut catalog,
        Ok(SkillCatalogResponse::Page(page(id, false))),
    );
    catalog
        .mutations
        .observe(&mut catalog.screen.management, Some(&epoch), true);
    send(&mut catalog, Action::Manage(id.into()));
    send(
        &mut catalog,
        Action::Provider {
            id: id.into(),
            provider,
        },
    );
    catalog.complete(
        SkillCatalogCommand::Installations(rpc::CatalogInstallationsRequest { id: id.into() }),
        Ok(SkillCatalogResponse::Installations(
            rpc::CatalogInstallationsSnapshot {
                id: id.into(),
                targets: Vec::new(),
            },
        )),
    );
    assert_eq!(
        catalog.screen.managed_installation(id, provider),
        Some(false)
    );

    catalog.reconcile(None);
    assert_eq!(catalog.screen.managed_installation(id, provider), None);
    send(
        &mut catalog,
        Action::Mutate {
            id: id.into(),
            provider,
            operation: MutationOperation::Install,
            expected: None,
        },
    );
    assert!(catalog.screen.management.busy.is_none());
    assert!(catalog.screen.mutation_outcome().is_none());
    assert_eq!(
        catalog.screen.status(),
        Some("Waiting for the workspace connection…")
    );
}
