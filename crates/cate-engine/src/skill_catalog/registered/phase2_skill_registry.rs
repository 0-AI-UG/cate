use super::*;
use cate_protocol::RpcMethod;
use cate_test_support::TestRun;
use cate_transport::RpcRequest;
use serde_json::{Value, json};
use std::{fs, future, path::Path};

const FIRST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECOND: &str = "cccccccccccccccccccccccccccccccccccccccc";
const TREE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn source(id: &str, repo: &str) -> rpc::SkillSource {
    rpc::SkillSource {
        id: id.into(),
        repo: repo.into(),
        reference: Some("main".into()),
        path: Some("skills".into()),
    }
}

async fn discovered(
    source: &rpc::SkillSource,
    commit: &str,
    name: &str,
) -> Vec<rpc::SkillCatalogEntry> {
    let mut requests = Vec::new();
    let entries = discover(source, |url, limit| {
        assert_eq!(url.host_str(), Some("api.github.com"));
        requests.push(url.path().to_owned());
        let reply = if limit == MAX_COMMIT_BYTES {
            json!({"sha": commit, "commit": {"tree": {"sha": TREE}}})
        } else {
            assert_eq!(limit, MAX_TREE_BYTES);
            json!({
                "sha": TREE,
                "truncated": false,
                "tree": [{"path": format!("skills/{name}/SKILL.md"), "mode": "100644", "type": "blob"}],
            })
        };
        future::ready(Ok(serde_json::to_vec(&reply).unwrap()))
    })
    .await
    .unwrap();
    assert_eq!(
        requests,
        [
            format!("/repos/{}/commits/main", source.repo),
            format!("/repos/{}/git/trees/{TREE}", source.repo),
        ]
    );
    entries
}

async fn install_snapshot(
    catalog: &BundledSkills,
    source: &rpc::SkillSource,
    entries: Vec<rpc::SkillCatalogEntry>,
) {
    catalog
        .registered
        .snapshots
        .lock()
        .await
        .insert(source.id.clone(), entries);
}

async fn catalog_page(catalog: &BundledSkills, query: Option<&str>) -> rpc::SkillCatalogPage {
    catalog
        .catalog_page(rpc::SkillCatalogRequest {
            query: query.map(str::to_owned),
            after: None,
        })
        .await
        .unwrap()
}

fn curated_bytes() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "generatedAt": "2099-12-01T00:00:00.000Z",
        "skills": [{
            "id": "fixture/curated-demo",
            "name": "Curated Demo",
            "stars": 17,
            "source": {"repo": "Owner/Repo", "ref": "main", "path": "skills/demo"},
        }],
    }))
    .unwrap()
}

#[tokio::test]
#[ignore = "gap: skill-registry-duplicate-source-precedence"]
async fn curated_metadata_wins_over_the_same_registered_repo_path() {
    let catalog = BundledSkills::open(None).await.unwrap();
    let duplicate = source("b0c971d3-566d-4fa0-8f32-f7053de9a7ec", "owner/repo");
    let separate = source("b0c971d3-566d-4fa0-8f32-f7053de9a7ed", "user/repo");
    install_snapshot(
        &catalog,
        &duplicate,
        discovered(&duplicate, FIRST, "demo").await,
    )
    .await;
    install_snapshot(
        &catalog,
        &separate,
        discovered(&separate, FIRST, "only").await,
    )
    .await;
    let refreshed = catalog.curated.refresh_bytes(&curated_bytes()).await;
    assert_eq!(refreshed.status, rpc::CatalogRefreshStatus::Refreshed);

    let page = catalog_page(&catalog, None).await;
    assert_eq!(catalog_page(&catalog, None).await, page);
    let matching = &catalog_page(&catalog, Some("OWNER/REPO")).await.skills;
    assert!(matching.iter().all(|entry| {
        let source = entry.source.as_ref().unwrap();
        source.repo == "owner/repo" && source.path.as_deref() == Some("skills/demo")
    }));
    assert!(
        matching
            .iter()
            .any(|entry| entry.origin == rpc::SkillCatalogOrigin::Curated
                && entry.id == "fixture/curated-demo"
                && entry.stars == Some(17))
    );
    assert_eq!(
        catalog_page(&catalog, Some("user/repo")).await.skills.len(),
        1
    );
    let actual: Vec<_> = matching
        .iter()
        .map(|entry| (&entry.id, entry.origin))
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "same normalized repository and path should show its curated row once: {actual:?}"
    );
}

