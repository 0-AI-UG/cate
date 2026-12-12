//! Workspace usage prices: the downloaded model rates, those of
//! `agent-usage-prices.json` over them, and the person's `usagePriceOverrides` workspace setting.

use super::{RateTable, UsagePrices, UsageRate};
use cate_foundation::{JsonStore, StoreError};
use cate_protocol::agent_rpc::{UsagePriceRate, valid_usage_price_model};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

const FILE_NAME: &str = "agent-usage-prices.json";
const MAX_FILE_BYTES: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PriceFile {
    format: u32,
    #[serde(default)]
    known: BTreeMap<String, UsagePriceRate>,
}

impl Default for PriceFile {
    fn default() -> Self {
        Self {
            format: 1,
            known: BTreeMap::new(),
        }
    }
}

impl PriceFile {
    fn valid(&self) -> bool {
        self.format == 1
            && self
                .known
                .iter()
                .all(|(model, rate)| valid_usage_price_model(model) && rate.valid())
    }
}

impl UsagePrices {
    /// The downloaded rates, the known rates of `directory` and the
    /// `usagePriceOverrides` setting, the later ones first. An override entry
    /// that is not a price is skipped.
    pub(crate) fn load_workspace(
        directory: &Path,
        downloaded: Option<&RateTable>,
        overrides: &Value,
    ) -> Result<Self, StoreError> {
        let known = JsonStore::new(&directory.join(FILE_NAME), MAX_FILE_BYTES, PriceFile::valid)?
            .read_only()?
            .unwrap_or_default()
            .known;
        let overrides = overrides
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(model, rate)| {
                let rate = serde_json::from_value::<UsagePriceRate>(rate.clone()).ok()?;
                valid_usage_price_model(model).then(|| (model.clone(), rate))
            })
            .collect();
        let mut all = downloaded.cloned().unwrap_or_default();
        all.extend(rates(known));
        Ok(Self::new(all, rates(overrides)))
    }
}

fn rates(entries: BTreeMap<String, UsagePriceRate>) -> BTreeMap<String, UsageRate> {
    entries
        .into_iter()
        .map(|(name, rate)| {
            (
                name,
                UsageRate {
                    input: rate.input_per_million / 1_000_000.0,
                    output: rate.output_per_million / 1_000_000.0,
                    cache_read: rate
                        .cache_read_per_million
                        .unwrap_or(rate.input_per_million)
                        / 1_000_000.0,
                    cache_write: rate
                        .cache_write_per_million
                        .unwrap_or(rate.input_per_million)
                        / 1_000_000.0,
                },
            )
        })
        .collect()
}
