//! The native bundle, catalog and provider install surfaces for Markdown skills.
use super::*;
use cate_foundation::{ENGINE_SKILL_CATALOG, sha256_hex};
use cate_model::AgentProvider;
use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};
use serde_json::json;

fn with_skills(fixture: &TestRun, config: EngineConfig, skills: &[(&str, &str)]) -> EngineConfig {
    let assets = skills
        .iter()
        .map(|(name, markdown)| (*name, "SKILL.md", markdown.as_bytes()))
        .collect::<Vec<_>>();
    with_bundle_members(fixture, config, &assets)
}

fn with_bundle_members(
    fixture: &TestRun,
    config: EngineConfig,
    members: &[(&str, &str, &[u8])],
) -> EngineConfig {
    let bundle = fixture.root().join("bundle");
    let license = b"private fixture license";
    fs::create_dir_all(bundle.join("licenses")).unwrap();
    fs::write(bundle.join("licenses/fixture.txt"), license).unwrap();
    let mut assets = Vec::new();
    for (name, relative, bytes) in members {
        let entry = format!("skills/{name}/{relative}");
        let file = bundle.join(&entry);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, bytes).unwrap();
        assets.push(json!({
            "path": format!("assets/{entry}"), "sha256": sha256_hex(bytes),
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

#[test]
fn a_bundled_skill_binary_companion_is_installed_and_read_back_byte_for_byte() {
    run(async {
        let (fixture, config) = config();
        let binary = [0xff, 0x00, 0x80, 0x01];
        let config = with_bundle_members(
            &fixture,
            config,
            &[
                ("binary", "SKILL.md", b"body"),
                ("binary", "samples/asset.bin", &binary),
            ],
        );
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
        let mut peer = Peer::open(&config, Some(72), false).await;
        let request = skill::BundledSkillTarget {
            id: "cate/binary".into(),
            provider: AgentProvider::Codex,
        };
        let installed =
            output::<skill::InstallBundled>(peer.call::<skill::InstallBundled>(&request).await);
        let root = config.runtime.workspace();
        let entry = root.join(installed.entry);
        assert_eq!(fs::read(&entry).unwrap(), b"body");
        let directory = entry.parent().unwrap();
        assert_eq!(
            fs::read(directory.join("samples/asset.bin")).unwrap(),
            binary
        );
        let record = serde_json::from_slice::<serde_json::Value>(
            &fs::read(directory.join(".cate-skill.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(record["files"]["samples/asset.bin"], sha256_hex(&binary));
        let source = output::<skill::ReadBundled>(
            peer.call::<skill::ReadBundled>(&skill::BundledSkillFileRequest {
                id: request.id.clone(),
                path: "samples/asset.bin".into(),
                offset: 0,
            })
            .await,
        );
        assert_eq!(source.bytes, binary);
        assert_eq!(source.next_offset, None);
        let removal =
            output::<skill::RemoveBundled>(peer.call::<skill::RemoveBundled>(&request).await);
        assert!(!entry.exists());
        assert!(
            !directory.exists(),
            "unmodified owner directory should be retired: {removal:?}"
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn a_traversing_bundle_member_cannot_reach_the_skill_install_surface() {
    run(async {
        let (fixture, config) = config();
        let config = with_skills(&fixture, config, &[("bounded", "fixture")]);
        let root = config.runtime.workspace();
        fs::write(root.join("keep.txt"), b"unchanged workspace").unwrap();
        let catalog = fixture.root().join("bundle").join(ENGINE_SKILL_CATALOG);
        let original = fs::read(&catalog).unwrap();
        for path in [
            "assets/skills/bounded/../SKILL.md",
            "assets/skills/bounded/nested//SKILL.md",
            "assets/skills/bounded/C:\\absolute.bin",
        ] {
            let mut changed: serde_json::Value = serde_json::from_slice(&original).unwrap();
            changed["assets"][0]["path"] = json!(path);
            let invalid = serde_json::to_vec(&changed).unwrap();
            fs::write(&catalog, &invalid).unwrap();
            let failed = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await;
            let error = failed
                .err()
                .expect("an unsafe member must fail bundle admission");
            assert!(
                error
                    .to_string()
                    .contains("skill archive path or source/license record is invalid"),
                "{path}: {error}"
            );
            assert!(!config.runtime.socket().exists());
            assert!(!root.join(".codex").exists());
            assert_eq!(
                fs::read(root.join("keep.txt")).unwrap(),
                b"unchanged workspace"
            );
            assert_eq!(fs::read(&catalog).unwrap(), invalid);
        }
        fs::write(catalog, original).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let bundle = output::<skill::Bundled>(
            peer.call::<skill::Bundled>(&skill::BundledSkillRequest { after: None })
                .await,
        );
        assert_eq!(bundle.skills[0].id, "cate/bounded");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn a_later_provider_directory_is_seeded_and_records_exact_wanted_intent() {
    use cate_protocol::{runtime_rpc, trust_rpc};

    run(async {
        let (fixture, config) = config();
        let config = with_skills(
            &fixture,
            config,
            &[(
                "cate-cli",
                "---\nname: cate-cli\n---\nselected bundled body",
            )],
        );
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(69), false).await;
        let workspace = config.runtime.workspace();
        let provider = workspace.join(".claude");
        let marker = workspace.join(".cate/bundled-skill-seeds/claude-code/cate-cli");
        let setting = |enabled| runtime_rpc::WorkspaceSettingChange {
            key: "cliSkillInstallEnabled".into(),
            value: json!(enabled),
        };
        assert!(matches!(
            peer.call::<runtime_rpc::SetWorkspaceSetting>(&setting(false))
                .await,
            Reply::Ok(_)
        ));
        assert!(matches!(
            peer.call::<trust_rpc::Change>(&TrustChange {
                expected: trust.current().cursor,
                trusted: true
            })
            .await,
            Reply::Ok(_)
        ));
        assert!(!provider.exists());
        assert!(!marker.exists());
        fs::create_dir(&provider).unwrap();
        assert!(matches!(
            peer.call::<runtime_rpc::SetWorkspaceSetting>(&setting(true))
                .await,
            Reply::Ok(_)
        ));
        let entry = provider.join("skills/cate-cli/SKILL.md");
        timeout(Duration::from_secs(5), async {
            while !entry.is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("native seed did not reconcile the new provider directory");
        assert_eq!(
            fs::read(entry).unwrap(),
            b"---\nname: cate-cli\n---\nselected bundled body"
        );
        assert_eq!(fs::read(marker).unwrap(), b"wanted-v1\n");
        assert!(!workspace.join(".codex").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn bundled_seed_upgrade_refreshes_clean_provider_and_preserves_a_dirty_other_provider() {
    use cate_protocol::{runtime_rpc, trust_rpc};

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace().to_owned();
        let data = config.data.root.clone();
        for name in [".claude", ".codex", ".opencode"] {
            fs::create_dir(workspace.join(name)).unwrap();
        }
        let previous = with_bundle_members(
            &fixture,
            config,
            &[
                (
                    "cate-cli",
                    "SKILL.md",
                    b"---\nname: cate-cli\n---\nold edition",
                ),
                (
                    "cate-cli",
                    "references/obsolete.md",
                    b"owned older resource",
                ),
            ],
        );
        let runtime = previous
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&previous, Some(72), false).await;
        let setting = runtime_rpc::WorkspaceSettingChange {
            key: "cliSkillInstallEnabled".into(),
            value: json!(true),
        };
        assert!(matches!(
            peer.call::<runtime_rpc::SetWorkspaceSetting>(&setting)
                .await,
            Reply::Ok(_)
        ));
        assert!(matches!(
            peer.call::<trust_rpc::Change>(&TrustChange {
                expected: trust.current().cursor,
                trusted: true
            })
            .await,
            Reply::Ok(_)
        ));
        let codex = workspace.join(".codex/skills/cate-cli");
        let claude = workspace.join(".claude/skills/cate-cli");
        let opencode = workspace.join(".opencode/skills/cate-cli");
        for dir in [&codex, &claude, &opencode] {
            assert_eq!(
                fs::read(dir.join("SKILL.md")).unwrap(),
                b"---\nname: cate-cli\n---\nold edition"
            );
        }
        fs::write(
            claude.join("references/obsolete.md"),
            b"locally edited reference",
        )
        .unwrap();
        fs::write(opencode.join("SKILL.md"), b"locally edited body").unwrap();
        let claude_record = fs::read(claude.join(".cate-skill.json")).unwrap();
        let opencode_record = fs::read(opencode.join(".cate-skill.json")).unwrap();
        drop((trust, peer));
        stop.send(()).unwrap();
        task.await.unwrap();

        let next = with_bundle_members(
            &fixture,
            EngineConfig::new(&workspace, &data).unwrap(),
            &[
                (
                    "cate-cli",
                    "SKILL.md",
                    b"---\nname: cate-cli\n---\nnew edition",
                ),
                ("cate-cli", "references/current.md", b"current resource"),
            ],
        );
        let (stop, task) = start(&next).await;
        assert_eq!(
            fs::read(codex.join("SKILL.md")).unwrap(),
            b"---\nname: cate-cli\n---\nnew edition"
        );
        assert_eq!(
            fs::read(codex.join("references/current.md")).unwrap(),
            b"current resource"
        );
        assert!(!codex.join("references/obsolete.md").exists());
        assert_eq!(
            fs::read(claude.join("SKILL.md")).unwrap(),
            b"---\nname: cate-cli\n---\nold edition"
        );
        assert_eq!(
            fs::read(claude.join("references/obsolete.md")).unwrap(),
            b"locally edited reference"
        );
        assert_eq!(
            fs::read(claude.join(".cate-skill.json")).unwrap(),
            claude_record
        );
        assert_eq!(
            fs::read(opencode.join("SKILL.md")).unwrap(),
            b"locally edited body"
        );
        assert_eq!(
            fs::read(opencode.join("references/obsolete.md")).unwrap(),
            b"owned older resource"
        );
        assert_eq!(
            fs::read(opencode.join(".cate-skill.json")).unwrap(),
            opencode_record
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn a_quoted_frontmatter_name_matches_the_provider_install_directory() {
    run(async {
        let (fixture, config) = config();
        let markdown = "---\nname: \"quoted\"\n---\n";
        let config = with_skills(&fixture, config, &[("quoted", markdown)]);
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
        let mut peer = Peer::open(&config, Some(69), false).await;
        let installed = output::<skill::InstallBundled>(
            peer.call::<skill::InstallBundled>(&skill::BundledSkillTarget {
                id: "cate/quoted".into(),
                provider: AgentProvider::ClaudeCode,
            })
            .await,
        );
        assert_eq!(installed.entry, ".claude/skills/quoted/SKILL.md");
        assert_eq!(
            fs::read_to_string(config.runtime.workspace().join(installed.entry)).unwrap(),
            markdown
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
