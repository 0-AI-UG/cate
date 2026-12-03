use crate::{
    DocumentHandle, TerminalSessions, TrustHandle, agent_usage::Bucket,
    workspace::TrustedHistoricalUsage,
};
use cate_foundation::fill_random;
use cate_protocol::{
    RpcError, RpcErrorCode,
    agent_rpc::{
        HistoricalUsageBucket, HistoricalUsageCost, HistoricalUsageReply, HistoricalUsageRequest,
        LiveUsageModel, MAX_HISTORICAL_USAGE_BUCKETS,
    },
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry};

const MAX_BATCHES_PER_REQUEST: usize = 16;
const MAX_BATCHES_PER_SCAN: usize = 4096;
const MAX_RESPONSES_PER_SCAN: usize = 65_536;

/// Totals per day, hour of an hourly window, and model.
type Buckets = BTreeMap<(i64, Option<u8>, String), Bucket>;

pub(super) struct HistoricalUsage {
    document: DocumentHandle,
    terminals: Option<TerminalSessions>,
    active: Option<Scan>,
}

struct Scan {
    token: u64,
    request: HistoricalUsageRequest,
    reader: TrustedHistoricalUsage,
    sessions_left: VecDeque<String>,
    remaining_batches: usize,
    current: Buckets,
    completed: Buckets,
    current_responses: BTreeSet<[u8; 32]>,
    completed_responses: BTreeSet<[u8; 32]>,
    /// Credits in the window, in millionths, of the session being read and
    /// of the sessions read to the end.
    current_credits: u64,
    completed_credits: u64,
    /// The session being read has usage in the window.
    current_counted: bool,
    /// Sessions read to the end with usage in the window.
    sessions: u64,
}

impl HistoricalUsage {
    pub(super) fn new(document: DocumentHandle, terminals: Option<TerminalSessions>) -> Self {
        Self {
            document,
            terminals,
            active: None,
        }
    }

    pub(super) async fn read(
        &mut self,
        trust: &TrustHandle,
        request: HistoricalUsageRequest,
    ) -> Result<HistoricalUsageReply, RpcError> {
        if !request.valid() {
            return Err(error(
                RpcErrorCode::InvalidRequest,
                "invalid historical usage range",
            ));
        }
        if let Some(token) = request.scan {
            if !self.active.as_ref().is_some_and(|scan| {
                scan.token == token
                    && scan.request.provider == request.provider
                    && scan.request.end_day == request.end_day
                    && scan.request.days == request.days
                    && scan.request.boundaries_ms == request.boundaries_ms
            }) {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "historical usage scan changed",
                ));
            }
        } else {
            self.active = None;
        }

        // Take ownership across awaits. Errors or cancellations retire the
        // cursor with its aggregate rather than returning partial totals.
        let mut scan = match self.active.take() {
            Some(scan) => scan,
            None => {
                let reader = trust
                    .open_configured_historical_usage(
                        &self.document,
                        self.terminals.as_ref(),
                        request.provider,
                    )
                    .await?;
                Scan::new(request, reader)?
            }
        };
        if scan.advance().await? {
            scan.reader.verify_scope().await?;
            let sessions = scan.sessions;
            let credit_micros = scan.completed_credits;
            Ok(HistoricalUsageReply::Complete {
                buckets: scan.into_buckets()?,
                sessions,
                credit_micros,
            })
        } else {
            let token = scan.token;
            self.active = Some(scan);
            Ok(HistoricalUsageReply::Progress { scan: token })
        }
    }
}

impl Scan {
    fn new(
        request: HistoricalUsageRequest,
        reader: TrustedHistoricalUsage,
    ) -> Result<Self, RpcError> {
        let mut random = [0; 8];
        fill_random(&mut random)
            .map_err(|_| error(RpcErrorCode::Internal, "historical usage scan unavailable"))?;
        Ok(Self {
            token: u64::from_le_bytes(random).max(1),
            request,
            sessions_left: reader.sessions().map(str::to_owned).collect(),
            reader,
            remaining_batches: MAX_BATCHES_PER_SCAN,
            current: BTreeMap::new(),
            completed: BTreeMap::new(),
            current_responses: BTreeSet::new(),
            completed_responses: BTreeSet::new(),
            current_credits: 0,
            completed_credits: 0,
            current_counted: false,
            sessions: 0,
        })
    }

