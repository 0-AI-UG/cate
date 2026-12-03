use cate_model::{Document, EpochId};
use cate_protocol::{
    DocumentChanges, DocumentPollReply, DocumentPollRequest, DocumentResumeState, DocumentResumed,
    DocumentRpcResult, DocumentSnapshot, DocumentSubscribed, DocumentSubscriptionRequest, Message,
    MethodScope, Reply, RpcMethod, VersionInfo, api, document_rpc as rpc,
};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn generated_method_catalog_preserves_names_scopes_deadlines_and_version_inclusion() {
    let expected = [
        ("version", MethodScope::Recovery, 1000),
        ("document.prepareUpload", MethodScope::Workspace, 5000),
        ("document.applyUpload", MethodScope::Workspace, 5000),
        ("document.releaseBulk", MethodScope::Workspace, 1000),
        ("document.snapshot", MethodScope::Workspace, 5000),
        ("document.apply", MethodScope::Workspace, 5000),
        ("document.flush", MethodScope::Workspace, 10000),
        ("document.resume", MethodScope::Workspace, 5000),
        ("document.subscribe", MethodScope::Workspace, 5000),
        ("document.poll", MethodScope::Workspace, 30000),
        ("document.unsubscribe", MethodScope::Workspace, 1000),
    ];
    let actual: Vec<_> = rpc::METHODS
        .iter()
        .map(|method| (method.name, method.scope, method.timeout_ms))
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(api::METHODS, &[api::Version::SPEC]);
    assert_eq!(api::VERSION_METHOD, api::Version::SPEC);
    let names: std::collections::BTreeSet<_> =
        rpc::METHODS.iter().map(|method| method.name).collect();
    assert_eq!(names.len(), rpc::METHODS.len());
}

#[test]
fn save_as_parent_creation_requires_an_explicit_create_only_destination() {
    use cate_model::{TextBufferId, TextVersion};
    use cate_protocol::file_rpc::{
        FilePath, PrepareTextSave,
        text::{DiskVersion, PrepareSave, SaveInfo, SaveStatus},
    };

    let baseline = DiskVersion {
        bytes: 1,
        sha256: [1; 32],
    };
    let request = PrepareSave {
        recreate: true,
        create_parents: true,
        destination: Some(FilePath::Utf8("folder/note.txt".into())),
        overwrite: None,
        buffer: TextBufferId::new([1; 16]).unwrap(),
        operation: 1,
        expected: TextVersion {
            heads: vec![[1; 32]],
        },
        baseline,
    };
    assert!(request.valid());
    let mut encoded = serde_json::to_value(&request).unwrap();
    assert!(
        PrepareTextSave::decode_params(encoded.clone())
            .unwrap()
            .valid()
    );
    encoded.as_object_mut().unwrap().remove("create_parents");
    assert!(PrepareTextSave::decode_params(encoded).is_err());
    assert!(
        !PrepareSave {
            destination: None,
            ..request.clone()
        }
        .valid()
    );
    assert!(
        !PrepareSave {
            recreate: false,
            overwrite: Some(baseline),
            ..request.clone()
        }
        .valid()
    );
    let mut info = SaveInfo {
        recreate: request.recreate,
        create_parents: request.create_parents,
        destination: request.destination,
        overwrite: request.overwrite,
        operation: request.operation,
        version: request.expected,
        baseline,
        target: baseline,
        status: SaveStatus::Pending,
    };
    assert!(info.valid_for(1));
    info.destination = None;
    assert!(!info.valid_for(1));
}

