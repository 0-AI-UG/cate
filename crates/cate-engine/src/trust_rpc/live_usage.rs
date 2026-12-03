use crate::{TrustHandle, UsageScanBatch, UsageTokens, agent_usage::LiveUsageScan};
use cate_protocol::{
    RpcError, RpcErrorCode,
    agent_rpc::{LiveUsageModel, LiveUsageSnapshot, MAX_LIVE_USAGE_MODELS},
    external_api::TerminalResource,
};
use std::collections::BTreeMap;

// The scanner reads at most 1 MiB of new transcript bytes per increment.
const MAX_BATCHES_PER_REQUEST: usize = 16;

/// One connection's current terminal and its accepted usage increments.
#[derive(Default)]
pub(super) struct LiveUsage {
    cursor: LiveUsageScan,
    generation: u64,
    models: BTreeMap<String, UsageTokens>,
}

impl LiveUsage {
    pub(super) async fn read(
        &mut self,
        handle: &TrustHandle,
        target: TerminalResource,
    ) -> Result<LiveUsageSnapshot, RpcError> {
        for _ in 0..MAX_BATCHES_PER_REQUEST {
            let (batch, cursor) = handle
                .scan_live_usage(target.clone(), self.cursor.clone())
                .await?;
            let more = batch.more;
            self.accept(cursor, batch)?;
            if !more {
                return Ok(self.snapshot());
            }
        }
        Err(exhausted("usage scan is incomplete; retry to continue"))
    }

    fn accept(&mut self, cursor: LiveUsageScan, batch: UsageScanBatch) -> Result<(), RpcError> {
        let mut models = if batch.restarted {
            BTreeMap::new()
        } else {
            self.models.clone()
        };
        for record in batch.records {
            if models.len() >= MAX_LIVE_USAGE_MODELS && !models.contains_key(&record.model) {
                return Err(exhausted("too many models in the live usage transcript"));
            }
            let tokens = models.entry(record.model).or_default();
            *tokens = tokens
                .checked_add(record.tokens)
                .ok_or_else(|| exhausted("live usage token count exceeds its bound"))?;
        }
        self.models = models;
        self.cursor = cursor;
        self.generation = batch.generation;
        Ok(())
    }

    fn snapshot(&self) -> LiveUsageSnapshot {
        let models = self
            .models
            .iter()
            .map(|(model, tokens)| LiveUsageModel {
                model: model.clone(),
                uncached_input: tokens.uncached_input,
                cache_read: tokens.cache_read,
                cache_write: tokens.cache_write,
                output: tokens.output,
                reasoning: tokens.reasoning,
            })
            .collect();
        LiveUsageSnapshot {
            generation: self.generation,
            models,
        }
    }
}

fn exhausted(message: &str) -> RpcError {
    RpcError {
        code: RpcErrorCode::ResourceExhausted,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UsageRecord;

    fn record(model: String, uncached_input: u64) -> UsageRecord {
        UsageRecord {
            provider: cate_model::AgentProvider::Codex,
            session: "fixture".into(),
            model,
            timestamp_ms: 0,
            response_id: None,
            tokens: UsageTokens {
                uncached_input,
                ..UsageTokens::default()
            },
            reported_cost_usd: None,
        }
    }

    fn batch(generation: u64, restarted: bool, records: Vec<UsageRecord>) -> UsageScanBatch {
        UsageScanBatch {
            generation,
            restarted,
            more: false,
            records,
        }
    }

    #[test]
    fn live_usage_model_bound_preserves_previous_totals_and_accepts_restart() {
        let mut usage = LiveUsage::default();
        usage
            .accept(
                LiveUsageScan::default(),
                batch(
                    1,
                    true,
                    (0..MAX_LIVE_USAGE_MODELS)
                        .rev()
                        .map(|index| record(format!("model-{index:02}"), 1))
                        .collect(),
                ),
            )
            .unwrap();
        let previous = usage.snapshot();
        assert!(previous.valid());
        assert_eq!(previous.models.len(), MAX_LIVE_USAGE_MODELS);
        let error = usage
            .accept(
                LiveUsageScan::default(),
                batch(
                    1,
                    false,
                    vec![record("model-00".into(), 2), record("new".into(), 3)],
                ),
            )
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::ResourceExhausted);
        assert_eq!(usage.snapshot().models, previous.models);
        assert_eq!(usage.snapshot().generation, 1);
        usage
            .accept(
                LiveUsageScan::default(),
                batch(2, true, vec![record("new".into(), 3)]),
            )
            .unwrap();
        let restarted = usage.snapshot();
        assert!(restarted.valid());
        assert_eq!(restarted.generation, 2);
        assert_eq!(restarted.models.len(), 1);
        assert_eq!(restarted.models[0].model, "new");
        assert_eq!(restarted.models[0].uncached_input, 3);
    }

    #[test]
    fn live_usage_token_overflow_rejects_the_entire_batch() {
        let mut usage = LiveUsage::default();
        usage
            .accept(
                LiveUsageScan::default(),
                batch(1, true, vec![record("gpt-5".into(), u64::MAX)]),
            )
            .unwrap();
        let previous = usage.snapshot();
        let error = usage
            .accept(
                LiveUsageScan::default(),
                batch(
                    1,
                    false,
                    vec![record("earlier".into(), 2), record("gpt-5".into(), 1)],
                ),
            )
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::ResourceExhausted);
        assert_eq!(usage.snapshot().models, previous.models);
    }
}
