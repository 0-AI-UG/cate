use super::{
    FileService, Halt, STREAM_DEADLINE, Search, SearchMatch, SearchMode, TrustCursor,
    check_search_running, error, output, resource_error, scan_matches, trusted_cursor,
};
use cate_protocol::{
    MAX_CONTROL_BYTES, Reply, RpcErrorCode,
    file_rpc::{
        self as rpc,
        search::{Batch, Cancel, MAX_SEARCH_BATCH_MATCHES, MAX_STREAMED_MATCHES, Poll, Start},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

const POLL_WAIT: Duration = Duration::from_millis(250);
/// How long a later batch gathers matches, so that many matches make few
/// batches.
const GATHER_WAIT: Duration = Duration::from_millis(40);
/// What the matches of one batch may take in its frame.
const MAX_BATCH_BYTES: usize = MAX_CONTROL_BYTES / 2;

/// Closed search IDs fenced exactly; older ones fall below the floor.
const MAX_FENCED_SEARCHES: usize = 2 * rpc::MAX_FILE_VIEWS;

/// Up to `MAX_FILE_VIEWS` searches of one connection run side by side.
#[derive(Default)]
pub(in crate::file_rpc) struct Streams {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    slots: BTreeMap<u64, Arc<Slot>>,
    fenced: BTreeSet<u64>,
    floor: u64,
}

impl State {
    fn repeat(&self, start: &Start, trust: &Option<TrustCursor>) -> Result<bool, Reply> {
        if let Some(slot) = self.slots.get(&start.search) {
            if slot.request == start.request && &slot.trust == trust {
                return Ok(true);
            }
            return Err(error(RpcErrorCode::Gone, "search ID is unavailable"));
        }
        if start.search <= self.floor || self.fenced.contains(&start.search) {
            return Err(error(RpcErrorCode::Gone, "search ID is unavailable"));
        }
        if self.slots.len() >= rpc::MAX_FILE_VIEWS {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "too many active searches",
            ));
        }
        Ok(false)
    }

    /// A retired ID never restarts, even when its start arrives later.
    fn retire(&mut self, search: u64) -> bool {
        self.fenced.insert(search);
        if self.fenced.len() > MAX_FENCED_SEARCHES
            && let Some(oldest) = self.fenced.pop_first()
        {
            self.floor = self.floor.max(oldest);
        }
        let Some(slot) = self.slots.remove(&search) else {
            return false;
        };
        slot.abort(closed());
        true
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        for slot in std::mem::take(&mut state.slots).into_values() {
            slot.abort(closed());
        }
    }
}

impl FileService {
    pub(in crate::file_rpc) async fn search_start(&self, start: Start) -> Reply {
        let Some(bulk) = &self.bulk else {
            return unauthorized();
        };
        if start.search == 0 || !start.request.valid() {
            return error(RpcErrorCode::InvalidRequest, "invalid search start request");
        }
        if let Err(reply) = super::content_matcher(&start.request) {
            return reply;
        }
        let trust = if start.request.mode == SearchMode::Content {
            match trusted_cursor(&self.trust).await {
                Ok(cursor) => Some(cursor),
                Err(reply) => return reply,
            }
        } else {
            None
        };
        let Ok(mut state) = self.searches.state.lock() else {
            return poisoned();
        };
        match state.repeat(&start, &trust) {
            Ok(true) => return output::<rpc::SearchStart>(&start.search),
            Ok(false) => (),
            Err(reply) => return reply,
        }
        let capture = match bulk.publisher().capture() {
            Ok(capture) => capture,
            Err(failure) => return resource_error(failure),
        };
        let search = start.search;
        let slot = Arc::new(Slot::new(start, trust));
        state.slots.insert(search, slot.clone());
        drop(state);

        let worker = slot.clone();
        let owner = self.owner.clone();
        let trust = self.trust.clone();
        tokio::spawn(async move {
            let result = capture
                .work(move || {
                    scan_matches(
                        owner.search_directory(),
                        &worker.request,
                        STREAM_DEADLINE,
                        || check_search_running(&worker.stopped, &trust, worker.trust.as_ref()),
                        |row| worker.found(row),
                    )
                })
                .await;
            match result {
                Ok(result) => slot.finish(result.map_err(Halt::reply)),
                Err(failure) => slot.finish(Err(resource_error(failure))),
            }
        });
        output::<rpc::SearchStart>(&search)
    }