#[test]
fn usage_price_settings_wire_preserves_observed_revision_and_one_model_change() {
    use cate_protocol::agent_rpc::{
        SetUsagePrice, UsagePriceChange, UsagePriceRate, UsagePriceSettings, UsagePriceSettingsRpc,
    };

    let rate = UsagePriceRate {
        input_per_million: 0.12345678901234568,
        output_per_million: 3.0,
        cache_read_per_million: Some(0.0),
        cache_write_per_million: None,
    };
    let snapshot = UsagePriceSettings {
        revision: [7; 32],
        overrides: [("provider/model".into(), rate)].into(),
    };
    assert!(snapshot.valid());
    let change = UsagePriceChange {
        expected: snapshot.revision,
        model: "provider/model".into(),
        rate: Some(rate),
    };
    assert!(change.valid());
    assert_eq!(SetUsagePrice::SPEC.scope, MethodScope::Workspace);
    assert_eq!(UsagePriceSettingsRpc::SPEC.scope, MethodScope::Workspace);
    let Message::Request { method, params, .. } = SetUsagePrice::request(4, &change).unwrap()
    else {
        unreachable!();
    };
    assert_eq!(method, "agent.setUsagePrice");
    assert_eq!(SetUsagePrice::decode_params(params).unwrap(), change);
    assert!(
        UsagePriceChange {
            rate: None,
            ..change.clone()
        }
        .valid()
    );
    assert!(
        !UsagePriceChange {
            model: " provider/model ".into(),
            ..change.clone()
        }
        .valid()
    );
    assert!(
        !UsagePriceChange {
            rate: Some(UsagePriceRate {
                output_per_million: f64::INFINITY,
                ..rate
            }),
            ..change
        }
        .valid()
    );
}

#[test]
fn historical_usage_wire_fences_continuations_and_exclusive_day_ranges() {
    use cate_protocol::agent_rpc::{
        HistoricalUsage, HistoricalUsageBucket, HistoricalUsageCost, HistoricalUsageReply,
        HistoricalUsageRequest, LiveUsageModel,
    };

    let request = HistoricalUsageRequest {
        provider: cate_model::AgentProvider::OpenCode,
        end_day: 20_000,
        days: 7,
        boundaries_ms: None,
        scan: Some(42),
    };
    assert!(request.valid());
    assert!(
        !HistoricalUsageRequest {
            provider: cate_model::AgentProvider::Cursor,
            ..request.clone()
        }
        .valid()
    );
    assert!(
        !HistoricalUsageRequest {
            days: 91,
            ..request.clone()
        }
        .valid()
    );
    assert!(
        !HistoricalUsageRequest {
            end_day: i64::MIN,
            ..request.clone()
        }
        .valid()
    );
    assert!(
        !HistoricalUsageRequest {
            scan: Some(0),
            ..request.clone()
        }
        .valid()
    );
    let Message::Request { method, params, .. } = HistoricalUsage::request(9, &request).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(method, "agent.historicalUsage");
    assert_eq!(HistoricalUsage::SPEC.scope, MethodScope::Workspace);
    let mut missing_provider = params.clone();
    missing_provider.as_object_mut().unwrap().remove("provider");
    assert!(HistoricalUsage::decode_params(missing_provider).is_err());
    assert_eq!(HistoricalUsage::decode_params(params).unwrap(), request);
    assert!(HistoricalUsageReply::Progress { scan: 42 }.valid_for(&request));
    assert!(!HistoricalUsageReply::Progress { scan: 43 }.valid_for(&request));

    let row = HistoricalUsageBucket {
        day: 19_993,
        hour: None,
        cost: Some(HistoricalUsageCost {
            usd_micros: 14,
            unpriced_records: 1,
        }),
        tokens: LiveUsageModel {
            model: "gpt-5".into(),
            uncached_input: 21,
            cache_read: 8,
            cache_write: 0,
            output: 9,
            reasoning: 3,
        },
    };
    let report = HistoricalUsageReply::Complete {
        buckets: vec![row.clone()],
        sessions: 1,
        credit_micros: 0,
    };
    assert!(report.valid_for(&request));
    let Reply::Ok(value) = HistoricalUsage::reply(&report).unwrap() else {
        unreachable!()
    };
    assert_eq!(value["kind"], "complete");
    assert_eq!(value["buckets"][0]["cost"]["usdMicros"], 14);
    assert_eq!(HistoricalUsage::decode_output(value).unwrap(), report);
    assert!(
        !HistoricalUsageReply::Complete {
            buckets: vec![row.clone(), row.clone()],
            sessions: 1,
            credit_micros: 0,
        }
        .valid_for(&request)
    );
    assert!(
        !HistoricalUsageReply::Complete {
            buckets: vec![HistoricalUsageBucket {
                day: request.end_day,
                ..row.clone()
            }],
            sessions: 1,
            credit_micros: 0,
        }
        .valid_for(&request)
    );

    // Kiro reports credits, never token buckets; other providers never credits.
    let spent = HistoricalUsageReply::Complete {
        buckets: Vec::new(),
        sessions: 1,
        credit_micros: 500_000,
    };
    assert!(!spent.valid_for(&request));
    let kiro = HistoricalUsageRequest {
        provider: cate_model::AgentProvider::Kiro,
        scan: None,
        ..request.clone()
    };
    assert!(spent.valid_for(&kiro));
    let Reply::Ok(value) = HistoricalUsage::reply(&spent).unwrap() else {
        unreachable!()
    };
    assert_eq!(value["creditMicros"], 500_000);
    assert_eq!(HistoricalUsage::decode_output(value).unwrap(), spent);
    assert!(
        !HistoricalUsageReply::Complete {
            buckets: vec![row],
            sessions: 1,
            credit_micros: 0,
        }
        .valid_for(&kiro)
    );
}