#[tokio::test]
#[ignore = "gap: skill-registry-combined-refresh"]
async fn one_curated_refresh_also_invalidates_the_registered_snapshot() {
    let catalog = BundledSkills::open(None).await.unwrap();
    let registered = source("b0c971d3-566d-4fa0-8f32-f7053de9a7ec", "user/repo");
    let original = discovered(&registered, FIRST, "original").await;
    install_snapshot(&catalog, &registered, original.clone()).await;
    let initial = catalog_page(&catalog, None).await;
    let prior = initial.next.unwrap();
    assert_eq!(
        catalog_page(&catalog, Some("user/repo")).await.skills,
        original
    );

    let refreshed = catalog.curated.refresh_bytes(&curated_bytes()).await;
    assert_eq!(refreshed.status, rpc::CatalogRefreshStatus::Refreshed);
    let error = catalog
        .catalog_page(rpc::SkillCatalogRequest {
            query: None,
            after: Some(prior),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict);
    let after_curated_only = catalog_page(&catalog, Some("user/repo")).await;
    let updated = discovered(&registered, SECOND, "updated").await;
    install_snapshot(&catalog, &registered, updated.clone()).await;
    assert_eq!(
        catalog_page(&catalog, Some("user/repo")).await.skills,
        updated
    );

    assert_ne!(
        after_curated_only.skills, original,
        "an explicit curated refresh should also invalidate previous registered results"
    );
}

#[tokio::test]
async fn failed_curated_input_and_one_registered_source_keep_the_pinned_index_and_healthy_source() {
    let catalog = BundledSkills::open(None).await.unwrap();
    let pinned = catalog_page(&catalog, None).await;
    assert!(
        pinned
            .skills
            .iter()
            .all(|entry| entry.origin == rpc::SkillCatalogOrigin::Curated)
    );
    let unavailable = catalog
        .curated
        .refresh_bytes(b"fixture invalid response")
        .await;
    assert_eq!(unavailable.status, rpc::CatalogRefreshStatus::Unavailable);
    assert_eq!(catalog_page(&catalog, None).await, pinned);

    let broken = source("b0c971d3-566d-4fa0-8f32-f7053de9a7ec", "broken/repo");
    let healthy = source("b0c971d3-566d-4fa0-8f32-f7053de9a7ed", "working/repo");
    let broken = discover(&broken, |url, _| {
        assert_eq!(url.path(), "/repos/broken/repo/commits/main");
        future::ready(Err(failure(
            RpcErrorCode::ResourceExhausted,
            "fixture rate limit",
        )))
    });
    let (broken, healthy_entries) = tokio::join!(broken, discovered(&healthy, FIRST, "live"));
    assert_eq!(broken.unwrap_err().code, RpcErrorCode::ResourceExhausted);
    install_snapshot(&catalog, &healthy, healthy_entries.clone()).await;
    let merged = catalog_page(&catalog, None).await;
    assert_eq!(merged.curated_at, pinned.curated_at);
    assert_eq!(merged.skills[0], healthy_entries[0]);
    assert!(
        merged.skills[1..]
            .iter()
            .all(|entry| entry.origin == rpc::SkillCatalogOrigin::Curated)
    );
    assert!(
        catalog_page(&catalog, Some("broken/repo"))
            .await
            .skills
            .is_empty()
    );
}

#[tokio::test]
async fn native_skill_source_and_preview_requests_accept_no_caller_credentials() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("p");
    fs::create_dir(&root).unwrap();
    let runtime = crate::EngineConfig::new(&root, &fixture.root().join("d"))
        .unwrap()
        .start_local_terminals()
        .await
        .unwrap();
    let trust = runtime.trust();
    let catalog = Arc::new(BundledSkills::open(None).await.unwrap());
    let Reply::Ok(added) = catalog
        .call(
            &trust,
            RpcRequest {
                id: 1,
                method: rpc::ADD_SOURCE,
                params: json!({"repo": "owner/repo", "ref": "main", "path": "skills"}),
            },
        )
        .await
    else {
        panic!("private registered source should be admitted");
    };
    let source = rpc::AddSource::decode_output(added).unwrap();
    let entries = discovered(&source, FIRST, "demo").await;
    install_snapshot(&catalog, &source, entries.clone()).await;
    let prior_page = catalog_page(&catalog, None).await;

    // The Rust owner accepts the selected source or entry as its complete input.
    for account in [
        Value::Null,
        json!("first-fixture"),
        json!("second-fixture"),
        Value::Null,
    ] {
        for (method, id) in [
            (rpc::REFRESH_SOURCE, &source.id),
            (rpc::PREVIEW, &entries[0].id),
        ] {
            let reply = catalog
                .call(
                    &trust,
                    RpcRequest {
                        id: 2,
                        method,
                        params: json!({"id": id, "accountToken": &account}),
                    },
                )
                .await;
            assert!(
                matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest)
            );
        }
        let preview = catalog.preview_with(rpc::SkillPreviewRequest { id: entries[0].id.clone() }, |url| {
            assert_eq!(url.as_str(), format!(
                "https://api.github.com/repos/owner/repo/contents/skills/demo/SKILL.md?ref={FIRST}"
            ));
            future::ready(Ok(b"# Private fixture preview".to_vec()))
        }).await.unwrap();
        assert_eq!(preview.origin, rpc::SkillCatalogOrigin::Registered);
        assert_eq!(preview.markdown, "# Private fixture preview");
        assert_eq!(catalog_page(&catalog, None).await, prior_page);
    }
    runtime.serve(async {}).await.unwrap();
}
