use super::*;
use AgentProvider::{ClaudeCode, Codex};

const NY_OCT_1: i64 = 1_790_827_200_000;
const NY_OCT_2: i64 = 1_790_913_600_000;
const NY_OCT_3: i64 = 1_791_000_000_000;

fn record(model: &str) -> UsageRecord {
    UsageRecord {
        provider: ClaudeCode,
        session: "session".into(),
        model: model.into(),
        timestamp_ms: NY_OCT_2 - 7_200_000,
        response_id: None,
        tokens: UsageTokens {
            uncached_input: 1_000,
            ..UsageTokens::default()
        },
        reported_cost_usd: None,
    }
}

fn rate(input: f64) -> UsageRate {
    UsageRate {
        input,
        cache_read: input,
        cache_write: input,
        output: input,
    }
}

#[test]
fn usage_aliases_bare_names_and_never_prices_synthetic_or_family_names() {
    let prices = UsagePrices::new(
        BTreeMap::from([
            ("openai/gpt-5".into(), rate(1.25e-6)),
            ("claude-sonnet-4-5".into(), rate(3e-6)),
            ("sonnet".into(), rate(3e-6)),
            ("anthropic/<synthetic>".into(), rate(3e-6)),
            ("one/conflict".into(), rate(1e-6)),
            ("two/conflict".into(), rate(2e-6)),
            ("one/agreed".into(), rate(2e-6)),
            ("two/agreed".into(), rate(2e-6)),
            ("canonical".into(), rate(3e-6)),
            ("one/canonical".into(), rate(2e-6)),
        ]),
        BTreeMap::new(),
    );
    let expected = [
        ("gpt-5", Some(rate(1.25e-6))),
        (" Claude-Sonnet-4-5[1m] ", Some(rate(3e-6))),
        ("<synthetic>", None),
        ("anthropic/<synthetic>", None),
        ("sonnet", None),
        ("conflict", None),
        ("two/conflict", Some(rate(2e-6))),
        ("agreed", Some(rate(2e-6))),
        ("canonical", Some(rate(3e-6))),
    ];
    for (model, rate) in expected {
        assert_eq!(prices.known_rate(model), rate, "{model}");
    }
}

#[test]
fn usage_prefers_override_then_reported_cost_then_known_rate() {
    let prices = UsagePrices::new(
        BTreeMap::from([("openai/gpt-5".into(), rate(1.25e-6))]),
        BTreeMap::from([(" gpt-5[custom] ".into(), rate(2e-6))]),
    );
    let tokens = UsageTokens {
        uncached_input: 1_000_000,
        cache_read: 100_000,
        cache_write: 200_000,
        output: 300_000,
        reasoning: 100_000,
    };
    let cases = [
        (" gpt-5[custom] ", Some(9.0), 3.2, 0, 0),
        ("GPT-5[custom]", Some(9.0), 9.0, 1, 0),
        ("gpt-5", None, 2.0, 0, 0),
        ("gpt-5", Some(f64::NAN), 2.0, 0, 0),
        ("mystery", Some(0.0), 0.0, 1, 0),
        ("mystery", None, 0.0, 0, 1),
    ];
    for (model, reported_cost_usd, cost, reported, unpriced) in cases {
        let [bucket]: [UsageBucket; 1] = aggregate_agent_usage(
            &BTreeSet::from([(ClaudeCode, "session")]),
            &[NY_OCT_1, NY_OCT_2],
            &prices,
            [UsageRecord {
                reported_cost_usd,
                tokens,
                ..record(model)
            }],
        )
        .unwrap()
        .try_into()
        .unwrap();
        assert_eq!(bucket.tokens, tokens);
        assert!((bucket.cost_usd - cost).abs() < 1e-12, "{model}");
        assert_eq!(bucket.provider_reported_records, reported);
        assert_eq!(bucket.unpriced_records, unpriced);
    }
}