#[test]
fn historical_usage_calendar_cutoffs_are_bounded_and_allow_a_skipped_date() {
    use cate_protocol::agent_rpc::HistoricalUsageRequest;

    const DAY: i64 = 86_400_000;
    let cutoffs = vec![DAY * 100, DAY * 101, DAY * 101, DAY * 102];
    let request = HistoricalUsageRequest {
        provider: cate_model::AgentProvider::Codex,
        end_day: 103,
        days: 3,
        boundaries_ms: Some(cutoffs.clone()),
        scan: None,
    };
    assert!(request.valid());
    assert_eq!(request.day_at(DAY * 100 - 1), None);
    assert_eq!(request.day_at(DAY * 101 - 1), Some(100));
    assert_eq!(request.day_at(DAY * 101), Some(102));
    assert_eq!(request.day_at(DAY * 102), None);
    for malformed in [
        cutoffs[..3].to_vec(),
        vec![DAY * 100, DAY * 102, DAY * 101, DAY * 103],
        vec![i64::MIN, DAY * 101, DAY * 102, DAY * 103],
    ] {
        assert!(
            !HistoricalUsageRequest {
                boundaries_ms: Some(malformed),
                ..request.clone()
            }
            .valid()
        );
    }
}

#[test]
fn catalog_installations_wire_checks_scope_target_identity_and_provider_order() {
    use cate_model::AgentProvider::{ClaudeCode, Codex};
    use cate_protocol::skill_rpc::{
        BundledSkillTarget, CatalogInstallationTarget, CatalogInstallations,
        CatalogInstallationsRequest, CatalogInstallationsSnapshot, InstalledCatalogSkill,
    };

    let id = "cate/cate-cli".to_owned();
    let request = CatalogInstallationsRequest { id: id.clone() };
    let Message::Request { method, params, .. } =
        CatalogInstallations::request(11, &request).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(method, "skill.catalogInstallations");
    assert_eq!(CatalogInstallations::SPEC.scope, MethodScope::Workspace);
    assert_eq!(
        CatalogInstallations::decode_params(params).unwrap(),
        request
    );
    assert!(
        !CatalogInstallationsRequest {
            id: "cate/../escape".into()
        }
        .valid()
    );

    let bundled = CatalogInstallationTarget::Bundled(BundledSkillTarget {
        id: id.clone(),
        provider: ClaudeCode,
    });
    let external = CatalogInstallationTarget::External(InstalledCatalogSkill {
        id: id.clone(),
        provider: Codex,
        directory: "cate-cli".into(),
    });
    let snapshot = CatalogInstallationsSnapshot {
        id: id.clone(),
        targets: vec![bundled.clone(), external.clone()],
    };
    assert!(snapshot.valid());
    let Reply::Ok(payload) = CatalogInstallations::reply(&snapshot).unwrap() else {
        unreachable!()
    };
    assert_eq!(payload["targets"][0]["kind"], "bundled");
    assert_eq!(payload["targets"][1]["target"]["directory"], "cate-cli");
    assert_eq!(
        CatalogInstallations::decode_output(payload).unwrap(),
        snapshot
    );

    assert!(
        !CatalogInstallationsSnapshot {
            id: id.clone(),
            targets: vec![external, bundled.clone()]
        }
        .valid()
    );
    assert!(
        !CatalogInstallationsSnapshot {
            id,
            targets: vec![bundled.clone(), bundled.clone()]
        }
        .valid()
    );
    assert!(
        !CatalogInstallationsSnapshot {
            id: "example/other".into(),
            targets: vec![bundled]
        }
        .valid()
    );
}

