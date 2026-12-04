use super::{BundledSkills, rpc};

async fn catalog_page() -> Vec<rpc::SkillCatalogEntry> {
    let mut catalog = BundledSkills::open(None).await.unwrap();
    catalog.skills.insert(
        "cate/first".into(),
        [("SKILL.md".into(), b"local bundled fixture".to_vec())].into(),
    );
    let index = br#"{
        "generatedAt":"2099-10-01T00:00:00.000Z",
        "skills":[
            {"id":"test/z-popular","name":"Popular","stars":5,
             "source":{"repo":"Example/Skills","ref":"main","path":"popular"}},
            {"id":"test/a-quiet","name":"Quiet","stars":1,
             "source":{"repo":"Example/Skills","ref":"main","path":"quiet"}},
            {"id":"cate/first","name":"Duplicate ID","stars":88,
             "source":{"repo":"Example/Skills","ref":"main","path":"duplicate"}},
            {"id":"test/first-alias","name":"Duplicate Path","stars":99,
             "source":{"repo":"0-AI-UG/Cate","ref":"main","path":"skills/first"}}
        ]
    }"#;
    assert_eq!(
        catalog.curated.refresh_bytes(index).await.status,
        rpc::CatalogRefreshStatus::Refreshed
    );
    let page = catalog
        .catalog_page(rpc::SkillCatalogRequest {
            query: None,
            after: None,
        })
        .await
        .unwrap();
    assert!(page.next.is_none());
    page.skills
}

#[tokio::test]
async fn the_bundled_row_precedes_curated_entries_and_replaces_both_aliases() {
    let entries = catalog_page().await;
    let [first, remaining @ ..] = entries.as_slice() else {
        panic!("the page must retain its bundled skill");
    };
    assert_eq!(first.id, "cate/first");
    assert_eq!(first.origin, rpc::SkillCatalogOrigin::Bundled);
    assert!(first.source.is_none());
    assert_eq!(remaining.len(), 2);
    assert!(
        remaining
            .iter()
            .all(|entry| entry.origin == rpc::SkillCatalogOrigin::Curated)
    );
    for (id, stars) in [("test/a-quiet", 1), ("test/z-popular", 5)] {
        assert_eq!(
            remaining.iter().find(|entry| entry.id == id).unwrap().stars,
            Some(stars)
        );
    }
}

#[tokio::test]
#[ignore = "gap: skill-catalog-browse-not-ranked-by-stars"]
async fn remaining_curated_skills_are_ranked_by_stars_after_the_bundled_row() {
    let entries = catalog_page().await;
    assert_eq!(entries.first().unwrap().id, "cate/first");
    let browse: Vec<_> = entries
        .iter()
        .filter(|entry| entry.origin == rpc::SkillCatalogOrigin::Curated)
        .map(|entry| (entry.id.as_str(), entry.stars))
        .collect();
    assert_eq!(
        browse,
        [("test/z-popular", Some(5)), ("test/a-quiet", Some(1))]
    );
}
