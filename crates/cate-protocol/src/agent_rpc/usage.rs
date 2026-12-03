use super::LiveUsageModel;
use cate_model::AgentProvider;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_HISTORICAL_USAGE_BUCKETS: usize = 1536;
pub const MAX_HISTORICAL_USAGE_DAYS: u8 = 90;
pub const HISTORICAL_USAGE_PROVIDERS: [AgentProvider; 6] = [
    AgentProvider::Codex,
    AgentProvider::ClaudeCode,
    AgentProvider::OpenCode,
    AgentProvider::Grok,
    AgentProvider::Pi,
    AgentProvider::Kiro,
];
const MILLIS_PER_DAY: i64 = 86_400_000;
const MILLIS_PER_HOUR: i64 = 3_600_000;
/// A one-day window given as this many cutoffs is totalled per hour (the
/// legacy "Past 24 hours" chart).
pub const HOURLY_USAGE_BOUNDARIES: usize = 25;
const MAX_TIME_ZONE_SHIFT_MS: u64 = 26 * 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoricalUsageRequest {
    pub provider: AgentProvider,
    /// Exclusive civil date, numbered as days since the Unix epoch.
    pub end_day: i64,
    pub days: u8,
    /// The start of each civil day and the exclusive end, as Unix milliseconds.
    /// None groups by UTC days. For a one-day window, 25 cutoffs an hour
    /// apart group it by hour instead.
    pub boundaries_ms: Option<Vec<i64>>,
    /// Connection-local scan continuation, or None to begin a new scan.
    pub scan: Option<u64>,
}

impl HistoricalUsageRequest {
    pub fn valid(&self) -> bool {
        HISTORICAL_USAGE_PROVIDERS.contains(&self.provider)
            && (1..=MAX_HISTORICAL_USAGE_DAYS).contains(&self.days)
            && (i64::from(self.days)..=3_000_000).contains(&self.end_day)
            && self.scan != Some(0)
            && self.boundaries_ms.as_ref().is_none_or(|boundaries| {
                if self.hourly() {
                    let start = (self.end_day - 1) * MILLIS_PER_DAY;
                    return boundaries
                        .windows(2)
                        .all(|pair| pair[1].checked_sub(pair[0]) == Some(MILLIS_PER_HOUR))
                        && boundaries[0].abs_diff(start) <= MAX_TIME_ZONE_SHIFT_MS
                        && boundaries[24].abs_diff(start + MILLIS_PER_DAY)
                            <= MAX_TIME_ZONE_SHIFT_MS;
                }
                let utc_days = self.end_day - i64::from(self.days)..=self.end_day;
                boundaries.len() == usize::from(self.days) + 1
                    && boundaries.windows(2).all(|pair| pair[0] <= pair[1])
                    && boundaries.iter().zip(utc_days).all(|(millis, day)| {
                        millis.abs_diff(day * MILLIS_PER_DAY) <= MAX_TIME_ZONE_SHIFT_MS
                    })
            })
    }

    /// Whether this one-day window is totalled per hour.
    pub fn hourly(&self) -> bool {
        self.days == 1
            && self
                .boundaries_ms
                .as_ref()
                .is_some_and(|boundaries| boundaries.len() == HOURLY_USAGE_BOUNDARIES)
    }

    /// The hour of an hourly window a timestamp falls in.
    pub fn hour_at(&self, timestamp_ms: i64) -> Option<u8> {
        let boundaries = self.boundaries_ms.as_ref().filter(|_| self.hourly())?;
        let index = boundaries
            .partition_point(|&boundary| boundary <= timestamp_ms)
            .checked_sub(1)?;
        u8::try_from(index).ok().filter(|hour| *hour < 24)
    }

