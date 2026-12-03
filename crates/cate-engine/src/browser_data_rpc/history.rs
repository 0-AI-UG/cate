use super::{
    BrowserData, BrowserDataService, DISK_CHECK, encode_poll, failure, load_browser_store,
    now_millis, poll_latest, publish_latest, rpc_error, save_browser_change,
};
use crate::RuntimeEndpoint;
use cate_foundation::{JsonStore, StoreError, sha256_hex};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    browser_data_rpc::{BrowserPage, valid_browser_data_cursor},
    browser_history_rpc::{self as rpc, HistoryEntry, HistoryPage, HistoryQuery},
};
use cate_transport::RpcRequest;
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::BTreeSet, io, path::PathBuf};
use tokio::time::{Duration, Instant, timeout};

const MAX_ENTRIES: usize = 2000;
const RETAINED_BYTES: usize = 512 * 1024;
// Each source byte uses at most six JSON bytes. Entry weight includes fields,
// indentation and both numbers so retained entries always fit during save.
const MAX_STORE_BYTES: usize = RETAINED_BYTES * 6;
const ENTRY_OVERHEAD: usize = 128;
const WORKER_WAIT: Duration = Duration::from_millis(250);

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredHistory {
    entries: Vec<HistoryEntry>,
}

impl StoredHistory {
    fn cursor(&self) -> io::Result<String> {
        serde_json::to_vec(&self.entries)
            .map(|bytes| sha256_hex(&bytes))
            .map_err(io::Error::other)
    }
    fn valid(&self) -> bool {
        let mut urls = BTreeSet::new();
        self.entries.len() <= MAX_ENTRIES
            && self
                .entries
                .iter()
                .all(|entry| entry.valid() && urls.insert(entry.url.as_str()))
            && self.entries.iter().map(entry_weight).sum::<usize>() <= RETAINED_BYTES
    }

    fn query(mut self, query: HistoryQuery) -> Vec<HistoryEntry> {
        let filter = query.query.trim().to_lowercase();
        self.entries
            .sort_by_key(|entry| Reverse(entry.last_visited));
        self.entries
            .into_iter()
            .filter(|entry| {
                filter.is_empty()
                    || entry.url.to_lowercase().contains(&filter)
                    || entry.title.to_lowercase().contains(&filter)
            })
            .take(usize::from(query.limit))
            .collect()
    }

    fn record(&mut self, page: BrowserPage, now: u64) {
        self.entries
            .sort_by_key(|entry| Reverse(entry.last_visited));
        let observed = self
            .entries
            .first()
            .map_or(now, |entry| now.max(entry.last_visited));
        let previous = self
            .entries
            .iter()
            .position(|entry| entry.url == page.url)
            .map(|index| self.entries.remove(index));
        let visit_count = previous
            .as_ref()
            .map_or(1, |entry| entry.visit_count.saturating_add(1));
        let title = match previous {
            Some(entry) if page.title.is_empty() => entry.title,
            _ => page.title,
        };
        self.entries.insert(
            0,
            HistoryEntry {
                url: page.url,
                title,
                last_visited: observed,
                visit_count,
            },
        );
        let mut bytes = 0;
        let keep = self
            .entries
            .iter()
            .take(MAX_ENTRIES)
            .take_while(|entry| {
                bytes += entry_weight(entry);
                bytes <= RETAINED_BYTES
            })
            .count();
        self.entries.truncate(keep);
    }
}

fn entry_weight(entry: &HistoryEntry) -> usize {
    entry.url.len() + entry.title.len() + ENTRY_OVERHEAD
}

impl BrowserData {
    async fn refresh_history(&self) -> Result<(), tokio::task::JoinError> {
        let Ok(mut worker) = self.worker.clone().try_lock_owned() else {
            return Ok(());
        };
        if worker
            .history
            .is_some_and(|last| last.elapsed() < DISK_CHECK)
        {
            return Ok(());
        }
        let endpoint = self.endpoint.clone();
        let updates = self.history_updates.clone();
        tokio::task::spawn_blocking(move || {
            let latest = load_history(&endpoint)
                .and_then(|(_, _, state)| state.cursor().map_err(Into::into))
                .map_err(history_error);
            publish_latest(&updates, latest);
            worker.history = Some(Instant::now());
        })
        .await
    }
}