    pub(in crate::file_rpc) async fn search_poll(&self, request: Poll) -> Reply {
        if self.bulk.is_none() {
            return unauthorized();
        }
        if request.search == 0 || request.after > MAX_STREAMED_MATCHES {
            return error(RpcErrorCode::InvalidRequest, "invalid search poll request");
        }
        let slot = {
            let Ok(state) = self.searches.state.lock() else {
                return poisoned();
            };
            let Some(slot) = state.slots.get(&request.search) else {
                return closed();
            };
            slot.clone()
        };
        let batch = slot.poll(request.after).await;
        if let Some(expected) = &slot.trust {
            let reply = match trusted_cursor(&self.trust).await {
                Ok(current) if &current == expected => None,
                Ok(_) => Some(Halt::Revoked.reply()),
                Err(reply) => Some(reply),
            };
            if let Some(reply) = reply {
                if matches!(&reply, Reply::Error(err) if matches!(err.code, RpcErrorCode::Unauthorized | RpcErrorCode::Gone))
                {
                    slot.abort(reply.clone());
                }
                return reply;
            }
        }
        if let Some(failure) = slot.failure() {
            return failure;
        }
        match batch {
            Ok(batch) => output::<rpc::SearchPoll>(&batch),
            Err(reply) => reply,
        }
    }

    pub(in crate::file_rpc) fn search_cancel(&self, cancel: Cancel) -> Reply {
        if self.bulk.is_none() {
            return unauthorized();
        }
        if cancel.search == 0 {
            return error(
                RpcErrorCode::InvalidRequest,
                "invalid search cancellation ID",
            );
        }
        let Ok(mut state) = self.searches.state.lock() else {
            return poisoned();
        };
        output::<rpc::SearchCancel>(&state.retire(cancel.search))
    }
}

struct Slot {
    search: u64,
    request: Search,
    trust: Option<TrustCursor>,
    stopped: AtomicBool,
    progress: watch::Sender<Progress>,
}

#[derive(Default)]
struct Progress {
    matches: Vec<SearchMatch>,
    terminal: Option<Result<bool, Reply>>,
}

impl Slot {
    fn new(start: Start, trust: Option<TrustCursor>) -> Self {
        Self {
            search: start.search,
            request: start.request,
            trust,
            stopped: AtomicBool::new(false),
            progress: watch::channel(Progress::default()).0,
        }
    }

    fn found(&self, row: SearchMatch) {
        self.progress.send_if_modified(|progress| {
            if self.stopped.load(Ordering::Acquire) || progress.terminal.is_some() {
                return false;
            }
            progress.matches.push(row);
            true
        });
    }

    fn finish(&self, result: Result<bool, Reply>) {
        self.progress.send_if_modified(|progress| {
            if progress.terminal.is_some() {
                return false;
            }
            if result.is_err() {
                progress.matches.clear();
            }
            progress.terminal = Some(result);
            true
        });
    }

    fn abort(&self, failure: Reply) {
        self.stopped.store(true, Ordering::Release);
        self.progress.send_modify(|progress| {
            progress.matches.clear();
            progress.terminal = Some(Err(failure));
        });
    }

    fn failure(&self) -> Option<Reply> {
        match &self.progress.borrow().terminal {
            Some(Err(reply)) => Some(reply.clone()),
            _ => None,
        }
    }

    fn batch(&self, after: u16, progress: &Progress) -> Result<Batch, Reply> {
        if let Some(Err(reply)) = &progress.terminal {
            return Err(reply.clone());
        }
        let offset = usize::from(after);
        if offset > progress.matches.len() {
            return Err(error(
                RpcErrorCode::Conflict,
                "search offset exceeds published matches",
            ));
        }
        let mut bytes = 0;
        let fitting = progress.matches[offset..]
            .iter()
            .take(MAX_SEARCH_BATCH_MATCHES)
            .take_while(|row| {
                bytes += serde_json::to_vec(row).map_or(MAX_BATCH_BYTES, |row| row.len() + 1);
                bytes <= MAX_BATCH_BYTES
            })
            .count();
        let end = offset + fitting;
        let done = end == progress.matches.len() && progress.terminal.is_some();
        Ok(Batch {
            search: self.search,
            next: end as u16,
            matches: progress.matches[offset..end].to_vec(),
            done,
            truncated: done && matches!(progress.terminal, Some(Ok(true))),
        })
    }

    async fn poll(&self, after: u16) -> Result<Batch, Reply> {
        let mut receiver = self.progress.subscribe();
        let ready = receiver.wait_for(|progress| {
            progress.terminal.is_some() || usize::from(after) != progress.matches.len()
        });
        // Polling by offset leaves the retained prefix intact even if the
        // waiter is canceled or the response needs to be retried.
        let ready = match tokio::time::timeout(POLL_WAIT, ready).await {
            Ok(result) => result.map(|_| true).map_err(|_| closed())?,
            Err(_) => false,
        };
        if ready && after > 0 {
            let full = usize::from(after) + MAX_SEARCH_BATCH_MATCHES;
            let gathered = receiver
                .wait_for(|progress| progress.terminal.is_some() || progress.matches.len() >= full);
            let _ = tokio::time::timeout(GATHER_WAIT, gathered).await;
        }
        self.batch(after, &receiver.borrow())
    }
}