#[test]
fn live_usage_wire_preserves_exact_terminal_and_validates_bounded_model_totals() {
    use cate_model::PanelId;
    use cate_protocol::{
        agent_rpc::{LiveUsage, LiveUsageModel, LiveUsageSnapshot, MAX_LIVE_USAGE_MODELS},
        external_api::TerminalResource,
        terminal_rpc::SessionId,
    };

    let target = TerminalResource {
        session: SessionId {
            epoch: EpochId::new("usage-epoch").unwrap(),
            panel: PanelId::new("codex").unwrap(),
            generation: 2,
        },
        terminal: 7,
    };
    let Message::Request { method, params, .. } = LiveUsage::request(11, &target).unwrap() else {
        unreachable!();
    };
    assert_eq!(method, "agent.liveUsage");
    assert_eq!(LiveUsage::SPEC.scope, MethodScope::Workspace);
    assert_eq!(LiveUsage::decode_params(params).unwrap(), target);

    let row = LiveUsageModel {
        model: "gpt-5".into(),
        uncached_input: 20,
        cache_read: 30,
        cache_write: 0,
        output: 12,
        reasoning: 3,
    };
    let snapshot = LiveUsageSnapshot {
        generation: 2,
        models: vec![row.clone()],
    };
    assert!(snapshot.valid());
    let Reply::Ok(value) = LiveUsage::reply(&snapshot).unwrap() else {
        unreachable!();
    };
    assert_eq!(value["models"][0]["cacheRead"], 30);
    assert_eq!(value["generation"], 2);
    assert_eq!(LiveUsage::decode_output(value).unwrap(), snapshot);
    assert!(
        !LiveUsageSnapshot {
            generation: 0,
            models: Vec::new()
        }
        .valid()
    );
    assert!(
        !LiveUsageSnapshot {
            generation: 2,
            models: vec![row.clone(); 2]
        }
        .valid()
    );
    let mut invalid = row;
    invalid.reasoning = 13;
    assert!(
        !LiveUsageSnapshot {
            generation: 2,
            models: vec![invalid.clone()]
        }
        .valid()
    );
    invalid.reasoning = 0;
    let oversized = (0..=MAX_LIVE_USAGE_MODELS)
        .map(|index| LiveUsageModel {
            model: format!("model-{index:03}"),
            ..invalid.clone()
        })
        .collect();
    assert!(
        !LiveUsageSnapshot {
            generation: 2,
            models: oversized
        }
        .valid()
    );
}

#[test]
fn typed_codecs_preserve_control_envelopes_and_reject_wrong_json_shapes() {
    let request =
        rpc::Subscribe::request(11, &DocumentSubscriptionRequest { subscription: 7 }).unwrap();
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        json!({"type":"request","id":11,"method":"document.subscribe","params":{"subscription":7}})
    );
    let Message::Request { params, .. } = request else {
        unreachable!()
    };
    assert_eq!(
        rpc::Subscribe::decode_params(params).unwrap().subscription,
        7
    );
    assert!(rpc::Subscribe::decode_params(json!({"subscription":7,"after":0})).is_err());
    assert!(rpc::Poll::decode_params(json!({"subscription":7})).is_err());
    let poll = rpc::Poll::request(
        12,
        &DocumentPollRequest {
            subscription: 7,
            after: 0,
        },
    )
    .unwrap();
    assert!(matches!(poll, Message::Request { id:12, method, .. } if method == rpc::POLL));
    let reply = DocumentPollReply {
        subscription: 7,
        cursor: 0,
        item: cate_protocol::DocumentFeedItem::Idle,
    };
    let Reply::Ok(value) = rpc::Poll::reply(&reply).unwrap() else {
        unreachable!()
    };
    assert_eq!(rpc::Poll::decode_output(value).unwrap(), reply);
    assert!(rpc::ReleaseBulk::decode_output(json!(42)).is_err());
    assert_eq!(
        rpc::ReleaseBulk::reply(&true).unwrap(),
        Reply::Ok(json!(true))
    );
    for value in [json!({}), json!([]), json!(false), json!("null")] {
        assert!(api::Version::decode_params(value.clone()).is_err());
        assert!(rpc::Snapshot::decode_params(value.clone()).is_err());
        assert!(rpc::Flush::decode_params(value).is_err());
    }
    assert_eq!(
        api::Version::request(1, &()).unwrap(),
        Message::Request {
            id: 1,
            method: "version".into(),
            params: json!(null)
        }
    );
    let Reply::Ok(value) = api::Version::reply(&VersionInfo::default()).unwrap() else {
        unreachable!()
    };
    assert_eq!(
        api::Version::decode_output(value).unwrap(),
        VersionInfo::default()
    );
}