#[test]
fn usage_buckets_by_local_day_and_counts_a_repeated_response_once() {
    let prices = UsagePrices::new(
        BTreeMap::from([("claude-sonnet-4-5".into(), rate(3e-6))]),
        BTreeMap::new(),
    );
    let record = || UsageRecord {
        response_id: Some("response".into()),
        ..record("claude-sonnet-4-5")
    };
    let buckets = aggregate_agent_usage(
        &BTreeSet::from([(ClaudeCode, "session")]),
        &[NY_OCT_1, NY_OCT_2],
        &prices,
        [
            record(),
            record(),
            UsageRecord {
                timestamp_ms: NY_OCT_2 + 3_600_000,
                response_id: None,
                ..record()
            },
        ],
    )
    .unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].day_start_ms, NY_OCT_1);
    assert_eq!(buckets[0].provider, ClaudeCode);
    assert_eq!(buckets[0].records, 1);
    assert_eq!(buckets[0].unpriced_records, 0);
    assert!((buckets[0].cost_usd - 0.003).abs() < 1e-12);
}

#[test]
fn usage_scope_and_period_are_applied_before_provider_response_deduplication() {
    let response = |provider, session: &str, timestamp_ms| UsageRecord {
        provider,
        session: session.into(),
        timestamp_ms,
        response_id: Some("shared-response-key".into()),
        ..record("model")
    };
    let buckets = aggregate_agent_usage(
        &BTreeSet::from([
            (ClaudeCode, "session"),
            (ClaudeCode, "resumed-worktree-session"),
            (Codex, "session"),
        ]),
        &[NY_OCT_1, NY_OCT_2, NY_OCT_3],
        &UsagePrices::default(),
        [
            response(ClaudeCode, "another-workspace", NY_OCT_1),
            response(ClaudeCode, "session", NY_OCT_3),
            response(ClaudeCode, "session", NY_OCT_1 - 1),
            response(ClaudeCode, "session", NY_OCT_1),
            response(ClaudeCode, "resumed-worktree-session", NY_OCT_1),
            response(Codex, "session", NY_OCT_2),
            response(Codex, "resumed-worktree-session", NY_OCT_2),
        ],
    )
    .unwrap();
    let keys: Vec<_> = buckets
        .iter()
        .map(|bucket| (bucket.day_start_ms, bucket.provider, bucket.records))
        .collect();
    assert_eq!(keys, [(NY_OCT_1, ClaudeCode, 1), (NY_OCT_2, Codex, 1)]);
}

#[test]
fn usage_accepts_local_days_with_different_lengths_and_rejects_invalid_boundaries() {
    let fall_back = 1_793_505_600_000;
    let day_after = 1_793_595_600_000;
    let buckets = aggregate_agent_usage(
        &BTreeSet::from([(ClaudeCode, "session")]),
        &[fall_back, day_after, day_after + 86_400_000],
        &UsagePrices::default(),
        [
            UsageRecord {
                timestamp_ms: day_after - 1,
                ..record("model")
            },
            UsageRecord {
                timestamp_ms: day_after,
                ..record("model")
            },
        ],
    )
    .unwrap();
    assert_eq!(buckets.len(), 2);
    assert_eq!(buckets[0].day_start_ms, fall_back);
    assert_eq!(buckets[1].day_start_ms, day_after);
    assert_eq!(
        aggregate_agent_usage(&BTreeSet::new(), &[1, 1], &UsagePrices::default(), []),
        Err(UsageAggregationError::InvalidDayBoundaries)
    );
}

#[test]
fn usage_keeps_cache_savings_separate_and_rejects_overflow() {
    let prices = UsagePrices::new(
        BTreeMap::from([(
            "model".into(),
            UsageRate {
                input: 0.5,
                cache_read: 0.25,
                cache_write: 0.75,
                output: 1.0,
            },
        )]),
        BTreeMap::new(),
    );
    let scope = BTreeSet::from([(ClaudeCode, "session")]);
    let window = &[NY_OCT_1, NY_OCT_2];
    let buckets = aggregate_agent_usage(
        &scope,
        window,
        &prices,
        [UsageRecord {
            tokens: UsageTokens {
                uncached_input: 3,
                cache_read: 4,
                cache_write: 5,
                output: 6,
                reasoning: 2,
            },
            ..record("model")
        }],
    )
    .unwrap();
    assert_eq!(buckets[0].cost_usd, 12.25);
    assert_eq!(buckets[0].cache_savings_usd, 1.0);
    assert_eq!(
        aggregate_agent_usage(
            &scope,
            window,
            &prices,
            [
                record("model"),
                UsageRecord {
                    tokens: UsageTokens {
                        uncached_input: u64::MAX,
                        ..UsageTokens::default()
                    },
                    ..record("model")
                },
            ],
        ),
        Err(UsageAggregationError::Overflow)
    );
}
