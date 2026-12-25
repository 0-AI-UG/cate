//! Public model rates from LiteLLM's table, kept for a day in the workspace's
//! private data (legacy `usage.ts` `loadRates`). Usage stays readable without
//! them: its tokens are then shown without a price.

use super::UsageRate;
use crate::skill_catalog::http::{DownloadError, client, read_body};
use cate_foundation::JsonStore;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    future::Future,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, timeout},
};

const SOURCE: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const FILE_NAME: &str = "agent-usage-rates.json";
const MAX_DOWNLOAD_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Between two attempts when the download fails, and the least age of a table
/// that the person refreshes.
const RETRY: Duration = Duration::from_secs(60);
/// How long a scan waits when there are no rates at all yet. The download
/// goes on without it.
const FIRST_WAIT: Duration = Duration::from_secs(5);

pub(crate) type RateTable = BTreeMap<String, UsageRate>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    format: u32,
    fetched_at_ms: u64,
    /// USD per token: input, cache read, cache write, output.
    rates: BTreeMap<String, [f64; 4]>,
}

impl Saved {
    fn valid(&self) -> bool {
        self.format == 1 && self.rates.values().all(|rate| table_rate(*rate).valid())
    }
}

#[derive(Default)]
struct Attempts {
    read: bool,
    fetched_at_ms: Option<u64>,
    tried: Option<Instant>,
}

pub(crate) struct ModelRates {
    file: PathBuf,
    attempts: Mutex<Attempts>,
    table: watch::Sender<Option<Arc<RateTable>>>,
    /// True once the workspace closed: no download goes on or is saved.
    closed: watch::Sender<bool>,
}

impl ModelRates {
    pub(crate) fn new(directory: &std::path::Path) -> Arc<Self> {
        Arc::new(Self {
            file: directory.join(FILE_NAME),
            attempts: Mutex::default(),
            table: watch::channel(None).0,
            closed: watch::channel(false).0,
        })
    }

    /// End a download under way.
    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
    }

    /// The rates known now, refreshed behind the caller once a day. With
    /// `renew` the person asked for new ones, which are waited for.
    pub(crate) async fn current(self: &Arc<Self>, renew: bool) -> Option<Arc<RateTable>> {
        self.current_with(renew, download).await
    }

    async fn current_with<F>(
        self: &Arc<Self>,
        renew: bool,
        fetch: impl FnOnce() -> F + Send + 'static,
    ) -> Option<Arc<RateTable>>
    where
        F: Future<Output = Result<Vec<u8>, DownloadError>> + Send,
    {
        let mut known = self.table.subscribe();
        let rates = Arc::clone(self);
        let mut closed = self.closed.subscribe();
        let refresh = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = closed.wait_for(|closed| *closed) => {}
                () = rates.refresh(renew, fetch) => {}
            }
        });
        let _ = timeout(FIRST_WAIT, async {
            tokio::select! {
                _ = known.wait_for(Option::is_some), if !renew => {}
                _ = refresh => {}
            }
        })
        .await;
        self.table.borrow().clone()
    }

    async fn refresh<F>(&self, renew: bool, fetch: impl FnOnce() -> F)
    where
        F: Future<Output = Result<Vec<u8>, DownloadError>>,
    {
        let mut attempts = self.attempts.lock().await;
        if !attempts.read {
            attempts.read = true;
            let file = self.file.clone();
            if let Ok(Some(saved)) = tokio::task::spawn_blocking(move || read(&file)).await {
                attempts.fetched_at_ms = Some(saved.fetched_at_ms);
                self.publish(&saved);
            }
        }
        let now = now_ms();
        let max_age = if renew { RETRY } else { TTL };
        let fresh = attempts
            .fetched_at_ms
            .is_some_and(|at| at <= now && u128::from(now - at) < max_age.as_millis());
        let waiting = !renew && attempts.tried.is_some_and(|tried| tried.elapsed() < RETRY);
        if fresh || waiting {
            return;
        }
        attempts.tried = Some(Instant::now());
        let Ok(document) = fetch().await else {
            return;
        };
        let file = self.file.clone();
        let saved = tokio::task::spawn_blocking(move || {
            let rates = parse(&document);
            (!rates.is_empty()).then(|| {
                let saved = Saved {
                    format: 1,
                    fetched_at_ms: now,
                    rates,
                };
                write(&file, &saved);
                saved
            })
        })
        .await;
        if let Ok(Some(saved)) = saved {
            attempts.fetched_at_ms = Some(now);
            self.publish(&saved);
        }
    }

    fn publish(&self, saved: &Saved) {
        let table = saved
            .rates
            .iter()
            .map(|(model, rate)| (model.clone(), table_rate(*rate)))
            .collect();
        self.table.send_replace(Some(Arc::new(table)));
    }
}

async fn download() -> Result<Vec<u8>, DownloadError> {
    let response = client()?
        .get(Url::parse(SOURCE).expect("constant rates address"))
        .send()
        .await
        .map_err(|_| DownloadError::Unavailable)?;
    read_body(response, MAX_DOWNLOAD_BYTES).await
}

fn table_rate([input, cache_read, cache_write, output]: [f64; 4]) -> UsageRate {
    UsageRate {
        input,
        cache_read,
        cache_write,
        output,
    }
}

/// Entries without both an input and an output rate are dropped: half a price
/// would report too little. Without cache rates, cached input costs as input.
fn parse(document: &[u8]) -> BTreeMap<String, [f64; 4]> {
    let Ok(Value::Object(models)) = serde_json::from_slice(document) else {
        return BTreeMap::new();
    };
    models
        .into_iter()
        .filter_map(|(model, entry)| {
            let rate = |field: &str| entry[field].as_f64();
            let input = rate("input_cost_per_token")?;
            let rates = [
                input,
                rate("cache_read_input_token_cost").unwrap_or(input),
                rate("cache_creation_input_token_cost").unwrap_or(input),
                rate("output_cost_per_token")?,
            ];
            table_rate(rates).valid().then_some((model, rates))
        })
        .collect()
}