    async fn advance(&mut self) -> Result<bool, RpcError> {
        for _ in 0..MAX_BATCHES_PER_REQUEST {
            let Some(session) = self.sessions_left.front() else {
                break;
            };
            self.remaining_batches = self.remaining_batches.checked_sub(1).ok_or_else(|| {
                error(
                    RpcErrorCode::ResourceExhausted,
                    "historical usage scan exceeds its bound",
                )
            })?;
            let batch = self.reader.read(session).await?;
            if batch.restarted {
                self.current.clear();
                self.current_responses.clear();
                self.current_credits = 0;
                self.current_counted = false;
            }
            for (timestamp_ms, micros) in batch.credits {
                if self.request.day_at(timestamp_ms).is_none() {
                    continue;
                }
                self.current_credits = self
                    .current_credits
                    .checked_add(micros)
                    .ok_or_else(overflow)?;
                self.current_counted = true;
            }
            for record in batch.records {
                let Some(day) = self
                    .request
                    .day_at(record.timestamp_ms)
                    .filter(|_| record.provider == self.request.provider)
                else {
                    continue;
                };
                if let Some(id) = &record.response_id
                    && !self.admit_response(Sha256::digest(id.as_bytes()).into())?
                {
                    continue;
                }
                let hour = self.request.hour_at(record.timestamp_ms);
                bucket_for(&mut self.current, (day, hour, record.model.clone()))?
                    .add(self.reader.prices(), &record)
                    .map_err(|_| overflow())?;
                self.current_counted = true;
            }
            if !batch.more {
                for (key, totals) in std::mem::take(&mut self.current) {
                    bucket_for(&mut self.completed, key)?
                        .merge(totals)
                        .map_err(|_| overflow())?;
                }
                self.completed_responses
                    .extend(std::mem::take(&mut self.current_responses));
                self.completed_credits = self
                    .completed_credits
                    .checked_add(std::mem::take(&mut self.current_credits))
                    .ok_or_else(overflow)?;
                if std::mem::take(&mut self.current_counted) {
                    self.sessions += 1;
                }
                self.sessions_left.pop_front();
            }
        }
        Ok(self.sessions_left.is_empty())
    }

    fn admit_response(&mut self, id: [u8; 32]) -> Result<bool, RpcError> {
        if self.completed_responses.contains(&id) || self.current_responses.contains(&id) {
            return Ok(false);
        }
        if self.completed_responses.len() + self.current_responses.len() >= MAX_RESPONSES_PER_SCAN {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "historical usage response deduplication exceeds its bound",
            ));
        }
        Ok(self.current_responses.insert(id))
    }

    fn into_buckets(self) -> Result<Vec<HistoricalUsageBucket>, RpcError> {
        self.completed
            .into_iter()
            .map(|((day, hour, model), totals)| {
                let cost = if totals.records == totals.unpriced_records {
                    None
                } else {
                    let micros = (totals.cost_usd * 1_000_000.0).round();
                    if !(0.0..u64::MAX as f64).contains(&micros) {
                        return Err(overflow());
                    }
                    Some(HistoricalUsageCost {
                        usd_micros: micros as u64,
                        unpriced_records: totals.unpriced_records as u64,
                    })
                };
                Ok(HistoricalUsageBucket {
                    day,
                    hour,
                    tokens: LiveUsageModel {
                        model,
                        uncached_input: totals.tokens.uncached_input,
                        cache_read: totals.tokens.cache_read,
                        cache_write: totals.tokens.cache_write,
                        output: totals.tokens.output,
                        reasoning: totals.tokens.reasoning,
                    },
                    cost,
                })
            })
            .collect()
    }
}

fn bucket_for(
    buckets: &mut Buckets,
    key: (i64, Option<u8>, String),
) -> Result<&mut Bucket, RpcError> {
    let at_capacity = buckets.len() >= MAX_HISTORICAL_USAGE_BUCKETS;
    match buckets.entry(key) {
        Entry::Occupied(entry) => Ok(entry.into_mut()),
        Entry::Vacant(entry) if !at_capacity => Ok(entry.insert(Bucket::default())),
        Entry::Vacant(_) => Err(error(
            RpcErrorCode::ResourceExhausted,
            "historical usage has too many day and model totals",
        )),
    }
}

fn overflow() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "historical usage totals exceed their bounds",
    )
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{UsageAggregationError, UsageTokens};

    #[test]
    fn historical_usage_rejects_bucket_limit_and_counter_overflow() {
        let mut buckets = BTreeMap::new();
        let full_count = UsageTokens {
            uncached_input: u64::MAX,
            ..UsageTokens::default()
        };
        for index in 0..MAX_HISTORICAL_USAGE_BUCKETS {
            bucket_for(&mut buckets, (1, None, index.to_string()))
                .unwrap()
                .tokens = full_count;
        }
        assert!(matches!(
            bucket_for(&mut buckets, (1, None, "overflow".into())),
            Err(error) if error.code == RpcErrorCode::ResourceExhausted
        ));
        let key = (1, None, "0".into());
        let total = bucket_for(&mut buckets, key.clone()).unwrap();
        total.merge(Bucket::default()).unwrap();
        let mut additional = Bucket::default();
        additional.tokens = full_count;
        assert_eq!(
            total.merge(additional),
            Err(UsageAggregationError::Overflow)
        );
        assert_eq!(buckets[&key].tokens, full_count);
        assert_eq!(buckets.len(), MAX_HISTORICAL_USAGE_BUCKETS);
    }
}
