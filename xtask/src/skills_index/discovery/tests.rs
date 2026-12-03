use super::*;
use cate_test_support::TestRun;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};

const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TREE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TIMESTAMP: &str = "2026-09-29T13:03:10.640Z";
const REPOSITORY_PATH: &str = "/api/repos/example/skills";
const COMMIT_PATH: &str = "/api/repos/example/skills/commits/release%2Fv2";
const TREE_PATH: &str =
    "/api/repos/example/skills/git/trees/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb?recursive=1";
const RAW_PATH: &str =
    "/raw/example/skills/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/skills/one/SKILL.md";
const SECOND_RAW_PATH: &str =
    "/raw/example/skills/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/skills/two/SKILL.md";
const SKILL: &str = "---\nname: One Skill\ndescription: Public skill\n---\n";
const SKILL_BLOB_ID: &str = "bba48fd63057d96f002144bc81f8ccee8b50f99b";

struct Reply {
    path: &'static str,
    status: &'static str,
    headers: &'static str,
    body: String,
}

impl Reply {
    fn json(path: &'static str, body: Value) -> Self {
        Self {
            path,
            status: "200 OK",
            headers: "Content-Type: application/json\r\n",
            body: body.to_string(),
        }
    }

    fn raw(path: &'static str, body: &str) -> Self {
        Self {
            path,
            status: "200 OK",
            headers: "",
            body: body.to_owned(),
        }
    }
}

async fn serve(replies: Vec<Reply>) -> (Github, JoinHandle<()>) {
    serve_with_token(replies, None).await
}

