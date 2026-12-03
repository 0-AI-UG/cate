use super::{UsagePrices, UsageRate};
use cate_foundation::{JsonStore, StoreError};
use cate_protocol::{
    RpcError, RpcErrorCode,
    agent_rpc::{UsagePriceChange, UsagePriceRate, UsagePriceSettings, valid_usage_price_model},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const FILE_NAME: &str = "agent-usage-prices.json";
const MAX_FILE_BYTES: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PriceFile {
    format: u32,
    #[serde(default)]
    known: BTreeMap<String, UsagePriceRate>,
    /// Catalog `usagePriceOverrides`.
    #[serde(default, rename = "usagePriceOverrides")]
    overrides: BTreeMap<String, UsagePriceRate>,
}

impl Default for PriceFile {
    fn default() -> Self {
        Self {
            format: 1,
            known: BTreeMap::new(),
            overrides: BTreeMap::new(),
        }
    }
}

impl PriceFile {
    fn valid(&self) -> bool {
        self.format == 1
            && self
                .known
                .iter()
                .chain(&self.overrides)
                .all(|(model, rate)| valid_usage_price_model(model) && rate.valid())
    }

    fn snapshot(&self) -> Result<UsagePriceSettings, RpcError> {
        let json = serde_json::to_vec(self).map_err(|_| storage_error())?;
        // Sorted file iteration selects the same winning value for trimmed
        // aliases as the pricing lookup.
        Ok(UsagePriceSettings {
            revision: Sha256::digest(json).into(),
            overrides: self
                .overrides
                .iter()
                .map(|(model, rate)| (model.trim().to_owned(), *rate))
                .collect(),
        })
    }
}

fn open(directory: &Path) -> Result<JsonStore<PriceFile>, StoreError> {
    JsonStore::new(&directory.join(FILE_NAME), MAX_FILE_BYTES, PriceFile::valid)
}

impl UsagePrices {
    pub(crate) fn load_workspace(directory: &Path) -> Result<Self, StoreError> {
        let rates = |entries: BTreeMap<String, UsagePriceRate>| {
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
        };
        let file = open(directory)?.read_only()?.unwrap_or_default();
        Ok(Self::new(rates(file.known), rates(file.overrides)))
    }
}

pub(crate) fn settings(directory: &Path) -> Result<UsagePriceSettings, RpcError> {
    open(directory)
        .and_then(|store| store.read_only())
        .map_err(read_error)?
        .unwrap_or_default()
        .snapshot()
}

pub(crate) fn set(
    directory: &Path,
    change: UsagePriceChange,
) -> Result<UsagePriceSettings, RpcError> {
    if !change.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid usage price override",
        ));
    }
    let mut store = open(directory).map_err(read_error)?;
    let mut file = store.load_strict().map_err(read_error)?.unwrap_or_default();
    let current = file.snapshot()?;
    if current.revision != change.expected {
        return Err(conflict());
    }
    if current.overrides.get(&change.model) == change.rate.as_ref() {
        return Ok(current);
    }
    // Remove older spellings of this ID so an edited or removed override
    // cannot reveal an earlier whitespace alias of the same price.
    file.overrides
        .retain(|model, _| model.trim() != change.model);
    if let Some(rate) = change.rate {
        file.overrides.insert(change.model, rate);
    }
    let updated = file.snapshot()?;
    store.save(&file).map_err(|cause| match cause {
        StoreError::Conflict => conflict(),
        StoreError::TooLarge => error(
            RpcErrorCode::ResourceExhausted,
            "workspace usage prices exceed the storage limit",
        ),
        _ => storage_error(),
    })?;
    Ok(updated)
}

fn read_error(cause: StoreError) -> RpcError {
    let invalid = || {
        error(
            RpcErrorCode::InvalidRequest,
            "invalid workspace usage price file",
        )
    };
    match cause {
        StoreError::Conflict => conflict(),
        StoreError::InvalidValue | StoreError::TooLarge => invalid(),
        StoreError::Io(cause) if cause.kind() == std::io::ErrorKind::InvalidData => invalid(),
        _ => storage_error(),
    }
}

fn conflict() -> RpcError {
    error(RpcErrorCode::Conflict, "workspace usage prices changed")
}

fn storage_error() -> RpcError {
    error(RpcErrorCode::Internal, "workspace usage prices unavailable")
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}
