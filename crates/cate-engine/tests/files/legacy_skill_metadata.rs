//! The native bundle, catalog and provider install surfaces for Markdown skills.
use super::*;
use cate_foundation::{ENGINE_SKILL_CATALOG, sha256_hex};
use cate_model::AgentProvider;
use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};
use serde_json::json;

fn with_skills(fixture: &TestRun, config: EngineConfig, skills: &[(&str, &str)]) -> EngineConfig {
    let bundle = fixture.root().join("bundle");
    let license = b"private fixture license";
    fs::create_dir_all(bundle.join("licenses")).unwrap();
    fs::write(bundle.join("licenses/fixture.txt"), license).unwrap();
    let mut assets = Vec::new();
    for (name, markdown) in skills {
        let entry = format!("skills/{name}/SKILL.md");
        let file = bundle.join(&entry);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, markdown).unwrap();
        assets.push(json!({
            "path": format!("assets/{entry}"), "sha256": sha256_hex(markdown.as_bytes()),
            "source": "https://fixture.invalid/skill", "license": "MIT",
            "license_file": "assets/licenses/fixture.txt", "license_sha256": sha256_hex(license),
        }));
    }
    fs::write(
        bundle.join(ENGINE_SKILL_CATALOG),
        json!({"schema": 2, "pending": [], "assets": assets}).to_string(),
    )
    .unwrap();
    config.with_bundled_skill_root(&bundle).unwrap()
}