fn unauthorized() -> Reply {
    error(
        RpcErrorCode::Unauthorized,
        "workspace device admission required",
    )
}

fn closed() -> Reply {
    error(RpcErrorCode::Gone, "search is closed")
}

fn poisoned() -> Reply {
    error(RpcErrorCode::Internal, "search stream state poisoned")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::ConfinedDirectory;
    use cate_protocol::file_rpc::{FileEntryKind, FilePath};
    use cate_test_support::TestRun;
    use std::{fs, path::Path, sync::mpsc::channel, thread};

    fn start(search: u64) -> Start {
        Start {
            search,
            request: Search {
                query: "needle".into(),
                mode: SearchMode::Content,
                case_sensitive: true,
                max_matches: 16,
                scope: None,
                excludes: Vec::new(),
                respect_ignore: true,
                is_regex: false,
                whole_word: false,
                includes: Vec::new(),
            },
        }
    }

    #[test]
    fn streaming_scan_exposes_matches_before_completion_and_keeps_replay_prefix() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().canonicalize().unwrap();
        fs::write(workspace.join("source.txt"), "needle\n".repeat(300)).unwrap();
        let directory = ConfinedDirectory::open(&workspace).unwrap();
        let mut search = start(7);
        search.request.max_matches = MAX_STREAMED_MATCHES;
        let slot = Slot::new(search, None);

        thread::scope(|scope| {
            let (found, rows) = channel();
            let (resume, proceed) = channel();
            let slot = &slot;
            let scanner = scope.spawn(move || {
                let mut first = true;
                let result = scan_matches(
                    &directory,
                    &slot.request,
                    STREAM_DEADLINE,
                    || Ok(()),
                    |row| {
                        slot.found(row);
                        if first {
                            first = false;
                            found.send(()).unwrap();
                            proceed.recv().unwrap();
                        }
                    },
                );
                slot.finish(result.map_err(Halt::reply));
            });
            rows.recv_timeout(Duration::from_secs(5)).unwrap();
            let partial = slot.batch(0, &slot.progress.borrow()).unwrap();
            assert_eq!(partial.next, 1);
            assert_eq!(partial.matches[0].content.as_ref().unwrap().line, 1);
            assert!(!partial.done);
            resume.send(()).unwrap();
            scanner.join().unwrap();

            let replay = slot.batch(0, &slot.progress.borrow()).unwrap();
            assert_eq!(replay.next, MAX_SEARCH_BATCH_MATCHES as u16);
            assert_eq!(replay.matches[0], partial.matches[0]);
            let remaining = slot.batch(replay.next, &slot.progress.borrow()).unwrap();
            assert_eq!(remaining.next, 300);
            assert_eq!(
                remaining
                    .matches
                    .first()
                    .unwrap()
                    .content
                    .as_ref()
                    .unwrap()
                    .line,
                257
            );
            assert!(remaining.done);
            assert!(!remaining.truncated);
        });
    }

    #[test]
    fn a_batch_of_the_largest_matches_fits_its_frame() {
        use cate_protocol::{
            Message,
            file_rpc::search::{ContentMatch, MAX_SEARCH_SNIPPET_BYTES},
        };
        let slot = Slot::new(start(7), None);
        for _ in 0..MAX_SEARCH_BATCH_MATCHES {
            slot.found(SearchMatch {
                path: FilePath::UnixBytes(vec![255; rpc::MAX_FILE_PATH_UNITS]),
                kind: FileEntryKind::File,
                content: Some(ContentMatch {
                    line: u32::MAX,
                    snippet: "\u{1f}".repeat(MAX_SEARCH_SNIPPET_BYTES),
                    snippet_start: u32::MAX,
                    match_start: 0,
                    match_end: 1,
                }),
            });
        }
        slot.finish(Ok(false));
        let batch = slot.batch(0, &slot.progress.borrow()).unwrap();
        assert!(batch.next > 1 && !batch.done);
        let message = Message::Response {
            id: u64::MAX,
            reply: output::<rpc::SearchPoll>(&batch),
        };
        assert!(serde_json::to_vec(&message).unwrap().len() <= MAX_CONTROL_BYTES);
    }

    #[test]
    fn legacy_streaming_search_preserves_unicode_paths_and_exact_match_ranges() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().canonicalize().unwrap();
        let source = "café.ts";
        fs::write(
            workspace.join(source),
            "before\nconst needle = 1\ncafé needle needle\nafter\n",
        )
        .unwrap();
        fs::write(workspace.join("unmatched.ts"), "outside the result\n").unwrap();
        let directory = ConfinedDirectory::open(&workspace).unwrap();
        let slot = Slot::new(start(7), None);
        let result = scan_matches(
            &directory,
            &slot.request,
            STREAM_DEADLINE,
            || Ok(()),
            |row| slot.found(row),
        );
        slot.finish(result.map_err(Halt::reply));

        let batch = slot.batch(0, &slot.progress.borrow()).unwrap();
        // The native directory returns the spelling that it actually stores.
        // Compare its bytes so normalization by a platform cannot be mistaken
        // for dropped bytes in the search result.
        let stored = fs::read_dir(&workspace)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .find(|name| name != "unmatched.ts")
            .unwrap();
        let expected = FilePath::UnixBytes(stored.into_encoded_bytes());
        assert!(batch.done);
        assert!(!batch.truncated);
        assert_eq!(batch.next, 3);
        let ranges = batch
            .matches
            .iter()
            .map(|row| {
                assert_eq!(row.path, expected);
                let hit = row.content.as_ref().unwrap();
                let start = usize::from(hit.match_start);
                let end = usize::from(hit.match_end);
                assert_eq!(&hit.snippet[start..end], "needle");
                (hit.line, hit.snippet_start, start, end)
            })
            .collect::<Vec<_>>();
        assert_eq!(ranges, [(2, 0, 6, 12), (3, 0, 6, 12), (3, 0, 13, 19)]);
    }

    #[test]
    fn capped_search_finishes_with_the_exact_matches_already_found_in_the_file() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().canonicalize().unwrap();
        fs::write(workspace.join("notes.txt"), "prefix needle\nneedle\n").unwrap();
        let directory = ConfinedDirectory::open(&workspace).unwrap();
        let mut search = start(7);
        search.request.max_matches = 1;
        let slot = Slot::new(search, None);
        let result = scan_matches(
            &directory,
            &slot.request,
            STREAM_DEADLINE,
            || Ok(()),
            |row| slot.found(row),
        );
        slot.finish(result.map_err(Halt::reply));

        let batch = slot.batch(0, &slot.progress.borrow()).unwrap();
        assert!(batch.done);
        assert!(batch.truncated);
        assert_eq!(batch.next, 1);
        assert_eq!(batch.matches.len(), 1);
        let hit = &batch.matches[0];
        assert_eq!(hit.path, FilePath::UnixBytes(b"notes.txt".to_vec()));
        let content = hit.content.as_ref().unwrap();
        assert_eq!(
            (content.line, content.match_start, content.match_end),
            (1, 7, 13)
        );
    }

    #[test]
    fn retiring_a_search_discards_cached_rows_and_fences_queued_start() {
        let first = start(2);
        let delayed = start(3);
        let slot = Arc::new(Slot::new(first.clone(), None));
        let mut state = State::default();
        state.slots.insert(first.search, slot.clone());
        assert_eq!(state.repeat(&first, &None), Ok(true));
        slot.found(SearchMatch {
            path: FilePath::Utf8("notes.txt".into()),
            kind: FileEntryKind::File,
            content: None,
        });
        // Retiring another ID fences its queued start and leaves this one.
        assert!(!state.retire(delayed.search));
        assert_eq!(
            state.repeat(&delayed, &None),
            Err(error(RpcErrorCode::Gone, "search ID is unavailable"))
        );
        assert!(!slot.stopped.load(Ordering::Acquire));
        assert_eq!(state.repeat(&start(4), &None), Ok(false));
        assert_eq!(state.repeat(&start(1), &None), Ok(false));
        assert!(state.retire(first.search));
        assert!(slot.stopped.load(Ordering::Acquire));
        slot.finish(Err(Halt::Cancelled.reply()));
        let progress = slot.progress.borrow();
        assert!(progress.matches.is_empty());
        assert_eq!(slot.batch(0, &progress), Err(closed()));
    }

    #[test]
    fn searches_run_side_by_side_up_to_the_view_bound() {
        let mut state = State::default();
        for search in 1..=rpc::MAX_FILE_VIEWS as u64 {
            let start = start(search);
            assert_eq!(state.repeat(&start, &None), Ok(false));
            state.slots.insert(search, Arc::new(Slot::new(start, None)));
        }
        let extra = start(rpc::MAX_FILE_VIEWS as u64 + 1);
        assert!(matches!(
            state.repeat(&extra, &None),
            Err(Reply::Error(ref failure)) if failure.code == RpcErrorCode::ResourceExhausted
        ));
        assert!(state.retire(1));
        assert_eq!(state.repeat(&extra, &None), Ok(false));
    }
}
