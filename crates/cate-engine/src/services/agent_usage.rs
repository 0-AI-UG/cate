//! Workspace-scoped aggregation of normalized records from agent stores.

use cate_model::AgentProvider;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(unix)]
#[path = "agent_usage/claude.rs"]
mod claude;
#[cfg(unix)]
#[path = "agent_usage/codex.rs"]
mod codex;
#[cfg(unix)]
#[path = "agent_usage/grok.rs"]
mod grok;
#[cfg(unix)]
#[path = "agent_usage/kiro.rs"]
mod kiro;
#[cfg(unix)]
#[path = "agent_usage/opencode.rs"]
mod opencode;
#[cfg(unix)]
#[path = "agent_usage/pi.rs"]
mod pi;
#[cfg(unix)]
#[path = "agent_usage/scope.rs"]
mod scope;
#[cfg(unix)]
pub(crate) use claude::HistoricalClaudeUsage;
#[cfg(unix)]
pub(crate) use claude::{ClaudeUsageScan, claude_resume_prefix};
#[cfg(unix)]
pub use codex::{CodexUsageScan, HistoricalCodexUsage, HistoricalUsageIncrement, UsageScanBatch};
#[cfg(unix)]
pub(crate) use codex::{CodexUsageSource, codex_session_header};
#[cfg(unix)]
pub(crate) use grok::{
    GrokUsageScan, HistoricalGrokUsage, grok_session_prefix, grok_transcript_path,
};
#[cfg(unix)]
pub(crate) use kiro::HistoricalKiroUsage;
#[cfg(unix)]
pub(crate) use opencode::{
    HistoricalOpenCodeUsage, OpenCodeUsageScan, database as opencode_database,
};
#[cfg(unix)]
pub(crate) use pi::HistoricalPiUsage;
#[cfg(unix)]
#[path = "agent_usage/model_rates.rs"]
mod model_rates;
#[cfg(unix)]
pub(crate) use model_rates::{ModelRates, RateTable};
#[cfg(unix)]
#[path = "agent_usage/price_file.rs"]
pub(crate) mod price_file;

#[cfg(unix)]
#[derive(Clone, Default)]
pub(crate) enum LiveUsageScan {
    #[default]
    Empty,
    Codex(CodexUsageScan),
    Claude(ClaudeUsageScan),
    Grok(GrokUsageScan),
    OpenCode(OpenCodeUsageScan),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageTokens {
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// A subset of output tokens. Tracked separately and billed once.
    pub reasoning: u64,
}

impl UsageTokens {
    pub(crate) fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            uncached_input: self.uncached_input.checked_add(other.uncached_input)?,
            cache_read: self.cache_read.checked_add(other.cache_read)?,
            cache_write: self.cache_write.checked_add(other.cache_write)?,
            output: self.output.checked_add(other.output)?,
            reasoning: self.reasoning.checked_add(other.reasoning)?,
        })
    }
}

/// A single provider reading. Response IDs must identify the same usage across
/// resumed copies of a session. Supply no ID when the store cannot prove one.
#[derive(Debug)]
pub struct UsageRecord {
    pub provider: AgentProvider,
    pub session: String,
    pub model: String,
    pub timestamp_ms: i64,
    pub response_id: Option<String>,
    pub tokens: UsageTokens,
    /// An authoritative cost. Readers omit provider placeholders.
    pub reported_cost_usd: Option<f64>,
}

/// USD per token. Readers can use the ordinary input rate for unspecified cache rates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UsageRate {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
}

impl UsageRate {
    fn valid(self) -> bool {
        [self.input, self.cache_read, self.cache_write, self.output]
            .into_iter()
            .all(valid_cost)
    }

    fn price(self, tokens: UsageTokens) -> f64 {
        tokens.uncached_input as f64 * self.input
            + tokens.cache_read as f64 * self.cache_read
            + tokens.cache_write as f64 * self.cache_write
            + tokens.output as f64 * self.output
    }
}

#[derive(Debug, Default)]
pub struct UsagePrices {
    known: BTreeMap<String, UsageRate>,
    overrides: BTreeMap<String, UsageRate>,
}

impl UsagePrices {
    /// Known rates accept unambiguous bare aliases and strip observed bracketed
    /// model variants. Overrides use the exact trimmed model ID.
    pub fn new(known: BTreeMap<String, UsageRate>, overrides: BTreeMap<String, UsageRate>) -> Self {
        let mut known: BTreeMap<_, _> = known
            .into_iter()
            .filter_map(|(name, rate)| {
                let key = name.trim().to_lowercase();
                (!key.is_empty() && rate.valid()).then_some((key, rate))
            })
            .collect();
        let mut aliases = BTreeMap::new();
        for (name, &rate) in &known {
            if let Some((_, alias)) = name.rsplit_once('/')
                && !alias.is_empty()
                && !known.contains_key(alias)
            {
                let held = aliases.entry(alias).or_insert(Some(rate));
                if *held != Some(rate) {
                    *held = None;
                }
            }
        }
        let aliases: Vec<_> = aliases
            .into_iter()
            .filter_map(|(name, rate)| rate.map(|rate| (name.to_owned(), rate)))
            .collect();
        known.extend(aliases);
        let overrides = overrides
            .into_iter()
            .filter_map(|(name, rate)| {
                let key = name.trim();
                (!key.is_empty() && rate.valid()).then(|| (key.to_owned(), rate))
            })
            .collect();
        Self { known, overrides }
    }