async fn serve_with_token(
    replies: Vec<Reply>,
    token: Option<&'static str>,
) -> (Github, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let github = Github::new(
        Url::parse(&format!("http://{address}/api/")).unwrap(),
        Url::parse(&format!("http://{address}/raw/")).unwrap(),
        token.map(|token| {
            let header = authorization_header(token).unwrap();
            assert!(header.is_sensitive());
            header
        }),
    )
    .unwrap();
    let task = tokio::spawn(async move {
        for reply in replies {
            let (stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut socket = BufReader::new(stream);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(line.trim_end(), format!("GET {} HTTP/1.1", reply.path));
            let mut authorization = None;
            loop {
                line.clear();
                let read = socket.read_line(&mut line).await.unwrap();
                assert!(read > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("authorization")
                {
                    authorization = Some(value.trim().to_owned());
                }
            }
            let expected_auth = token
                .filter(|_| reply.path.starts_with("/api/"))
                .map(|token| format!("Bearer {token}"));
            assert_eq!(authorization, expected_auth);
            let response = format!(
                "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: {}\r\n{}\r\n{}",
                reply.status,
                reply.body.len(),
                reply.headers,
                reply.body
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    });
    (github, task)
}

fn inputs() -> (Declarations, Index) {
    let declarations = serde_json::from_value(json!({
        "version": 1,
        "sources": [
            {"id": "cate", "repo": "example/cate", "path": "skills", "firstParty": true},
            {"id": "fixture", "repo": "example/skills", "ref": "release/v2", "path": "skills"}
        ]
    }))
    .unwrap();
    let candidates = serde_json::from_value(json!({
        "generatedAt": "2026-09-28T13:03:10.640Z",
        "skills": [
            {"id": "cate/retained", "name": "Retained", "description": "First-party candidate",
             "source": {"repo": "example/cate", "ref": "main", "path": "skills/retained"}},
            {"id": "fixture/stale", "name": "Stale", "description": "Previous discovery",
             "source": {"repo": "example/skills", "ref": "release/v2", "path": "skills/stale"},
             "stars": 99_999}
        ]
    }))
    .unwrap();
    (declarations, candidates)
}

fn repository() -> Reply {
    Reply::json(
        REPOSITORY_PATH,
        json!({
            "default_branch": "default-must-not-be-used",
            "private": false,
            "stargazers_count": 12_345,
            "pushed_at": "2026-09-28T14:15:16Z"
        }),
    )
}

fn commit() -> Reply {
    Reply::json(
        COMMIT_PATH,
        json!({"sha": COMMIT, "commit": {"tree": {"sha": TREE}}}),
    )
}

fn tree(truncated: bool, items: Value) -> Reply {
    Reply::json(
        TREE_PATH,
        json!({"sha": TREE, "truncated": truncated, "tree": items}),
    )
}

fn blob(path: &str, contents: &str) -> Value {
    json!({
        "path": path,
        "mode": "100644",
        "type": "blob",
        "size": contents.len(),
        "sha": git_blob_id(contents.as_bytes()).unwrap().to_string(),
    })
}

#[tokio::test]
async fn skills_index_discovers_pinned_scoped_skills_after_a_bounded_retry() {
    let contents = "---\r\nname: One Skill\r\ndescription: >-\r\n  A useful\r\n  description\r\ntags: [tools, fixture]\r\n---\r\nBody";
    let rate_limited = Reply {
        path: REPOSITORY_PATH,
        status: "429 Too Many Requests",
        headers: "Retry-After: 0\r\n",
        body: String::new(),
    };
    let (github, server) = serve_with_token(
        vec![
            rate_limited,
            repository(),
            commit(),
            tree(
                false,
                json!([
                    blob("skills/one/SKILL.md", contents),
                    {"path":"skills-other/no/SKILL.md","mode":"100644","type":"blob"},
                    {"path":"skills/link/SKILL.md","mode":"120000","type":"blob"}
                ]),
            ),
            Reply::raw(RAW_PATH, contents),
        ],
        Some("fixture-only-token"),
    )
    .await;
    let (sources, candidates) = inputs();
    let run = TestRun::new().unwrap();
    let output = run.root().join("catalog.json");
    fs::write(&output, "previous").unwrap();
    discover_and_publish(
        &github,
        sources,
        FirstParty::Snapshot(candidates),
        TIMESTAMP,
        &output,
    )
    .await
    .unwrap();
    server.await.unwrap();

    let bytes = fs::read(&output).unwrap();
    let published = cate_protocol::skill_rpc::CuratedSkillSeed::decode(&bytes).unwrap();
    assert_eq!(published.generated_at, TIMESTAMP);
    assert_eq!(published.skills.len(), 2);
    assert_eq!(published.skills[0].id, "cate/retained");
    assert_eq!(published.skills[1].id, "fixture/one-skill");
    assert_eq!(
        published.skills[1].source.reference.as_deref(),
        Some(COMMIT)
    );
    assert_eq!(
        published.skills[1].source.path.as_deref(),
        Some("skills/one")
    );
    assert_eq!(published.skills[1].stars, Some(12_345));
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["skills"][1]["description"], "A useful description");
    assert_eq!(json["skills"][1]["tags"], json!(["tools", "fixture"]));
    assert_eq!(fs::read_dir(run.root()).unwrap().count(), 1);
}

#[tokio::test]
async fn skills_index_preserves_the_snapshot_after_truncation_rate_limit_or_interruption() {
    let original = b"previous published snapshot\n";
    let run = TestRun::new().unwrap();
    let output = run.root().join("catalog.json");
    fs::write(&output, original).unwrap();
    let scenarios = [
        vec![repository(), commit(), tree(true, json!([]))],
        vec![Reply {
            path: REPOSITORY_PATH,
            status: "403 Forbidden",
            headers: "Retry-After: 120\r\nX-RateLimit-Remaining: 0\r\n",
            body: String::new(),
        }],
        vec![
            repository(),
            commit(),
            tree(
                false,
                json!([
                    blob("skills/one/SKILL.md", SKILL),
                    blob("skills/two/SKILL.md", SKILL),
                ]),
            ),
            Reply::raw(RAW_PATH, SKILL),
        ],
    ];
    for responses in scenarios {
        let (github, server) = serve(responses).await;
        let (sources, candidates) = inputs();
        assert!(
            discover_and_publish(
                &github,
                sources,
                FirstParty::Snapshot(candidates),
                TIMESTAMP,
                &output
            )
            .await
            .is_err()
        );
        server.await.unwrap();
        assert_eq!(fs::read(&output).unwrap(), original);
        assert_eq!(fs::read_dir(run.root()).unwrap().count(), 1);
    }
}

#[tokio::test]
async fn skills_index_rejects_a_short_successful_blob_and_preserves_the_index() {
    let (github, server) = serve(vec![
        repository(),
        commit(),
        tree(
            false,
            json!([
                blob("skills/one/SKILL.md", SKILL),
                blob(
                    "skills/two/SKILL.md",
                    "---\nname: Two\ndescription: Another skill\n---\n"
                ),
            ]),
        ),
        Reply::raw(RAW_PATH, SKILL),
        // Content-Length agrees with this HTTP body, but the Git tree does not.
        Reply::raw(SECOND_RAW_PATH, "---\nname: Two\n"),
    ])
    .await;
    let (sources, candidates) = inputs();
    let run = TestRun::new().unwrap();
    let output = run.root().join("catalog.json");
    let previous = b"previous published snapshot\n";
    fs::write(&output, previous).unwrap();
    let error = discover_and_publish(
        &github,
        sources,
        FirstParty::Snapshot(candidates),
        TIMESTAMP,
        &output,
    )
    .await
    .unwrap_err();
    server.await.unwrap();
    assert_eq!(
        error.to_string(),
        "GitHub skill blob size does not match the tree for fixture"
    );
    assert_eq!(fs::read(&output).unwrap(), previous);
    assert_eq!(fs::read_dir(run.root()).unwrap().count(), 1);
}

#[tokio::test]
async fn skills_index_rejects_a_same_size_blob_substitution_and_can_retry() {
    let substituted = SKILL.replace("One Skill", "Two Skill");
    assert_eq!(substituted.len(), SKILL.len());
    let entry = json!({"path": "skills/one/SKILL.md", "mode": "100644", "type": "blob",
                       "size": SKILL.len(), "sha": SKILL_BLOB_ID});
    let run = TestRun::new().unwrap();
    let output = run.root().join("catalog.json");
    let previous = b"previous published snapshot\n";
    fs::write(&output, previous).unwrap();

    for body in [substituted.as_str(), SKILL] {
        let (github, server) = serve(vec![
            repository(),
            commit(),
            tree(false, json!([entry.clone()])),
            Reply::raw(RAW_PATH, body),
        ])
        .await;
        let (sources, candidates) = inputs();
        let result = discover_and_publish(
            &github,
            sources,
            FirstParty::Snapshot(candidates),
            TIMESTAMP,
            &output,
        )
        .await;
        server.await.unwrap();
        if body == SKILL {
            result.unwrap();
            let bytes = fs::read(&output).unwrap();
            let published = cate_protocol::skill_rpc::CuratedSkillSeed::decode(&bytes).unwrap();
            assert_eq!(published.skills.len(), 2);
            assert_eq!(published.skills[1].id, "fixture/one-skill");
            assert_eq!(
                published.skills[1].source.reference.as_deref(),
                Some(COMMIT)
            );
        } else {
            assert_eq!(
                result.unwrap_err().to_string(),
                "GitHub skill blob ID does not match the tree for fixture"
            );
            assert_eq!(fs::read(&output).unwrap(), previous);
        }
        assert_eq!(fs::read_dir(run.root()).unwrap().count(), 1);
    }
}

#[tokio::test]
async fn skills_index_requires_nonzero_tree_blob_ids_before_downloading() {
    let run = TestRun::new().unwrap();
    let output = run.root().join("catalog.json");
    let previous = b"previous published snapshot\n";
    fs::write(&output, previous).unwrap();
    for id in [
        None,
        Some("bad-blob-id"),
        Some("0000000000000000000000000000000000000000"),
    ] {
        let mut entry = blob("skills/one/SKILL.md", SKILL);
        if let Some(id) = id {
            entry["sha"] = json!(id);
        } else {
            entry.as_object_mut().unwrap().remove("sha");
        }
        let (github, server) =
            serve(vec![repository(), commit(), tree(false, json!([entry]))]).await;
        let (sources, candidates) = inputs();
        let error = discover_and_publish(
            &github,
            sources,
            FirstParty::Snapshot(candidates),
            TIMESTAMP,
            &output,
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        assert_eq!(
            error.to_string(),
            "GitHub returned a missing or invalid skill blob ID for fixture"
        );
        assert_eq!(fs::read(&output).unwrap(), previous);
    }
}

#[tokio::test]
async fn skills_index_requires_public_repositories_before_crawling_and_can_retry() {
    let run = TestRun::new().unwrap();
    let output = run.root().join("catalog.json");
    let previous = b"previous published snapshot\n";
    fs::write(&output, previous).unwrap();

    for (metadata, error_text) in [
        (
            json!({"default_branch": "main", "private": true, "stargazers_count": 12_345}),
            "GitHub repository for fixture is private",
        ),
        (
            json!({"default_branch": "main", "stargazers_count": 12_345}),
            "missing field `private`",
        ),
    ] {
        let (github, server) = serve_with_token(
            vec![Reply::json(REPOSITORY_PATH, metadata)],
            Some("fixture-only-token"),
        )
        .await;
        let (sources, candidates) = inputs();
        let error = discover_and_publish(
            &github,
            sources,
            FirstParty::Snapshot(candidates),
            TIMESTAMP,
            &output,
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        assert!(error.to_string().contains(error_text), "{error}");
        assert_eq!(fs::read(&output).unwrap(), previous);
        assert_eq!(fs::read_dir(run.root()).unwrap().count(), 1);
    }

    let (github, server) = serve_with_token(
        vec![
            repository(),
            commit(),
            tree(false, json!([blob("skills/one/SKILL.md", SKILL)])),
            Reply::raw(RAW_PATH, SKILL),
        ],
        Some("fixture-only-token"),
    )
    .await;
    let (sources, candidates) = inputs();
    discover_and_publish(
        &github,
        sources,
        FirstParty::Snapshot(candidates),
        TIMESTAMP,
        &output,
    )
    .await
    .unwrap();
    server.await.unwrap();
    let published = cate_protocol::skill_rpc::CuratedSkillSeed::decode(&fs::read(&output).unwrap())
        .expect("public crawl published a catalog");
    assert_eq!(published.skills.len(), 2);
    assert_eq!(
        published.skills[1].source.reference.as_deref(),
        Some(COMMIT)
    );
    assert_eq!(fs::read_dir(run.root()).unwrap().count(), 1);
}

#[tokio::test]
async fn skills_index_does_not_crawl_a_repository_below_the_star_floor() {
    let (github, server) = serve(vec![Reply::json(
        REPOSITORY_PATH,
        json!({"default_branch": "main", "private": false, "stargazers_count": 9_999}),
    )])
    .await;
    let (sources, candidates) = inputs();
    let run = TestRun::new().unwrap();
    let output = run.root().join("catalog.json");
    discover_and_publish(
        &github,
        sources,
        FirstParty::Snapshot(candidates),
        TIMESTAMP,
        &output,
    )
    .await
    .unwrap();
    server.await.unwrap();
    let bytes = fs::read(output).unwrap();
    let published = cate_protocol::skill_rpc::CuratedSkillSeed::decode(&bytes).unwrap();
    assert_eq!(published.skills.len(), 1);
    assert_eq!(published.skills[0].id, "cate/retained");
}

#[test]
fn skills_index_limits_aggregate_candidate_metadata() {
    let (_, candidates) = inputs();
    let first = &candidates.skills[0];
    let mut budget = serde_json::to_vec(first).unwrap().len() + 1;
    charge_candidate(&mut budget, first).unwrap();
    assert_eq!(budget, 0);
    assert!(charge_candidate(&mut budget, &candidates.skills[1]).is_err());
}

#[tokio::test]
async fn skills_index_combines_checkout_metadata_with_pinned_public_skills() {
    let run = TestRun::new().unwrap();
    let checkout = run.root().join("checkout");
    let cli = checkout.join("skills/cate-cli");
    fs::create_dir_all(&cli).unwrap();
    fs::write(
        cli.join("SKILL.md"),
        include_str!("../../../../assets/skills/cate-cli/SKILL.md"),
    )
    .unwrap();
    let outside = checkout.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("SKILL.md"),
        "---\nname: outside\ndescription: Outside the declared folder\n---\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, checkout.join("skills/alias")).unwrap();
    let sources = serde_json::from_value(json!({
        "version": 1,
        "sources": [
            {"id": "cate", "repo": "0-AI-UG/cate", "path": "skills", "firstParty": true},
            {"id": "fixture", "repo": "example/skills", "ref": "release/v2", "path": "skills"}
        ]
    }))
    .unwrap();
    let (github, server) = serve(vec![
        repository(),
        commit(),
        tree(false, json!([blob("skills/one/SKILL.md", SKILL)])),
        Reply::raw(RAW_PATH, SKILL),
    ])
    .await;
    let output = run.root().join("catalog.json");
    discover_and_publish(
        &github,
        sources,
        FirstParty::Checkout(&checkout),
        TIMESTAMP,
        &output,
    )
    .await
    .unwrap();
    server.await.unwrap();

    let bytes = fs::read(output).unwrap();
    let published = cate_protocol::skill_rpc::CuratedSkillSeed::decode(&bytes).unwrap();
    assert_eq!(published.skills.len(), 2);
    let local = &published.skills[0];
    assert_eq!(local.id, "cate/cate-cli");
    assert_eq!(local.source.repo, "0-ai-ug/cate");
    assert_eq!(local.source.path.as_deref(), Some("skills/cate-cli"));
    assert_eq!(local.source.reference.as_deref(), Some("main"));
    assert_eq!(local.stars, None);
    let public = &published.skills[1];
    assert_eq!(public.id, "fixture/one-skill");
    assert_eq!(public.source.reference.as_deref(), Some(COMMIT));
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["skills"][0]["firstParty"], true);
    assert!(
        !json["skills"][0]["description"]
            .as_str()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn skills_index_reads_first_party_metadata_from_the_declared_commit() {
    let (github, server) = serve(Vec::new()).await;
    let run = TestRun::new().unwrap();
    let checkout = run.root().join("checkout");
    let committed = checkout.join("skills/one/SKILL.md");
    fs::create_dir_all(committed.parent().unwrap()).unwrap();
    fs::write(
        &committed,
        "---\nname: Pinned skill\ndescription: The committed description\n---\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&checkout)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Skills Fixture",
                "-c",
                "user.email=skills@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "--template=", "--object-format=sha1"]);
    git(&["add", "skills"]);
    git(&["commit", "-m", "Pinned Skills fixture"]);
    let revision = git(&["rev-parse", "HEAD"]);
    let revision = revision.trim_end();
    let blob = git(&["rev-parse", "HEAD:skills/one/SKILL.md"]);
    fs::write(
        &committed,
        "---\nname: Modified skill\ndescription: A working tree edit\n---\n",
    )
    .unwrap();
    let untracked = checkout.join("skills/two");
    fs::create_dir(&untracked).unwrap();
    fs::write(
        untracked.join("SKILL.md"),
        "---\nname: Untracked skill\ndescription: Outside the commit\n---\n",
    )
    .unwrap();
    let declarations = |reference: &str, path: &str| {
        serde_json::from_value(json!({
            "version": 1,
            "sources": [{"id": "cate", "repo": "example/cate", "path": path,
                         "ref": reference, "firstParty": true}]
        }))
        .unwrap()
    };
    let output = run.root().join("catalog.json");
    discover_and_publish(
        &github,
        declarations(revision, "skills"),
        FirstParty::Checkout(&checkout),
        TIMESTAMP,
        &output,
    )
    .await
    .unwrap();
    let bytes = fs::read(&output).unwrap();
    let published: Value = serde_json::from_slice(&bytes).unwrap();
    let [row] = published["skills"].as_array().unwrap().as_slice() else {
        panic!("expected exactly the committed skill");
    };
    assert_eq!(row["name"], "Pinned skill");
    assert_eq!(row["description"], "The committed description");
    assert_eq!(row["source"]["ref"], revision);
    for (pin, path) in [
        (COMMIT, "skills"),
        (blob.trim_end(), "skills"),
        (revision, "skills/two"),
    ] {
        assert!(
            discover_and_publish(
                &github,
                declarations(pin, path),
                FirstParty::Checkout(&checkout),
                TIMESTAMP,
                &output,
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&output).unwrap(), bytes);
    }
    server.await.unwrap();
}

#[tokio::test]
async fn skills_index_preserves_previous_output_after_a_bad_checkout_read() {
    let (github, server) = serve(Vec::new()).await;
    let run = TestRun::new().unwrap();
    let checkout = run.root().join("checkout");
    let skills = checkout.join("skills/one");
    fs::create_dir_all(&skills).unwrap();
    let output = run.root().join("catalog.json");
    let old = b"previous snapshot\n";
    fs::write(&output, old).unwrap();
    let skill = skills.join("SKILL.md");
    for (contents, expected_error) in [
        (b"---\nname: Incomplete".as_slice(), "unclosed"),
        (&[0xFF][..], "invalid utf-8"),
    ] {
        fs::write(&skill, contents).unwrap();
        let (sources, _) = inputs();
        let error = discover_and_publish(
            &github,
            sources,
            FirstParty::Checkout(&checkout),
            TIMESTAMP,
            &output,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains(expected_error), "{error}");
        assert_eq!(fs::read(&output).unwrap(), old);
    }

    fs::write(
        &skill,
        "---\nname: Local\ndescription: Valid local skill\n---\n",
    )
    .unwrap();
    let (github, interrupted) = serve(vec![repository(), commit()]).await;
    let (sources, _) = inputs();
    assert!(
        discover_and_publish(
            &github,
            sources,
            FirstParty::Checkout(&checkout),
            TIMESTAMP,
            &output,
        )
        .await
        .is_err()
    );
    interrupted.await.unwrap();
    server.await.unwrap();
    assert_eq!(fs::read(&output).unwrap(), old);
}