    /// Return the civil date label for a timestamp in an admitted range.
    pub fn day_at(&self, timestamp_ms: i64) -> Option<i64> {
        if self.hourly() {
            return self.hour_at(timestamp_ms).map(|_| self.end_day - 1);
        }
        let start_day = self.end_day.checked_sub(i64::from(self.days))?;
        let range = start_day..self.end_day;
        let day = if let Some(boundaries) = &self.boundaries_ms {
            if timestamp_ms >= *boundaries.last()? {
                return None;
            }
            // Equal cutoffs represent a skipped civil date.
            let index = boundaries
                .partition_point(|&boundary| boundary <= timestamp_ms)
                .checked_sub(1)?;
            start_day.checked_add(i64::try_from(index).ok()?)?
        } else {
            timestamp_ms.div_euclid(MILLIS_PER_DAY)
        };
        range.contains(&day).then_some(day)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum HistoricalUsageReply {
    Progress {
        scan: u64,
    },
    Complete {
        buckets: Vec<HistoricalUsageBucket>,
        /// Agent sessions with usage in the window.
        #[serde(default)]
        sessions: u64,
        /// Credits spent in the window, in millionths. Kiro records credits,
        /// not tokens, so its reply has no buckets.
        #[serde(default, rename = "creditMicros", skip_serializing_if = "is_zero")]
        credit_micros: u64,
    },
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl HistoricalUsageReply {
    pub fn valid_for(&self, request: &HistoricalUsageRequest) -> bool {
        if !request.valid() {
            return false;
        }
        match self {
            Self::Progress { scan } => {
                *scan != 0 && request.scan.is_none_or(|expected| expected == *scan)
            }
            Self::Complete {
                buckets,
                credit_micros,
                ..
            } => {
                if request.provider == AgentProvider::Kiro {
                    return buckets.is_empty();
                }
                let days = request.end_day - i64::from(request.days)..request.end_day;
                let hourly = request.hourly();
                *credit_micros == 0
                    && buckets.len() <= MAX_HISTORICAL_USAGE_BUCKETS
                    && buckets.iter().all(|bucket| {
                        days.contains(&bucket.day)
                            && bucket.tokens.valid()
                            && bucket.hour.is_some() == hourly
                            && bucket.hour.is_none_or(|hour| hour < 24)
                    })
                    && buckets.windows(2).all(|pair| {
                        (pair[0].day, pair[0].hour, &pair[0].tokens.model)
                            < (pair[1].day, pair[1].hour, &pair[1].tokens.model)
                    })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalUsageBucket {
    pub day: i64,
    /// The hour of an hourly window, from its first cutoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hour: Option<u8>,
    pub tokens: LiveUsageModel,
    /// Missing when none of the records can be priced.
    pub cost: Option<HistoricalUsageCost>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoricalUsageCost {
    pub usd_micros: u64,
    pub unpriced_records: u64,
}

pub const MAX_USAGE_PRICE_OVERRIDES: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsagePriceRate {
    pub input_per_million: f64,
    pub output_per_million: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_per_million: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_per_million: Option<f64>,
}

impl UsagePriceRate {
    pub fn valid(&self) -> bool {
        [
            Some(self.input_per_million),
            Some(self.output_per_million),
            self.cache_read_per_million,
            self.cache_write_per_million,
        ]
        .into_iter()
        .flatten()
        .all(|rate| rate.is_finite() && rate >= 0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsagePriceSettings {
    pub revision: [u8; 32],
    pub overrides: BTreeMap<String, UsagePriceRate>,
}

impl UsagePriceSettings {
    pub fn valid(&self) -> bool {
        self.overrides.len() <= MAX_USAGE_PRICE_OVERRIDES
            && self.overrides.iter().all(|(model, rate)| {
                valid_usage_price_model(model) && model.trim() == model && rate.valid()
            })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsagePriceChange {
    pub expected: [u8; 32],
    pub model: String,
    /// A missing rate removes this override.
    pub rate: Option<UsagePriceRate>,
}

impl UsagePriceChange {
    pub fn valid(&self) -> bool {
        valid_usage_price_model(&self.model)
            && self.model.trim() == self.model
            && self.rate.as_ref().is_none_or(UsagePriceRate::valid)
    }
}

pub fn valid_usage_price_model(model: &str) -> bool {
    !model.trim().is_empty() && model.len() <= 256 && !model.chars().any(char::is_control)
}