impl BrowserDataService {
    pub(crate) async fn history(&self, request: RpcRequest) -> Reply {
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        let call = match call {
            rpc::Call::RecordDrivenVisit(visit) if !visit.valid() => {
                return failure(RpcErrorCode::InvalidRequest, "invalid driven browser visit");
            }
            rpc::Call::RecordDrivenVisit(visit) => match self.driven_page(&visit.lease).await {
                Ok(tab) => rpc::Call::RecordVisit(BrowserPage {
                    url: tab.url,
                    title: visit.title,
                }),
                Err(error) => return Reply::Error(error),
            },
            other => other,
        };
        let valid = match &call {
            rpc::Call::QueryHistory(query) => query.valid(),
            rpc::Call::RecordVisit(page) => page.valid(),
            rpc::Call::RemoveHistoryEntry(url) => url.valid(),
            rpc::Call::ClearHistory(()) => true,
            rpc::Call::RecordDrivenVisit(_) => unreachable!("visit already authorized"),
            rpc::Call::PollHistory(poll) => {
                if !valid_browser_data_cursor(&poll.after) {
                    return failure(RpcErrorCode::InvalidRequest, "invalid history cursor");
                }
                let Ok(_poll) = self.history_polling.try_lock() else {
                    return failure(RpcErrorCode::Conflict, "another history poll is pending");
                };
                return match poll_latest(
                    self.data.history_updates.subscribe(),
                    || self.data.refresh_history(),
                    |cursor| *cursor != poll.after,
                )
                .await
                {
                    Ok(cursor) => encode_poll(cursor),
                    Err(error) => Reply::Error(error),
                };
            }
        };
        if !valid {
            return failure(
                RpcErrorCode::InvalidRequest,
                "invalid browser history request",
            );
        }
        let Ok(mut worker) = timeout(WORKER_WAIT, self.data.worker.clone().lock_owned()).await
        else {
            return failure(RpcErrorCode::ResourceExhausted, "browser data worker busy");
        };
        let endpoint = self.data.endpoint.clone();
        let updates = self.data.history_updates.clone();
        match tokio::task::spawn_blocking(move || {
            let (reply, cursor) = history(&endpoint, call)?;
            publish_latest(&updates, Ok(cursor));
            worker.history = Some(Instant::now());
            Ok(reply)
        })
        .await
        {
            Ok(Ok(reply)) => reply,
            Ok(Err(error)) => Reply::Error(history_error(error)),
            Err(_) => failure(RpcErrorCode::Internal, "browser history storage failed"),
        }
    }
}

fn load_history(
    endpoint: &RuntimeEndpoint,
) -> Result<(PathBuf, JsonStore<StoredHistory>, StoredHistory), StoreError> {
    load_browser_store(
        endpoint,
        "history.json",
        MAX_STORE_BYTES,
        StoredHistory::valid,
    )
}

fn history(endpoint: &RuntimeEndpoint, call: rpc::Call) -> Result<(Reply, String), StoreError> {
    let (directory, store, mut state) = load_history(endpoint)?;
    let changed = match call {
        rpc::Call::QueryHistory(query) => {
            let cursor = state.cursor()?;
            let page = HistoryPage {
                cursor: cursor.clone(),
                entries: state.query(query),
            };
            return Ok((
                rpc::QueryHistory::reply(&page).map_err(io::Error::other)?,
                cursor,
            ));
        }
        rpc::Call::RecordVisit(page) => {
            state.record(page, now_millis()?);
            true
        }
        rpc::Call::RemoveHistoryEntry(target) => {
            let before = state.entries.len();
            state.entries.retain(|entry| entry.url != target.url);
            before != state.entries.len()
        }
        rpc::Call::ClearHistory(()) => {
            let changed = !state.entries.is_empty();
            state.entries.clear();
            changed
        }
        rpc::Call::PollHistory(_) | rpc::Call::RecordDrivenVisit(_) => {
            unreachable!("history call handled before storage")
        }
    };
    let cursor = state.cursor()?;
    save_browser_change(endpoint, directory, store, &state, changed)?;
    Ok((Reply::Ok(serde_json::Value::Null), cursor))
}

fn history_error(error: StoreError) -> RpcError {
    let (code, message) = match error {
        StoreError::Conflict => (
            RpcErrorCode::Conflict,
            "browser history changed during update",
        ),
        StoreError::TooLarge => (
            RpcErrorCode::ResourceExhausted,
            "browser history storage limit",
        ),
        _ => (RpcErrorCode::Internal, "browser history storage failed"),
    };
    rpc_error(code, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_visit_evicts_oldest_entries_at_both_retention_limits() {
        let title_bytes = 1024;
        let entry_bytes = "https://example.test/0000".len() + title_bytes + ENTRY_OVERHEAD;
        for (count, title_len) in [
            (MAX_ENTRIES, 0),
            (RETAINED_BYTES / entry_bytes, title_bytes),
        ] {
            let mut state = StoredHistory {
                entries: (0..count)
                    .map(|index| HistoryEntry {
                        url: format!("https://example.test/{index:04}"),
                        title: "\0".repeat(title_len),
                        last_visited: index as u64,
                        visit_count: 1,
                    })
                    .collect(),
            };
            assert!(state.valid());
            state.record(
                BrowserPage {
                    url: "https://example.test/new!".into(),
                    title: "\0".repeat(title_len),
                },
                0,
            );
            assert!(state.valid());
            assert_eq!(state.entries[0].url, "https://example.test/new!");
            assert!(
                !state
                    .entries
                    .iter()
                    .any(|entry| entry.url == "https://example.test/0000")
            );
        }
    }
}