#[test]
fn borrowed_snapshot_and_resume_shapes_decode_as_the_declared_owned_outputs() {
    let snapshot = DocumentSnapshot {
        epoch: EpochId::new("typed").unwrap(),
        sequence: 0,
        durable_through: 0,
        document: Document::default(),
        client_counters: BTreeMap::new(),
        retired_counters: 0,
        warnings: vec![],
        persistence_problem: None,
    };
    let borrowed = DocumentSubscribed {
        subscription: 1,
        snapshot: &snapshot,
    };
    let wire = serde_json::to_value(DocumentRpcResult::Value(borrowed)).unwrap();
    assert_eq!(
        rpc::Subscribe::decode_output(wire).unwrap(),
        DocumentRpcResult::Value(DocumentSubscribed {
            subscription: 1,
            snapshot: snapshot.clone()
        })
    );
    let changes = DocumentChanges {
        epoch: snapshot.epoch.clone(),
        after: 0,
        sequence: 0,
        durable_through: 0,
        changes: vec![],
        warnings: vec![],
        persistence_problem: None,
    };
    for state in [
        DocumentResumeState::Snapshot(&snapshot),
        DocumentResumeState::Changes(&changes),
    ] {
        let borrowed: DocumentResumed<&DocumentSnapshot, &DocumentChanges> = DocumentResumed {
            subscription: 2,
            state,
        };
        let wire = serde_json::to_value(DocumentRpcResult::Value(borrowed)).unwrap();
        let output = rpc::Resume::decode_output(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(output).unwrap(), wire);
    }
}

#[test]
fn generated_dispatch_routes_only_declared_methods_and_their_exact_parameter_types() {
    assert!(matches!(
        rpc::Call::decode(rpc::POLL, json!({"subscription":7,"after":3})),
        Ok(rpc::Call::Poll(DocumentPollRequest {
            subscription: 7,
            after: 3
        }))
    ));
    assert!(
        matches!(rpc::Call::decode(rpc::SUBSCRIBE, json!({"subscription":7,"after":3})), Err(error) if error.code == cate_protocol::RpcErrorCode::InvalidRequest)
    );
    assert!(
        matches!(rpc::Call::decode("document.unknown", json!(null)), Err(error) if error.code == cate_protocol::RpcErrorCode::MethodNotFound)
    );
    assert!(matches!(
        api::Call::decode(api::VERSION, json!(null)),
        Ok(api::Call::Version(()))
    ));
    assert!(
        matches!(api::Call::decode(api::VERSION, json!({})), Err(error) if error.code == cate_protocol::RpcErrorCode::InvalidRequest)
    );
    assert!(
        matches!(api::Call::decode(rpc::SNAPSHOT, json!(null)), Err(error) if error.code == cate_protocol::RpcErrorCode::MethodNotFound)
    );
}

#[test]
fn agent_hook_trust_names_its_terminal_and_three_answers() {
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{
        agent_rpc::{AgentHookTrust, HookTrust},
        external_api::TerminalResource,
        terminal_rpc::SessionId,
    };
    let target = TerminalResource {
        session: SessionId {
            epoch: EpochId::new("hook-epoch").unwrap(),
            panel: PanelId::new("codex").unwrap(),
            generation: 1,
        },
        terminal: 3,
    };
    let Message::Request { method, params, .. } = HookTrust::request(4, &target).unwrap() else {
        unreachable!();
    };
    assert_eq!(method, "agent.hookTrust");
    assert_eq!(HookTrust::SPEC.scope, MethodScope::Workspace);
    assert_eq!(HookTrust::decode_params(params).unwrap(), target);
    for (trust, wire) in [
        (AgentHookTrust::Trusted, "trusted"),
        (AgentHookTrust::ApprovalRequired, "approvalRequired"),
        (AgentHookTrust::Unknown, "unknown"),
    ] {
        assert_eq!(serde_json::to_value(trust).unwrap(), wire);
    }
    assert!(serde_json::from_value::<AgentHookTrust>("untrusted".into()).is_err());
}