fn output<M: RpcMethod>(reply: Reply) -> M::Output {
    let Reply::Ok(value) = reply else {
        panic!("{} failed: {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}

#[test]
fn a_skill_without_frontmatter_keeps_its_plain_preview_without_metadata() {
    run(async {
        let (fixture, config) = config();
        let config = with_skills(&fixture, config, &[("plain-body", "just a body")]);
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let preview = output::<skill::Preview>(
            peer.call::<skill::Preview>(&skill::SkillPreviewRequest {
                id: "cate/plain-body".into(),
            })
            .await,
        );
        assert_eq!(preview.markdown, "just a body");
        let page = output::<skill::Catalog>(
            peer.call::<skill::Catalog>(&skill::SkillCatalogRequest {
                query: None,
                after: None,
            })
            .await,
        );
        let row = page
            .skills
            .iter()
            .find(|row| row.id == "cate/plain-body")
            .unwrap();
        assert_eq!(row.name, "plain-body");
        let catalog = serde_json::to_value(row).unwrap();
        assert!(catalog["description"].is_null());
        assert!(catalog["tags"].as_array().is_none_or(Vec::is_empty));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
#[ignore = "gap: native-skill-frontmatter-catalog-projection"]
fn native_skill_catalog_projects_frontmatter_without_changing_preview_bytes() {
    const PLAIN: &str = "---\nname: vercel-composition-patterns\ndescription:\n  React composition patterns that scale. Use when refactoring components with\n  boolean prop proliferation, building flexible component libraries, or\n  designing reusable APIs.\nlicense: MIT\nmetadata:\n  author: vercel\ntags: [react, composition]\n---";
    const LONG_DESCRIPTION: &str = "React composition patterns that scale. Use when refactoring components with boolean prop proliferation, building flexible component libraries, or designing reusable APIs.";
    let crlf = PLAIN.replace('\n', "\r\n");
    let cases = [
        (
            "tagged",
            "---\nname: pdf-tools\ndescription: Fill and merge PDFs\ntags: pdf, documents\n---\n\nBody",
            Some("pdf-tools"),
            Some("Fill and merge PDFs"),
            &["pdf", "documents"][..],
        ),
        (
            "quoted-header",
            "---\nname: \"quoted\"\n---\n",
            Some("quoted"),
            None,
            &[],
        ),
        (
            "folded",
            "---\nname: demo\ndescription: >\n  First line\n  second line\n---\n",
            Some("demo"),
            Some("First line second line"),
            &[],
        ),
        (
            "literal",
            "---\nname: demo\ndescription: |\n  First line\n  second line\n---\n",
            Some("demo"),
            Some("First line\nsecond line"),
            &[],
        ),
        (
            "plain-lf",
            PLAIN,
            Some("vercel-composition-patterns"),
            Some(LONG_DESCRIPTION),
            &["react", "composition"],
        ),
        (
            "plain-crlf",
            crlf.as_str(),
            Some("vercel-composition-patterns"),
            Some(LONG_DESCRIPTION),
            &["react", "composition"],
        ),
        (
            "paragraphs",
            "---\ndescription: First line\n  continued here.\n\n  Second paragraph.\nname: demo\n---",
            Some("demo"),
            Some("First line continued here.\nSecond paragraph."),
            &[],
        ),
        (
            "quoted-description",
            "---\ndescription: \"Use React: composition patterns\"\n---",
            None,
            Some("Use React: composition patterns"),
            &[],
        ),
        (
            "empty-description",
            "---\ndescription:\nname: demo\n---",
            Some("demo"),
            Some(""),
            &[],
        ),
    ];
    run(async {
        let (fixture, config) = config();
        let files = cases
            .iter()
            .map(|(id, markdown, ..)| (*id, *markdown))
            .collect::<Vec<_>>();
        let config = with_skills(&fixture, config, &files);
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let page = output::<skill::Catalog>(
            peer.call::<skill::Catalog>(&skill::SkillCatalogRequest {
                query: None,
                after: None,
            })
            .await,
        );
        let mut missing = Vec::new();
        for (id, markdown, name, description, tags) in cases {
            let id = format!("cate/{id}");
            let preview = output::<skill::Preview>(
                peer.call::<skill::Preview>(&skill::SkillPreviewRequest { id: id.clone() })
                    .await,
            );
            assert_eq!(preview.markdown, markdown);
            assert_eq!(preview.origin, skill::SkillCatalogOrigin::Bundled);
            let row = page.skills.iter().find(|row| row.id == id).unwrap();
            let actual = serde_json::to_value(row).unwrap();
            if name.is_some_and(|expected| actual["name"] != expected)
                || description.is_some_and(|expected| actual["description"] != expected)
                || (!tags.is_empty() && actual["tags"] != json!(tags))
            {
                missing.push((id, row.name.clone()));
            }
        }
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(
            missing.is_empty(),
            "the catalog did not project Markdown metadata for these admitted previews: {missing:?}"
        );
    });
}

#[test]
#[ignore = "gap: native-skill-install-frontmatter-name"]
fn installed_opencode_skills_receive_the_provider_safe_frontmatter_name() {
    let cases = [
        ("rename", "---\nname: old\ndescription: d\n---\nbody"),
        ("added", "---\ndescription: d\n---\nbody"),
        ("fresh", "just a body"),
    ];
    run(async {
        let (fixture, config) = config();
        let config = with_skills(&fixture, config, &cases);
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(68), false).await;
        let mut unnormalized = Vec::new();
        for (slug, original) in cases {
            let installed = output::<skill::InstallBundled>(
                peer.call::<skill::InstallBundled>(&skill::BundledSkillTarget {
                    id: format!("cate/{slug}"),
                    provider: AgentProvider::OpenCode,
                })
                .await,
            );
            assert!(installed.entry.ends_with(&format!("/{slug}/SKILL.md")));
            let content =
                fs::read_to_string(config.runtime.workspace().join(installed.entry)).unwrap();
            let expected_name = format!("name: {slug}");
            if !content.lines().any(|line| line == expected_name)
                || content.lines().any(|line| line == "name: old")
            {
                unnormalized.push((slug, content == original));
            }
            assert!(content.contains(if slug == "fresh" {
                "just a body"
            } else {
                "body"
            }));
            if slug != "fresh" {
                assert!(content.contains("description: d"));
            }
        }
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(
            unnormalized.is_empty(),
            "provider installs missing normalized frontmatter (slug, original bytes retained): {unnormalized:?}"
        );
    });
}