    fn known_rate(&self, model: &str) -> Option<UsageRate> {
        let model = model.trim().to_lowercase();
        let key = model.split_once('[').map_or(model.as_str(), |(key, _)| key);
        let bare = key.rsplit_once('/').map_or(key, |(_, bare)| bare);
        match bare {
            "" | "<synthetic>" | "synthetic" | "opus" | "sonnet" | "haiku" | "fable" => None,
            _ => self
                .known
                .get(key)
                .or_else(|| self.known.get(bare))
                .copied(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageBucket {
    /// UTC instant when this local day began, using the caller's resolved zone.
    pub day_start_ms: i64,
    pub provider: AgentProvider,
    pub model: String,
    pub tokens: UsageTokens,
    pub records: usize,
    pub unpriced_records: usize,
    pub provider_reported_records: usize,
    pub cost_usd: f64,
    pub cache_savings_usd: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageAggregationError {
    InvalidDayBoundaries,
    Overflow,
}

#[derive(Default)]
pub(crate) struct Bucket {
    pub(crate) tokens: UsageTokens,
    pub(crate) records: usize,
    pub(crate) unpriced_records: usize,
    provider_reported_records: usize,
    pub(crate) cost_usd: f64,
    cache_savings_usd: f64,
}

impl Bucket {
    pub(crate) fn add(
        &mut self,
        prices: &UsagePrices,
        record: &UsageRecord,
    ) -> Result<(), UsageAggregationError> {
        let price_override = prices.overrides.get(record.model.trim()).copied();
        let rate = price_override.or_else(|| prices.known_rate(&record.model));
        let (cost_usd, reported, unpriced) = if let Some(cost) =
            record.reported_cost_usd.filter(|&cost| valid_cost(cost))
            && price_override.is_none()
        {
            (cost, 1, 0)
        } else if let Some(rate) = rate {
            (rate.price(record.tokens), 0, 0)
        } else {
            (0.0, 0, 1)
        };
        self.merge(Self {
            tokens: record.tokens,
            records: 1,
            unpriced_records: unpriced,
            provider_reported_records: reported,
            cost_usd,
            cache_savings_usd: rate.map_or(0.0, |rate| {
                record.tokens.cache_read as f64 * (rate.input - rate.cache_read)
            }),
        })
    }

    pub(crate) fn merge(&mut self, other: Self) -> Result<(), UsageAggregationError> {
        let overflow = UsageAggregationError::Overflow;
        let cost_usd = self.cost_usd + other.cost_usd;
        let cache_savings_usd = self.cache_savings_usd + other.cache_savings_usd;
        if !cost_usd.is_finite() || !cache_savings_usd.is_finite() {
            return Err(UsageAggregationError::Overflow);
        }
        *self = Self {
            tokens: self.tokens.checked_add(other.tokens).ok_or(overflow)?,
            records: self.records.checked_add(other.records).ok_or(overflow)?,
            unpriced_records: self
                .unpriced_records
                .checked_add(other.unpriced_records)
                .ok_or(overflow)?,
            provider_reported_records: self
                .provider_reported_records
                .checked_add(other.provider_reported_records)
                .ok_or(overflow)?,
            cost_usd,
            cache_savings_usd,
        };
        Ok(())
    }
}

fn valid_cost(cost: f64) -> bool {
    cost.is_finite() && cost >= 0.0
}

/// Consume a record stream using session identities already admitted to this
/// workspace. Boundaries are increasing UTC instants (including the exclusive
/// end of the last local day). The caller resolves time zones and daylight
/// saving transitions. Within this scope the first copy of a provider response
/// wins, including copies from different resumed sessions.
pub fn aggregate_agent_usage(
    admitted_sessions: &BTreeSet<(AgentProvider, &str)>,
    day_boundaries_ms: &[i64],
    prices: &UsagePrices,
    records: impl IntoIterator<Item = UsageRecord>,
) -> Result<Vec<UsageBucket>, UsageAggregationError> {
    if day_boundaries_ms.len() < 2 || day_boundaries_ms.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(UsageAggregationError::InvalidDayBoundaries);
    }
    let mut seen = BTreeSet::new();
    let mut buckets: BTreeMap<(i64, AgentProvider, String), Bucket> = BTreeMap::new();
    for mut record in records {
        if record.session.is_empty()
            || !admitted_sessions.contains(&(record.provider, record.session.as_str()))
        {
            continue;
        }
        let next = day_boundaries_ms.partition_point(|&start| start <= record.timestamp_ms);
        if next == 0 || next == day_boundaries_ms.len() {
            continue;
        }
        if let Some(id) = record.response_id.take().filter(|id| !id.is_empty())
            && !seen.insert((record.provider, id))
        {
            continue;
        }
        let key = (
            day_boundaries_ms[next - 1],
            record.provider,
            record.model.clone(),
        );
        buckets.entry(key).or_default().add(prices, &record)?;
    }
    Ok(buckets
        .into_iter()
        .map(|((day_start_ms, provider, model), bucket)| UsageBucket {
            day_start_ms,
            provider,
            model,
            tokens: bucket.tokens,
            records: bucket.records,
            unpriced_records: bucket.unpriced_records,
            provider_reported_records: bucket.provider_reported_records,
            cost_usd: bucket.cost_usd,
            cache_savings_usd: bucket.cache_savings_usd,
        })
        .collect())
}

#[cfg(test)]
#[path = "agent_usage/tests.rs"]
mod tests;
