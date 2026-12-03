use super::*;
use cate_model::AgentProvider;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
    agent_rpc::{
        HistoricalUsage, HistoricalUsageReply, HistoricalUsageRequest, LiveUsageModel,
        SetUsagePrice, UsagePriceChange, UsagePriceRate, UsagePriceSettings, UsagePriceSettingsRpc,
    },
    repository_rpc::{CreateWorktreeRequest, LinkedCheckout},
    trust_rpc::TrustChange,
};
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use serde_json::json;
use std::{
    collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, process::Command,
    sync::atomic::AtomicBool,
};

#[tokio::test]
async fn historical_codex_usage_scopes_real_worktree_and_revalidates_git_and_trust() {
    let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
    let fixture_root = fixture.root().canonicalize().unwrap();
    let root = fixture_root.join("repo");
    fs::create_dir(&root).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&root)
            .args([
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    fs::write(root.join("note"), "tracked\n").unwrap();
    git(&["add", "--", "note"]);
    git(&["commit", "-m", "initial"]);
    let unowned = fixture_root.join("unowned");
    git(&["worktree", "add", "--detach", unowned.to_str().unwrap()]);

    let home = fixture_root.join("provider");
    let archive = home.join("archived_sessions");
    fs::create_dir_all(&archive).unwrap();
    let claude_home = fixture_root.join("claude-config");
    for slug in ["primary", "managed", "foreign"] {
        fs::create_dir_all(claude_home.join("projects").join(slug)).unwrap();
    }
    let executable = fixture_root.join("codex");
    fs::write(&executable, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let claude_executable = fixture_root.join("claude");
    fs::write(&claude_executable, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&claude_executable, fs::Permissions::from_mode(0o700)).unwrap();
    let opencode_store = fixture_root.join("opencode-store");
    fs::create_dir(&opencode_store).unwrap();
    let opencode_database = opencode_store.join("opencode.db");
    let opencode_executable = fixture_root.join("opencode");
    fs::copy(&claude_executable, &opencode_executable).unwrap();
    let grok_home = fixture_root.join("grok-home");
    fs::create_dir_all(grok_home.join("sessions")).unwrap();
    let grok_executable = fixture_root.join("grok");
    fs::copy(&claude_executable, &grok_executable).unwrap();
    let pi_home = fixture_root.join("pi-home");
    fs::create_dir(&pi_home).unwrap();
    let pi_executable = fixture_root.join("pi");
    fs::copy(&claude_executable, &pi_executable).unwrap();
    let kiro_home = fixture_root.join("kiro-home");
    fs::create_dir(&kiro_home).unwrap();
    let kiro_executable = fixture_root.join("kiro-cli");
    fs::copy(&claude_executable, &kiro_executable).unwrap();
    let config = EngineConfig::new(&root, &fixture_root.join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([
            (
                AgentProvider::Codex,
                crate::AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([(
                        "CODEX_HOME".into(),
                        home.to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            ),
            (
                AgentProvider::ClaudeCode,
                crate::AgentLaunchProfile {
                    executable: claude_executable,
                    environment: BTreeMap::from([(
                        "CLAUDE_CONFIG_DIR".into(),
                        claude_home.to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            ),
            (
                AgentProvider::OpenCode,
                crate::AgentLaunchProfile {
                    executable: opencode_executable,
                    environment: BTreeMap::from([(
                        "OPENCODE_DB".into(),
                        opencode_database.to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            ),
            (
                AgentProvider::Grok,
                crate::AgentLaunchProfile {
                    executable: grok_executable,
                    environment: BTreeMap::from([(
                        "GROK_HOME".into(),
                        grok_home.to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            ),
            (
                AgentProvider::Pi,
                crate::AgentLaunchProfile {
                    executable: pi_executable,
                    environment: BTreeMap::from([(
                        "PI_CODING_AGENT_DIR".into(),
                        pi_home.to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            ),
            (
                AgentProvider::Kiro,
                crate::AgentLaunchProfile {
                    executable: kiro_executable,
                    environment: BTreeMap::from([(
                        "KIRO_HOME".into(),
                        kiro_home.to_str().unwrap().into(),
                    )]),
                    hook_bridge: None,
                },
            ),
        ]))
        .unwrap();
    assert_eq!(
        runtime.historical_codex_usage().await.err().unwrap().code,
        RpcErrorCode::Unauthorized
    );
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let linked = trust
        .create_worktree(
            &runtime.document.handle,
            CreateWorktreeRequest {
                name: "historical-usage".into(),
                commit: git(&["rev-parse", "HEAD"]),
            },
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .unwrap();
    let LinkedCheckout::Ready { path } = linked.checkout else {
        panic!("managed checkout unavailable")
    };
    let checkout = crate::workspace::native_path(path).unwrap();

    let rollout = |name: &str, cwd: &Path, timestamp: &str, count: u64| {
        let header = json!({"type":"session_meta","payload":{"id":name,"cwd":cwd,"source":"cli"}});
        let context = json!({"type":"turn_context","payload":{"cwd":cwd,"model":"gpt-5"}});
        let event = json!({"timestamp":timestamp,"type":"event_msg","payload":{
            "type":"token_count","info":{"last_token_usage":{"input_tokens":count}}
        }});
        fs::write(
            archive.join(format!("rollout-2026-10-01T18-30-14-{name}.jsonl")),
            format!("{header}\n{context}\n{event}\n"),
        )
        .unwrap();
    };
    let timestamp = "2026-10-01T18:30:15Z";
    rollout("linked", &checkout, timestamp, 43);
    rollout("primary", &root, timestamp, 17);
    rollout("unowned", &unowned, timestamp, 34);

    let mut reader = runtime.historical_codex_usage().await.unwrap();
    assert_eq!(reader.sessions().collect::<Vec<_>>(), ["linked", "primary"]);
    let primary = reader.read("primary").await.unwrap();
    assert_eq!(primary.records[0].tokens.uncached_input, 17);
    let worktree = reader.read("linked").await.unwrap();
    assert_eq!(worktree.records[0].tokens.uncached_input, 43);
    assert!(reader.read("linked").await.unwrap().records.is_empty());
    let gitfile = checkout.join(".git");
    let reciprocal_link = fs::read(&gitfile).unwrap();
    fs::write(&gitfile, b"gitdir: missing\n").unwrap();
    assert_eq!(
        reader.read("linked").await.err().unwrap().code,
        RpcErrorCode::Conflict
    );
    let without_linked = runtime.historical_codex_usage().await.unwrap();
    assert_eq!(without_linked.sessions().collect::<Vec<_>>(), ["primary"]);
    fs::write(&gitfile, &reciprocal_link).unwrap();

    let mut reader = runtime.historical_codex_usage().await.unwrap();
    assert_eq!(reader.sessions().collect::<Vec<_>>(), ["linked", "primary"]);
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: false,
        })
        .await
        .unwrap();
    assert_eq!(
        reader.read("primary").await.err().unwrap().code,
        RpcErrorCode::Unauthorized
    );
    drop(reader);
    drop(without_linked);

    rollout("at-start", &root, "2026-10-01T00:00:00Z", 11);
    rollout("next-day", &checkout, "2026-10-02T00:00:00Z", 7);
    rollout("at-end", &root, "2026-10-03T00:00:00Z", 128);
    // The linked rollouts sort into the first batch, leaving primary-only continuation.
    for index in 0..18 {
        rollout(
            &format!("z-earlier-{index}"),
            &root,
            "2026-09-30T23:59:59Z",
            64,
        );
    }
    let transcript = |ordinal, slug: &str, cwd: &Path, rows: &[(&str, &str, u64)]| {
        let session = format!("00000000-0000-0000-0000-{ordinal:012x}");
        let header = json!({"type":"user", "sessionId":session, "cwd":cwd});
        let mut contents = format!("{header}\n");
        for (id, timestamp, tokens) in rows {
            let event = json!({
                "type":"assistant", "sessionId":session, "cwd":cwd,
                "timestamp":timestamp, "requestId":"req-fixture", "message":{
                    "id":id, "model":"claude-fixture",
                    "usage":{"input_tokens":tokens, "output_tokens":2}
                }
            });
            contents.push_str(&format!("{event}\n"));
        }
        fs::write(
            claude_home
                .join("projects")
                .join(slug)
                .join(format!("{session}.jsonl")),
            contents,
        )
        .unwrap();
    };
    let outside = "2026-09-30T23:59:59Z";
    transcript(0, "primary", &root, &[("shared", outside, 500)]);
    transcript(1, "foreign", &unowned, &[("linked", timestamp, 700)]);
    transcript(
        2,
        "primary",
        &root,
        &[
            ("shared", timestamp, 17),
            ("shared", timestamp, 900),
            ("within", outside, 500),
            ("within", timestamp, 1),
        ],
    );
    transcript(
        3,
        "managed",
        &checkout,
        &[
            ("shared", timestamp, 900),
            ("linked", timestamp, 43),
            ("next-day", "2026-10-02T00:00:00Z", 7),
        ],
    );
    for ordinal in 4..22 {
        transcript(ordinal, "primary", &root, &[]);
    }
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(runtime.serve(async move {
        let _ = stopped.await;
    }));
    let mut visitor = UsagePeer::connect(&config, None).await;
    let mut first = UsagePeer::connect(&config, Some(1)).await;
    let mut second = UsagePeer::connect(&config, Some(2)).await;
    const OCTOBER_FIRST: i64 = 20_727;
    let request = HistoricalUsageRequest {
        provider: AgentProvider::Codex,
        end_day: OCTOBER_FIRST + 2,
        days: 2,
        boundaries_ms: None,
        scan: None,
    };
    assert_rejected(visitor.call(&request).await, RpcErrorCode::Unauthorized);
    assert_rejected(first.call(&request).await, RpcErrorCode::Unauthorized);
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    assert_rejected(visitor.call(&request).await, RpcErrorCode::Unauthorized);
    assert_rejected(
        first
            .call(&HistoricalUsageRequest {
                days: 91,
                ..request.clone()
            })
            .await,
        RpcErrorCode::InvalidRequest,
    );

    let scan = progress(first.call(&request).await);
    let continuation = HistoricalUsageRequest {
        scan: Some(scan),
        ..request.clone()
    };
    assert_rejected(second.call(&continuation).await, RpcErrorCode::Conflict);
    let wrong_range = HistoricalUsageRequest {
        days: 1,
        ..continuation.clone()
    };
    assert_rejected(first.call(&wrong_range).await, RpcErrorCode::Conflict);
    let wrong_scan = HistoricalUsageRequest {
        scan: Some(if scan == 1 { 2 } else { 1 }),
        ..continuation.clone()
    };
    assert_rejected(first.call(&wrong_scan).await, RpcErrorCode::Conflict);

    let HistoricalUsageReply::Complete {
        buckets, sessions, ..
    } = usage_reply(first.call(&continuation).await)
    else {
        panic!("expected completed usage scan");
    };
    // linked, primary, at-start and next-day have usage in the window.
    assert_eq!(sessions, 4);
    assert_eq!(buckets.len(), 2);
    for (bucket, (day, uncached_input)) in buckets
        .into_iter()
        .zip([(OCTOBER_FIRST, 71), (OCTOBER_FIRST + 1, 7)])
    {
        assert_eq!(bucket.day, day);
        assert_eq!(bucket.cost, None);
        assert_eq!(
            bucket.tokens,
            LiveUsageModel {
                model: "gpt-5".into(),
                uncached_input,
                cache_read: 0,
                cache_write: 0,
                output: 0,
                reasoning: 0,
            }
        );
    }
    assert_rejected(first.call(&continuation).await, RpcErrorCode::Conflict);

    // Twenty-five cutoffs an hour apart total one day per hour.
    let start = OCTOBER_FIRST * 86_400_000;
    let mut hourly = HistoricalUsageRequest {
        end_day: OCTOBER_FIRST + 1,
        days: 1,
        boundaries_ms: Some((0..25).map(|hour| start + hour * 3_600_000).collect()),
        ..request.clone()
    };
    let (buckets, sessions) = loop {
        match usage_reply(first.call(&hourly).await) {
            HistoricalUsageReply::Progress { scan } => hourly.scan = Some(scan),
            HistoricalUsageReply::Complete {
                buckets, sessions, ..
            } => break (buckets, sessions),
        }
    };
    assert_eq!(sessions, 3);
    assert_eq!(
        buckets
            .iter()
            .map(|bucket| (bucket.day, bucket.hour, bucket.tokens.uncached_input))
            .collect::<Vec<_>>(),
        [(OCTOBER_FIRST, Some(0), 11), (OCTOBER_FIRST, Some(18), 60)]
    );

    let claude = HistoricalUsageRequest {
        provider: AgentProvider::ClaudeCode,
        ..request.clone()
    };
    assert_rejected(visitor.call(&claude).await, RpcErrorCode::Unauthorized);
    let claude_token = progress(first.call(&claude).await);
    let claude = HistoricalUsageRequest {
        scan: Some(claude_token),
        ..claude
    };
    assert_rejected(
        first
            .call(&HistoricalUsageRequest {
                provider: AgentProvider::Codex,
                ..claude.clone()
            })
            .await,
        RpcErrorCode::Conflict,
    );
    assert_rejected(second.call(&claude).await, RpcErrorCode::Conflict);
    let HistoricalUsageReply::Complete { buckets, .. } = usage_reply(first.call(&claude).await)
    else {
        panic!("expected completed Claude usage scan");
    };
    assert_eq!(buckets.len(), 2);
    for (bucket, (day, uncached_input, output)) in buckets
        .into_iter()
        .zip([(OCTOBER_FIRST, 61, 6), (OCTOBER_FIRST + 1, 7, 2)])
    {
        assert_eq!(bucket.day, day);
        assert_eq!(bucket.cost, None);
        assert_eq!(
            bucket.tokens,
            LiveUsageModel {
                model: "claude-fixture".into(),
                uncached_input,
                cache_read: 0,
                cache_write: 0,
                output,
                reasoning: 0,
            }
        );
    }

    let database = rusqlite::Connection::open(&opencode_database).unwrap();
    database
        .execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, parent_id TEXT,
                 time_created INTEGER, time_updated INTEGER);
             CREATE INDEX session_directory ON session(directory);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT,
                 time_created INTEGER, time_updated INTEGER, data TEXT);
             CREATE INDEX message_order ON message(session_id, time_created, id);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, seq INTEGER,
                 time_created INTEGER, type TEXT, data TEXT);",
        )
        .unwrap();
    let day = 86_400_000;
    let start = OCTOBER_FIRST * day;
    let insert = |id: &str, workspace: &Path, parent: Option<&str>, at, input| {
        database
            .execute(
                "INSERT INTO session VALUES (?1, ?2, ?3, ?4, ?4)",
                rusqlite::params![id, workspace.to_str().unwrap(), parent, at],
            )
            .unwrap();
        database
            .execute(
                "INSERT INTO message VALUES (?1, ?1, ?2, ?2, ?3)",
                rusqlite::params![
                    id,
                    at,
                    json!({
                        "role": "assistant",
                        "modelID": "opencode-fixture",
                        "path": { "cwd": workspace },
                        "time": { "completed": at },
                        "tokens": { "input": input, "output": 4, "reasoning": 2 },
                        "cost": 0.000012
                    })
                    .to_string()
                ],
            )
            .unwrap();
    };
    insert("ses_primary", &root, None, start, 9);
    let linked_turn = start + day;
    database
        .execute(
            "INSERT INTO session VALUES ('ses_managed', ?1, NULL, ?2, ?2)",
            rusqlite::params![checkout.to_str().unwrap(), linked_turn],
        )
        .unwrap();
    database
        .execute(
            "INSERT INTO session_message VALUES ('msg_projected', 'ses_managed', 3, ?1, 'assistant', ?2)",
            rusqlite::params![
                linked_turn,
                json!({
                    "time": { "created": linked_turn, "completed": linked_turn },
                    "model": { "id": "opencode-fixture", "providerID": "fixture" },
                    "finish": "stop",
                    "tokens": {
                        "input": 23, "output": 4, "reasoning": 2, "cache": { "read": 0, "write": 0 }
                    },
                    "cost": 0.000012
                })
                .to_string()
            ],
        )
        .unwrap();
    insert("ses_child", &root, Some("ses_primary"), start, 100);
    insert("ses_foreign", &unowned, None, start, 100);
    insert("ses_end", &root, None, start + 2 * day, 100);
    for index in 0..16 {
        insert(
            &format!("ses_earlier_{index:02}"),
            &root,
            None,
            start - 1,
            100,
        );
    }
    let opencode = HistoricalUsageRequest {
        provider: AgentProvider::OpenCode,
        ..request.clone()
    };
    assert_rejected(visitor.call(&opencode).await, RpcErrorCode::Unauthorized);
    let scan = progress(first.call(&opencode).await);
    let opencode_continuation = HistoricalUsageRequest {
        scan: Some(scan),
        ..opencode.clone()
    };
    assert_rejected(
        second.call(&opencode_continuation).await,
        RpcErrorCode::Conflict,
    );
    database
        .execute(
            "UPDATE message SET data = json_set(data, '$.tokens.input', 17)
             WHERE id = 'ses_primary'",
            [],
        )
        .unwrap();
    assert_rejected(
        first.call(&opencode_continuation).await,
        RpcErrorCode::Conflict,
    );
    let scan = progress(first.call(&opencode).await);
    let HistoricalUsageReply::Complete { buckets, .. } = usage_reply(
        first
            .call(&HistoricalUsageRequest {
                scan: Some(scan),
                ..opencode
            })
            .await,
    ) else {
        panic!("expected completed OpenCode usage scan");
    };
    assert_eq!(buckets.len(), 2);
    for (bucket, (day, uncached_input)) in buckets
        .into_iter()
        .zip([(OCTOBER_FIRST, 17), (OCTOBER_FIRST + 1, 23)])
    {
        assert_eq!(bucket.day, day);
        let cost = bucket.cost.unwrap();
        assert_eq!(cost.usd_micros, 12);
        assert_eq!(cost.unpriced_records, 0);
        assert_eq!(
            bucket.tokens,
            LiveUsageModel {
                model: "opencode-fixture".into(),
                uncached_input,
                cache_read: 0,
                cache_write: 0,
                output: 6,
                reasoning: 2,
            }
        );
    }

    let grok_turn = |workspace: &Path, session: &str, at: i64, input: u64| {
        let bucket = workspace.to_str().unwrap().replace('/', "%2F");
        let directory = grok_home.join("sessions").join(bucket).join(session);
        fs::create_dir_all(&directory).unwrap();
        let turn = json!({
            "timestamp": at / 1000,
            "params": {
                "sessionId": session,
                "update": {
                    "sessionUpdate": "turn_completed",
                    "prompt_id": "fixture-turn",
                    "usage": {"inputTokens": input, "outputTokens": 4, "costUsdTicks": 120000}
                }
            }
        });
        fs::write(directory.join("updates.jsonl"), format!("{turn}\n")).unwrap();
    };
    grok_turn(&root, "primary", start, 40);
    grok_turn(&checkout, "linked", start + day, 11);
    grok_turn(&unowned, "foreign", start, 100);
    grok_turn(&root, "end", start + 2 * day, 100);
    let grok = HistoricalUsageRequest {
        provider: AgentProvider::Grok,
        ..request.clone()
    };
    assert_rejected(visitor.call(&grok).await, RpcErrorCode::Unauthorized);
    let HistoricalUsageReply::Complete { buckets, .. } = usage_reply(first.call(&grok).await)
    else {
        panic!("expected completed Grok usage scan");
    };
    assert_eq!(buckets.len(), 2);
    for (bucket, (day, input)) in buckets
        .into_iter()
        .zip([(OCTOBER_FIRST, 40), (OCTOBER_FIRST + 1, 11)])
    {
        assert_eq!(bucket.day, day);
        assert_eq!(bucket.tokens.model, "grok");
        assert_eq!(bucket.tokens.uncached_input, input);
        assert_eq!(bucket.tokens.output, 4);
        assert_eq!(bucket.cost.unwrap().usd_micros, 12);
    }

    let pi_header = |session: &str, cwd: &Path| {
        json!({
            "type": "session", "version": 3, "id": session, "cwd": cwd,
            "timestamp": "2026-10-01T00:00:00.000Z"
        })
    };
    let pi_turn = |id: &str, response: &str, at, timestamp: &str, input| {
        json!({
            "type": "message", "id": id, "timestamp": timestamp,
            "message": {
                "role": "assistant", "provider": "fixture", "model": "pi-model",
                "responseId": response, "stopReason": "stop", "timestamp": at,
                "usage": {
                    "input": input, "output": 4, "cacheRead": 2, "cacheWrite": 1, "reasoning": 3,
                    "cost": {"total": 0.000012, "totalFromProvider": true}
                }
            }
        })
    };
    let pi_transcript =
        |bucket_cwd: &Path, session: &str, header, entries: &[serde_json::Value]| {
            let bucket = bucket_cwd.to_str().unwrap().trim_start_matches('/');
            let bucket = format!("--{}--", bucket.replace(['/', '\\', ':'], "-"));
            let directory = pi_home.join("sessions").join(bucket);
            fs::create_dir_all(&directory).unwrap();
            let mut contents = format!("{header}\n");
            for entry in entries {
                contents.push_str(&format!("{entry}\n"));
            }
            let path = directory.join(format!("2026-10-01T00-00-00-000Z_{session}.jsonl"));
            fs::write(&path, contents).unwrap();
            path
        };
    let midnight = "2026-10-01T00:00:00Z";
    let primary_turn = pi_turn("a1", "first", start, midnight, 41);
    let duplicate = pi_turn("a2", "first", start, midnight, 100);
    let end = pi_turn("a3", "at-end", start + 2 * day, "2026-10-03T00:00:00Z", 100);
    pi_transcript(
        &root,
        "a-primary",
        pi_header("a-primary", &root),
        &[primary_turn.clone(), duplicate, end],
    );
    let mut fork = pi_header("b-fork", &checkout);
    fork["parentSession"] = json!(unowned.join("foreign-parent.jsonl"));
    fork["timestamp"] = json!("2026-10-01T01:00:00Z");
    let inherited = pi_turn("b1", "foreign-copy", start, midnight, 700);
    let mut linked_turn = pi_turn("b2", "second", start + day, "2026-10-02T00:00:00Z", 7);
    linked_turn["message"]["usage"]["cost"]["totalFromProvider"] = json!(false);
    let tool_usage = json!({
        "type":"usage", "id":"b3", "timestamp":"2026-10-02T00:00:01Z",
        "kind":"cache_warm", "provider":"fixture", "model":"pi-model",
        "usage": {
            "input":0, "output":0, "cacheRead":11, "cacheWrite":0,
            "cost":{"total":0.000021, "totalFromProvider":true}
        }
    });
    pi_transcript(
        &checkout,
        "b-fork",
        fork,
        &[inherited, linked_turn, tool_usage],
    );
    pi_transcript(
        &unowned,
        "c-foreign",
        pi_header("c-foreign", &unowned),
        std::slice::from_ref(&primary_turn),
    );
    pi_transcript(
        &root,
        "d-wrong-header",
        pi_header("d-wrong-header", &unowned),
        &[pi_turn("d1", "wrong-checkout", start, timestamp, 500)],
    );
    for index in 0..16 {
        let session = format!("y-empty-{index:02}");
        pi_transcript(&root, &session, pi_header(&session, &root), &[]);
    }
    let replaced = pi_transcript(&root, "z-replaced", pi_header("z-replaced", &root), &[]);
    let pi = HistoricalUsageRequest {
        provider: AgentProvider::Pi,
        ..request.clone()
    };
    assert_rejected(visitor.call(&pi).await, RpcErrorCode::Unauthorized);
    let pi_scan = progress(first.call(&pi).await);
    let pi_continuation = HistoricalUsageRequest {
        scan: Some(pi_scan),
        ..pi.clone()
    };
    assert_rejected(second.call(&pi_continuation).await, RpcErrorCode::Conflict);
    let original = replaced.with_extension("retained");
    fs::rename(&replaced, &original).unwrap();
    fs::copy(&original, &replaced).unwrap();
    assert_rejected(first.call(&pi_continuation).await, RpcErrorCode::Conflict);
    fs::rename(&original, &replaced).unwrap();
    let pi_scan = progress(first.call(&pi).await);
    let HistoricalUsageReply::Complete { buckets, .. } = usage_reply(
        first
            .call(&HistoricalUsageRequest {
                scan: Some(pi_scan),
                ..pi
            })
            .await,
    ) else {
        panic!("expected completed Pi usage scan");
    };
    assert_eq!(buckets.len(), 2);
    for (bucket, (day, input, cache_read, micros, unpriced)) in buckets.into_iter().zip([
        (OCTOBER_FIRST, 41, 2, 12, 0),
        (OCTOBER_FIRST + 1, 7, 13, 21, 1),
    ]) {
        assert_eq!(bucket.day, day);
        assert_eq!(
            bucket.tokens,
            LiveUsageModel {
                model: "fixture/pi-model".into(),
                uncached_input: input,
                cache_read,
                cache_write: 1,
                output: 4,
                reasoning: 3,
            }
        );
        let cost = bucket.cost.unwrap();
        assert_eq!(cost.usd_micros, micros);
        assert_eq!(cost.unpriced_records, unpriced);
    }

    // Kiro records credits, not tokens: its scan totals the turn summaries'
    // credits of sessions whose metadata names an admitted checkout.
    let kiro_session = |bucket: &Path, named: &Path, session: &str, spent: &[(&str, f64)]| {
        let key = cate_foundation::sha256_hex(bucket.as_os_str().as_encoded_bytes());
        let directory = kiro_home.join("sessions").join(&key[..16]).join(session);
        fs::create_dir_all(&directory).unwrap();
        let metadata = json!({"id": session, "workspacePaths": [named]});
        fs::write(directory.join("session.json"), metadata.to_string()).unwrap();
        let mut body = json!({"timestamp": midnight, "payload": {"type": "user", "content": "go"}})
            .to_string();
        for (at, usage) in spent {
            let summary = json!({"timestamp": at, "payload": {"type": "usage_summary",
                "promptTurnSummaries": [{"unit": "credit", "usage": usage}]}});
            body.push_str(&format!("\n{summary}"));
        }
        body.push('\n');
        fs::write(directory.join("messages.jsonl"), body).unwrap();
    };
    kiro_session(
        &root,
        &root,
        "kiro-primary",
        &[("2026-10-01T10:00:00Z", 0.5), ("2026-10-03T00:00:00Z", 4.0)],
    );
    kiro_session(
        &checkout,
        &checkout,
        "kiro-linked",
        &[("2026-10-02T10:00:00Z", 0.25)],
    );
    kiro_session(&unowned, &unowned, "kiro-foreign", &[(midnight, 8.0)]);
    kiro_session(&root, &unowned, "kiro-wrong-metadata", &[(midnight, 16.0)]);
    kiro_session(
        &root,
        &root,
        "kiro-earlier",
        &[("2026-09-30T10:00:00Z", 32.0)],
    );
    let kiro = HistoricalUsageRequest {
        provider: AgentProvider::Kiro,
        ..request.clone()
    };
    assert_rejected(visitor.call(&kiro).await, RpcErrorCode::Unauthorized);
    let reply = usage_reply(first.call(&kiro).await);
    assert!(reply.valid_for(&kiro));
    assert_eq!(
        reply,
        HistoricalUsageReply::Complete {
            buckets: Vec::new(),
            sessions: 2,
            credit_micros: 750_000,
        }
    );

    let price_file = config.runtime.directory().join("agent-usage-prices.json");
    let mut prices =
        cate_foundation::JsonStore::new(&price_file, 4096, |_: &serde_json::Value| true).unwrap();
    assert_eq!(prices.load_strict().unwrap(), None);
    let configured_prices = |input| {
        json!({
            "format": 1,
            "known": {"openai/gpt-5": {"inputPerMillion": 1.0, "outputPerMillion": 4.0}},
            "usagePriceOverrides": {"gpt-5": {"inputPerMillion": input, "outputPerMillion": 4.0}},
        })
    };
    prices.save(&configured_prices(2.0)).unwrap();

    // In a zone five hours west of UTC, the same sessions cross later cutoffs.
    let local = HistoricalUsageRequest {
        boundaries_ms: Some(
            (OCTOBER_FIRST..=OCTOBER_FIRST + 2)
                .map(|day| day * 86_400_000 + 18_000_000)
                .collect(),
        ),
        ..request.clone()
    };
    let local_scan = progress(first.call(&local).await);
    let before = second.prices().await;
    let after = price_reply(
        second
            .rpc::<SetUsagePrice>(&UsagePriceChange {
                expected: before.revision,
                model: "gpt-5".into(),
                rate: Some(model_rate(3.0)),
            })
            .await,
    );
    assert_ne!(after.revision, before.revision);
    assert_eq!(after.overrides["gpt-5"], model_rate(3.0));
    let local = HistoricalUsageRequest {
        scan: Some(local_scan),
        ..local
    };
    let mut changed_cutoff = local.clone();
    changed_cutoff.boundaries_ms.as_mut().unwrap()[1] += 1;
    assert_rejected(first.call(&changed_cutoff).await, RpcErrorCode::Conflict);
    let HistoricalUsageReply::Complete { buckets, .. } = usage_reply(first.call(&local).await)
    else {
        panic!("expected completed local usage scan");
    };
    assert_eq!(
        buckets
            .iter()
            .map(|bucket| {
                let cost = bucket.cost.unwrap();
                assert_eq!(cost.unpriced_records, 0);
                (bucket.day, bucket.tokens.uncached_input, cost.usd_micros)
            })
            .collect::<Vec<_>>(),
        [(OCTOBER_FIRST, 67, 134), (OCTOBER_FIRST + 1, 128, 256)],
    );

    let refreshed = progress(first.call(&request).await);
    let HistoricalUsageReply::Complete { buckets, .. } = usage_reply(
        first
            .call(&HistoricalUsageRequest {
                scan: Some(refreshed),
                ..request.clone()
            })
            .await,
    ) else {
        panic!("expected completed refreshed usage scan");
    };
    assert_eq!(buckets[0].cost.unwrap().usd_micros, 213);
    assert_eq!(buckets[1].cost.unwrap().usd_micros, 21);
    assert_eq!(
        prices.load_strict().unwrap().unwrap()["known"],
        configured_prices(3.0)["known"]
    );
    let invalid_prices = configured_prices(-1.0);
    prices.save(&invalid_prices).unwrap();
    assert_rejected(first.call(&request).await, RpcErrorCode::InvalidRequest);
    assert_eq!(prices.load_strict().unwrap(), Some(invalid_prices));
    prices.save(&configured_prices(3.0)).unwrap();

    let changed_scope_scan = progress(first.call(&request).await);
    fs::write(&gitfile, b"gitdir: missing\n").unwrap();
    assert_rejected(
        first
            .call(&HistoricalUsageRequest {
                scan: Some(changed_scope_scan),
                ..request.clone()
            })
            .await,
        RpcErrorCode::Conflict,
    );
    fs::write(&gitfile, reciprocal_link).unwrap();

    let new_scan = progress(first.call(&request).await);
    assert_ne!(scan, new_scan);
    assert_rejected(first.call(&continuation).await, RpcErrorCode::Conflict);
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: false,
        })
        .await
        .unwrap();
    assert_rejected(
        first
            .call(&HistoricalUsageRequest {
                scan: Some(new_scan),
                ..request
            })
            .await,
        RpcErrorCode::Unauthorized,
    );
    drop((visitor, first, second));
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn usage_price_settings_require_trust_and_serialize_private_workspace_changes() {
    let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
    let fixture_root = fixture.root().canonicalize().unwrap();
    let root = fixture_root.join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture_root.join("d")).unwrap();
    let file = config.runtime.directory().join("agent-usage-prices.json");
    let runtime = config.start_local_terminals().await.unwrap();
    let trust = runtime.trust();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(runtime.serve(async move {
        let _ = stopped.await;
    }));
    let mut visitor = UsagePeer::connect(&config, None).await;
    let mut first = UsagePeer::connect(&config, Some(3)).await;
    let mut second = UsagePeer::connect(&config, Some(4)).await;
    let mut first_change = UsagePriceChange {
        expected: [0; 32],
        model: "first-model".into(),
        rate: Some(model_rate(4.0)),
    };
    assert_rejected(
        first.rpc::<UsagePriceSettingsRpc>(&()).await,
        RpcErrorCode::Unauthorized,
    );
    assert_rejected(
        first.rpc::<SetUsagePrice>(&first_change).await,
        RpcErrorCode::Unauthorized,
    );
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    assert_rejected(
        visitor.rpc::<UsagePriceSettingsRpc>(&()).await,
        RpcErrorCode::Unauthorized,
    );
    assert_rejected(
        visitor.rpc::<SetUsagePrice>(&first_change).await,
        RpcErrorCode::Unauthorized,
    );
    assert!(first.prices().await.overrides.is_empty());
    assert!(!file.exists());

    // An existing workspace may have a private catalog and legacy keys with
    // surrounding whitespace. The historical lookup picks the last raw key.
    let known = json!({"openai/gpt-5":{"inputPerMillion":1.0,"outputPerMillion":4.0}});
    let mut existing =
        cate_foundation::JsonStore::new(&file, 4096, |_: &serde_json::Value| true).unwrap();
    assert_eq!(existing.load_strict().unwrap(), None);
    existing
        .save(&json!({"format":1,"known":known,"usagePriceOverrides":{
            " gpt-5 ":{"inputPerMillion":2.0,"outputPerMillion":4.0},
            "gpt-5":{"inputPerMillion":3.0,"outputPerMillion":4.0}
        }}))
        .unwrap();
    let observed = first.prices().await;
    assert_eq!(observed, second.prices().await);
    assert_eq!(
        observed.overrides,
        BTreeMap::from([("gpt-5".into(), model_rate(3.0))])
    );
    first_change.expected = observed.revision;
    let second_change = UsagePriceChange {
        model: "second-model".into(),
        ..first_change.clone()
    };
    let (a, b) = tokio::join!(
        first.rpc::<SetUsagePrice>(&first_change),
        second.rpc::<SetUsagePrice>(&second_change),
    );
    let (winner, loser) = if matches!(a, Reply::Ok(_)) {
        (price_reply(a), b)
    } else {
        (price_reply(b), a)
    };
    assert_rejected(loser, RpcErrorCode::Conflict);
    assert_ne!(winner.revision, observed.revision);
    assert_eq!(winner.overrides.len(), 2);
    assert_eq!(winner, second.prices().await);
    let removed = price_reply(
        second
            .rpc::<SetUsagePrice>(&UsagePriceChange {
                expected: winner.revision,
                model: "gpt-5".into(),
                rate: None,
            })
            .await,
    );
    assert_ne!(removed.revision, winner.revision);
    assert_eq!(removed.overrides.len(), 1);
    assert_rejected(
        first.rpc::<SetUsagePrice>(&first_change).await,
        RpcErrorCode::Conflict,
    );
    let persisted = existing.load_strict().unwrap().unwrap();
    assert_eq!(persisted["known"], known);
    assert_eq!(
        persisted["usagePriceOverrides"].as_object().unwrap().len(),
        1
    );
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    drop((first, second, visitor, trust));
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(runtime.serve(async move {
        let _ = stopped.await;
    }));
    let mut peer = UsagePeer::connect(&config, Some(3)).await;
    assert_eq!(peer.prices().await, removed);
    let damaged = b"{invalid price settings\n";
    fs::write(&file, damaged).unwrap();
    first_change.expected = removed.revision;
    assert_rejected(
        peer.rpc::<UsagePriceSettingsRpc>(&()).await,
        RpcErrorCode::InvalidRequest,
    );
    assert_rejected(
        peer.rpc::<SetUsagePrice>(&first_change).await,
        RpcErrorCode::InvalidRequest,
    );
    assert_eq!(fs::read(&file).unwrap(), damaged);
    drop(peer);
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

struct UsagePeer {
    read: FrameReader<tokio::io::ReadHalf<tokio::net::UnixStream>>,
    write: FrameWriter<tokio::io::WriteHalf<tokio::net::UnixStream>>,
    id: u64,
}

impl UsagePeer {
    async fn connect(config: &EngineConfig, key: Option<u8>) -> Self {
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let connection = match key {
            Some(key) => {
                NegotiatedConnection::connect_client(
                    stream,
                    VersionInfo::default(),
                    ClientDeclaration {
                        public_key: vec![key],
                        name: format!("historical-fixture-{key}"),
                        features: vec![],
                    },
                    deadline,
                )
                .await
            }
            None => NegotiatedConnection::connect(stream, VersionInfo::default(), deadline).await,
        }
        .unwrap();
        let (read, write) = connection.into_parts();
        Self { read, write, id: 0 }
    }

    async fn call(&mut self, request: &HistoricalUsageRequest) -> Reply {
        self.rpc::<HistoricalUsage>(request).await
    }

    async fn prices(&mut self) -> UsagePriceSettings {
        price_reply(self.rpc::<UsagePriceSettingsRpc>(&()).await)
    }

    async fn rpc<M: RpcMethod>(&mut self, request: &M::Params) -> Reply {
        self.id += 1;
        self.write
            .enqueue(&Frame::Control(M::request(self.id, request).unwrap()))
            .unwrap();
        self.write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response { id, reply })) =
            tokio::time::timeout(Duration::from_secs(15), self.read.next_frame())
                .await
                .unwrap()
                .unwrap()
        else {
            panic!("missing historical usage RPC reply");
        };
        assert_eq!(id, self.id);
        reply
    }
}

fn price_reply(reply: Reply) -> UsagePriceSettings {
    let Reply::Ok(value) = reply else {
        panic!("usage prices rejected: {reply:?}");
    };
    let settings = UsagePriceSettingsRpc::decode_output(value).unwrap();
    assert!(settings.valid());
    settings
}

fn model_rate(input_per_million: f64) -> UsagePriceRate {
    UsagePriceRate {
        input_per_million,
        output_per_million: 4.0,
        cache_read_per_million: None,
        cache_write_per_million: None,
    }
}

fn assert_rejected(reply: Reply, code: RpcErrorCode) {
    assert!(
        matches!(reply, Reply::Error(ref error) if error.code == code),
        "unexpected historical usage reply: {reply:?}"
    );
}

fn usage_reply(reply: Reply) -> HistoricalUsageReply {
    let Reply::Ok(value) = reply else {
        panic!("historical usage rejected: {reply:?}");
    };
    HistoricalUsage::decode_output(value).unwrap()
}

fn progress(reply: Reply) -> u64 {
    let HistoricalUsageReply::Progress { scan } = usage_reply(reply) else {
        panic!("expected resumable historical usage scan");
    };
    assert_ne!(scan, 0);
    scan
}