fn read(file: &std::path::Path) -> Option<Saved> {
    JsonStore::new(file, MAX_FILE_BYTES, Saved::valid)
        .ok()?
        .read_only()
        .ok()?
}

/// A table that cannot be kept is downloaded again by the next runtime.
fn write(file: &std::path::Path, saved: &Saved) {
    if let Ok(mut store) = JsonStore::new(file, MAX_FILE_BYTES, Saved::valid)
        && store.load().is_ok()
    {
        let _ = store.save(saved);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |now| now.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_ends_a_rate_download_under_way() {
        let fixture = TestRun::new().unwrap();
        let rates = ModelRates::new(fixture.root());
        let (held, ended) = tokio::sync::oneshot::channel::<()>();
        let (entered, started) = tokio::sync::oneshot::channel();
        let asking = Arc::clone(&rates);
        let asked = tokio::spawn(async move {
            asking
                .current_with(false, move || async move {
                    let _held = held;
                    let _ = entered.send(());
                    std::future::pending::<Result<Vec<u8>, DownloadError>>().await
                })
                .await
        });
        started.await.unwrap();
        rates.close();
        timeout(Duration::from_secs(3), ended)
            .await
            .expect("the download must end")
            .unwrap_err();
        assert!(asked.await.unwrap().is_none());
    }
    use cate_test_support::TestRun;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn document() -> Vec<u8> {
        json!({
            "openai/gpt-5": {
                "input_cost_per_token": 1e-6, "output_cost_per_token": 8e-6,
                "cache_read_input_token_cost": 1e-7,
            },
            "half-priced": {"input_cost_per_token": 1e-6},
            "negative": {"input_cost_per_token": -1.0, "output_cost_per_token": 1.0},
            "sample": "text",
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn only_fully_priced_models_enter_the_table() {
        let rates = parse(&document());
        assert_eq!(rates.keys().collect::<Vec<_>>(), ["openai/gpt-5"]);
        assert_eq!(rates["openai/gpt-5"], [1e-6, 1e-7, 1e-6, 8e-6]);
        assert!(parse(b"not json").is_empty());
    }

    /// Asks for rates, with `answer` as the download. Returns what is known
    /// and how often the download ran.
    async fn ask(rates: &Arc<ModelRates>, answer: Option<Vec<u8>>) -> (usize, usize) {
        ask_for(rates, false, answer).await
    }

    async fn ask_for(
        rates: &Arc<ModelRates>,
        renew: bool,
        answer: Option<Vec<u8>>,
    ) -> (usize, usize) {
        let downloads = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&downloads);
        let table = rates
            .current_with(renew, move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                answer.ok_or(DownloadError::Unavailable)
            })
            .await;
        // The refresh holds this while it runs.
        drop(rates.attempts.lock().await);
        (
            table.map_or(0, |table| table.len()),
            downloads.load(Ordering::SeqCst),
        )
    }

    #[tokio::test]
    async fn downloaded_rates_serve_a_day_and_the_next_runtime() {
        let run = TestRun::new().unwrap();
        let rates = ModelRates::new(run.root());
        assert_eq!(ask(&rates, Some(document())).await, (1, 1));
        assert_eq!(ask(&rates, Some(document())).await, (1, 0));
        let next = ModelRates::new(run.root());
        assert_eq!(ask(&next, Some(document())).await, (1, 0));
    }

    #[tokio::test]
    async fn an_old_table_serves_while_its_refresh_fails() {
        let run = TestRun::new().unwrap();
        write(
            &run.root().join(FILE_NAME),
            &Saved {
                format: 1,
                fetched_at_ms: 1,
                rates: parse(&document()),
            },
        );
        let rates = ModelRates::new(run.root());
        assert_eq!(ask(&rates, None).await, (1, 1));

        let empty = TestRun::new().unwrap();
        let rates = ModelRates::new(empty.root());
        assert_eq!(ask(&rates, None).await, (0, 1));
        // A failed download waits before the next one.
        assert_eq!(ask(&rates, Some(document())).await, (0, 0));
        // Unless the person asks.
        assert_eq!(ask_for(&rates, true, Some(document())).await, (1, 1));
    }

    #[tokio::test]
    async fn a_requested_refresh_replaces_a_table_older_than_a_minute() {
        let run = TestRun::new().unwrap();
        let age = |ms| {
            let saved = Saved {
                format: 1,
                fetched_at_ms: now_ms() - ms,
                rates: BTreeMap::new(),
            };
            write(&run.root().join(FILE_NAME), &saved);
            ModelRates::new(run.root())
        };
        let recent = age(5_000);
        assert_eq!(ask_for(&recent, true, Some(document())).await, (0, 0));
        let older = age(120_000);
        assert_eq!(ask(&older, Some(document())).await, (0, 0));
        // The answer already has the new prices.
        assert_eq!(ask_for(&older, true, Some(document())).await, (1, 1));
        assert_eq!(ask_for(&older, true, Some(document())).await, (1, 0));
    }

    #[tokio::test]
    #[ignore = "downloads the public rate table"]
    async fn the_public_table_prices_current_models() {
        let run = TestRun::new().unwrap();
        let table = ModelRates::new(run.root()).current(false).await.unwrap();
        assert!(table.len() > 500, "{} models", table.len());
        assert!(run.root().join(FILE_NAME).exists());
    }
}
