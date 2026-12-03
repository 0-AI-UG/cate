//! The usage overview's figures (legacy `UsageSummary`): every agent's
//! history buckets totalled per agent, per day and per model, plus the
//! display formats the legacy overview uses.

use cate_model::AgentProvider;
use cate_protocol::agent_rpc::HistoricalUsageBucket;

/// The legacy reading order of every chart and table.
pub(super) const AGENT_ORDER: [AgentProvider; 7] = [
    AgentProvider::Codex,
    AgentProvider::ClaudeCode,
    AgentProvider::Grok,
    AgentProvider::OpenCode,
    AgentProvider::Kiro,
    AgentProvider::Pi,
    AgentProvider::Cursor,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Totals {
    pub cached_input: u64,
    pub uncached_input: u64,
    pub output: u64,
    pub cost_micros: u64,
    /// Agent sessions with usage in the window (agent and window totals only).
    pub sessions: u64,
}

impl Totals {
    /// Processed tokens: input read from and written to the cache, uncached
    /// input and output (reasoning is part of output).
    pub fn tokens(&self) -> u64 {
        self.cached_input
            .saturating_add(self.uncached_input)
            .saturating_add(self.output)
    }

    fn add(&mut self, bucket: &HistoricalUsageBucket) {
        let tokens = &bucket.tokens;
        self.cached_input = self.cached_input.saturating_add(tokens.cache_read);
        self.uncached_input = self
            .uncached_input
            .saturating_add(tokens.uncached_input)
            .saturating_add(tokens.cache_write);
        self.output = self.output.saturating_add(tokens.output);
        self.cost_micros = self
            .cost_micros
            .saturating_add(bucket.cost.map_or(0, |cost| cost.usd_micros));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Metric {
    Cost,
    Tokens,
}

impl Metric {
    pub fn of(self, totals: &Totals) -> u64 {
        match self {
            Self::Cost => totals.cost_micros,
            Self::Tokens => totals.tokens(),
        }
    }

    pub fn format(self, value: f64) -> String {
        match self {
            Self::Cost => format_usd(value),
            Self::Tokens => format_tokens(value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ModelTotals {
    pub provider: AgentProvider,
    pub model: String,
    pub totals: Totals,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Summary {
    /// Every civil day of the window, oldest first; for an hourly window,
    /// its hours 0..24.
    pub days: Vec<i64>,
    /// The start of an hourly window (the legacy "Past 24 hours" chart), as
    /// Unix milliseconds.
    pub hour_start: Option<i64>,
    /// Agents with activity, in reading order, with their totals.
    pub agents: Vec<(AgentProvider, Totals)>,
    /// One row per day of `days`: each active agent's totals, in `agents` order.
    pub daily: Vec<Vec<Totals>>,
    pub models: Vec<ModelTotals>,
    pub total: Totals,
    /// Records the runtime could not price; their cost is missing from the totals.
    pub unpriced_records: u64,
    /// Buckets with no priced record at all.
    pub unpriced_buckets: u64,
}

impl Summary {
    pub fn new(
        days: std::ops::Range<i64>,
        hour_start: Option<i64>,
        buckets: &[(AgentProvider, HistoricalUsageBucket)],
        sessions: &[(AgentProvider, u64)],
    ) -> Self {
        let mut summary = Self {
            days: match hour_start {
                Some(_) => (0..24).collect(),
                None => days.clone().collect(),
            },
            hour_start,
            ..Self::default()
        };
        let mut by_agent = [Totals::default(); AGENT_ORDER.len()];
        let mut by_day = vec![[Totals::default(); AGENT_ORDER.len()]; summary.days.len()];
        for (provider, bucket) in buckets {
            let Some(agent) = AGENT_ORDER.iter().position(|order| order == provider) else {
                continue;
            };
            let slot = match (hour_start, bucket.hour) {
                (Some(_), Some(hour)) => Some(i64::from(hour)),
                (None, None) => Some(bucket.day - days.start),
                _ => None,
            };
            let Some(day) = slot
                .and_then(|slot| usize::try_from(slot).ok())
                .filter(|day| *day < by_day.len())
            else {
                continue;
            };
            summary.total.add(bucket);
            by_agent[agent].add(bucket);
            by_day[day][agent].add(bucket);
            match bucket.cost {
                Some(cost) => {
                    summary.unpriced_records = summary
                        .unpriced_records
                        .saturating_add(cost.unpriced_records);
                }
                None => summary.unpriced_buckets += 1,
            }
            match summary
                .models
                .iter_mut()
                .find(|row| row.provider == *provider && row.model == bucket.tokens.model)
            {
                Some(row) => row.totals.add(bucket),
                None => {
                    let mut totals = Totals::default();
                    totals.add(bucket);
                    summary.models.push(ModelTotals {
                        provider: *provider,
                        model: bucket.tokens.model.clone(),
                        totals,
                    });
                }
            }
        }
        for (provider, count) in sessions {
            if let Some(agent) = AGENT_ORDER.iter().position(|order| order == provider) {
                by_agent[agent].sessions = by_agent[agent].sessions.saturating_add(*count);
                summary.total.sessions = summary.total.sessions.saturating_add(*count);
            }
        }
        let active: Vec<usize> = (0..AGENT_ORDER.len())
            .filter(|&agent| by_agent[agent].tokens() > 0 || by_agent[agent].cost_micros > 0)
            .collect();
        summary.agents = active
            .iter()
            .map(|&agent| (AGENT_ORDER[agent], by_agent[agent]))
            .collect();
        summary.daily = by_day
            .iter()
            .map(|row| active.iter().map(|&agent| row[agent]).collect())
            .collect();
        summary.models.sort_by(|a, b| {
            b.totals
                .cost_micros
                .cmp(&a.totals.cost_micros)
                .then(b.totals.tokens().cmp(&a.totals.tokens()))
                .then_with(|| a.model.cmp(&b.model))
        });
        summary
    }

    /// The label of one chart period: its day, or its local hour.
    pub fn slot_label(&self, index: usize) -> String {
        let Some(&slot) = self.days.get(index) else {
            return String::new();
        };
        match self.hour_start {
            Some(start) => format_hour(start + slot * 3_600_000),
            None => format_day_short(slot),
        }
    }

    /// A share of the whole window, 0..1.
    pub fn share(&self, metric: Metric, totals: &Totals) -> f64 {
        let whole = metric.of(&self.total);
        if whole == 0 {
            0.0
        } else {
            metric.of(totals) as f64 / whole as f64
        }
    }
}

pub(super) fn micros_to_usd(micros: u64) -> f64 {
    micros as f64 / 1_000_000.0
}

/// `$1,234.50`.
pub(super) fn format_usd(value: f64) -> String {
    let cents = (value * 100.0).round().max(0.0) as u64;
    format!("${}.{:02}", group_digits(cents / 100), cents % 100)
}

/// Three significant figures with a unit suffix (`19.9B`, `76.7M`, `804K`).
pub(super) fn format_tokens(value: f64) -> String {
    let abs = value.abs();
    for (scale, suffix) in [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if abs >= scale {
            return format!("{}{suffix}", trim(value / scale));
        }
    }
    group_digits(value.round().max(0.0) as u64)
}

pub(super) fn format_percent(share: f64) -> String {
    format!("{:.1}%", share * 100.0)
}

/// A civil day number (days since the Unix epoch) as `Aug 7`.
/// `14:00` in the local time zone (legacy `formatHourShort`).
pub(super) fn format_hour(millis: i64) -> String {
    jiff::Timestamp::from_millisecond(millis)
        .map(|at| {
            at.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%H:00")
                .to_string()
        })
        .unwrap_or_default()
}

/// `1 session`, `3 sessions`.
pub(super) fn format_sessions(count: u64) -> String {
    let noun = if count == 1 { "session" } else { "sessions" };
    format!("{} {noun}", group_digits(count))
}

pub(super) fn format_day_short(day: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    day.checked_mul(86_400)
        .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
        .map(|timestamp| {
            let date = timestamp.to_zoned(jiff::tz::TimeZone::UTC).date();
            format!(
                "{} {}",
                MONTHS[usize::from(date.month().unsigned_abs()) - 1],
                date.day()
            )
        })
        .unwrap_or_else(|| format!("Day {day}"))
}

fn trim(value: f64) -> String {
    let abs = value.abs();
    let digits = if abs >= 100.0 {
        0
    } else if abs >= 10.0 {
        1
    } else {
        2
    };
    let text = format!("{value:.digits$}");
    if text.contains('.') {
        let text = text.trim_end_matches('0');
        text.trim_end_matches('.').to_owned()
    } else {
        text
    }
}

fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// A scale whose maximum is a 1/2/5 x 10^n step at or above the peak
/// (rounding down would clip the tallest period).
pub(super) fn nice_scale(peak: f64, count: u32) -> (f64, Vec<f64>) {
    if peak <= 0.0 || !peak.is_finite() {
        return (0.0, vec![0.0]);
    }
    let raw = peak / f64::from(count);
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let step = magnitude
        * if normalized > 5.0 {
            10.0
        } else if normalized > 2.0 {
            5.0
        } else if normalized > 1.0 {
            2.0
        } else {
            1.0
        };
    let max = (peak / step).ceil() * step;
    let ticks = (0..)
        .map(|index| f64::from(index) * step)
        .take_while(|value| *value <= max + step * 1e-6)
        .collect();
    (max, ticks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::agent_rpc::{HistoricalUsageCost, LiveUsageModel};

    fn bucket(
        day: i64,
        model: &str,
        input: u64,
        cost: Option<(u64, u64)>,
    ) -> HistoricalUsageBucket {
        HistoricalUsageBucket {
            day,
            hour: None,
            tokens: LiveUsageModel {
                model: model.into(),
                uncached_input: input,
                cache_read: 100,
                cache_write: 10,
                output: 50,
                reasoning: 20,
            },
            cost: cost.map(|(usd_micros, unpriced_records)| HistoricalUsageCost {
                usd_micros,
                unpriced_records,
            }),
        }
    }

    #[test]
    fn summary_totals_agents_days_and_models_in_reading_order() {
        let buckets = [
            (
                AgentProvider::ClaudeCode,
                bucket(10, "opus", 1_000, Some((2_500_000, 0))),
            ),
            (
                AgentProvider::Codex,
                bucket(11, "gpt", 40, Some((500_000, 2))),
            ),
            (AgentProvider::ClaudeCode, bucket(11, "opus", 1_000, None)),
            // Outside the window: ignored.
            (AgentProvider::Codex, bucket(13, "gpt", 40, Some((9, 0)))),
        ];
        let summary = Summary::new(10..13, None, &buckets, &[(AgentProvider::Codex, 2)]);
        assert_eq!(summary.days, vec![10, 11, 12]);
        assert_eq!(summary.agents[0].1.sessions, 2);
        assert_eq!(summary.total.sessions, 2);
        assert_eq!(summary.slot_label(1), "Jan 12");
        // Codex reads before Claude Code, as in the legacy overview.
        let agents: Vec<_> = summary.agents.iter().map(|(agent, _)| *agent).collect();
        assert_eq!(agents, [AgentProvider::Codex, AgentProvider::ClaudeCode]);
        assert_eq!(summary.agents[1].1.tokens(), 2 * (1_000 + 100 + 10 + 50));
        assert_eq!(summary.total.cost_micros, 3_000_000);
        assert_eq!(summary.total.cached_input, 300);
        assert_eq!(summary.total.uncached_input, 2_040 + 30);
        assert_eq!(summary.unpriced_records, 2);
        assert_eq!(summary.unpriced_buckets, 1);
        assert_eq!(summary.daily[0][1].cost_micros, 2_500_000);
        assert_eq!(summary.daily[1][0].cost_micros, 500_000);
        assert_eq!(summary.daily[2], vec![Totals::default(); 2]);
        assert_eq!(summary.models.len(), 2);
        assert_eq!(summary.models[0].model, "opus");
        assert!((summary.share(Metric::Cost, &summary.agents[1].1) - 2.5 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn an_hourly_window_totals_its_hours() {
        let at = |hour| HistoricalUsageBucket {
            hour: Some(hour),
            ..bucket(10, "gpt", 40, Some((1, 0)))
        };
        let buckets = [
            (AgentProvider::Codex, at(0)),
            (AgentProvider::Codex, at(23)),
            // A daily bucket in an hourly window is not placed.
            (AgentProvider::Codex, bucket(10, "gpt", 40, Some((9, 0)))),
        ];
        let summary = Summary::new(10..11, Some(0), &buckets, &[]);
        assert_eq!(summary.days.len(), 24);
        assert_eq!(summary.daily[0][0].cost_micros, 1);
        assert_eq!(summary.daily[23][0].cost_micros, 1);
        assert_eq!(summary.total.cost_micros, 2);
        assert!(summary.slot_label(5).ends_with(":00"));
        assert_eq!(format_sessions(1), "1 session");
        assert_eq!(format_sessions(1_200), "1,200 sessions");
    }

    #[test]
    fn formats_match_the_legacy_overview() {
        assert_eq!(format_usd(1234.5), "$1,234.50");
        assert_eq!(format_usd(0.004), "$0.00");
        assert_eq!(format_tokens(19_940_000_000.0), "19.9B");
        assert_eq!(format_tokens(76_700_000.0), "76.7M");
        assert_eq!(format_tokens(804_000.0), "804K");
        assert_eq!(format_tokens(1_000_000.0), "1M");
        assert_eq!(format_tokens(950.0), "950");
        assert_eq!(format_percent(0.4567), "45.7%");
        // 2026-08-07 is day 20_672.
        assert_eq!(format_day_short(20_672), "Aug 7");
        assert_eq!(nice_scale(0.0, 4), (0.0, vec![0.0]));
        let (max, ticks) = nice_scale(7.3, 4);
        assert_eq!(max, 8.0);
        assert_eq!(ticks, vec![0.0, 2.0, 4.0, 6.0, 8.0]);
    }
}
