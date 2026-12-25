use super::{RepositoryRead, error, unverifiable};
use cate_foundation::{ConfinedDirectory, sha256_hex};
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{
        HistoryCommit, HistoryCursor, HistoryPage, HistoryRequest, MAX_HISTORY_COMMITS,
        MAX_HISTORY_PAGE,
    },
};
use gix::{Commit, ObjectId, Repository, bstr::ByteSlice};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap},
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_SHALLOW_BYTES: usize = 64 * 1024;
pub(super) const MAX_COMMIT_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_COMMIT_BYTES: u64 = 64 * MAX_COMMIT_BYTES;
const MAX_QUEUED_COMMITS: usize = 4096;
const MAX_COMMIT_PARENTS: usize = 64;
const MAX_TITLE_BYTES: usize = 768;
const MAX_AUTHOR_BYTES: usize = 256;

pub(super) fn read(
    root: &Path,
    request: HistoryRequest,
    cancelled: &AtomicBool,
) -> Result<HistoryPage, RpcError> {
    validate(&request, cancelled)?;
    let opened = RepositoryRead::open(root)?;
    read_page(opened.as_ref(), request, cancelled)
}

pub(super) fn read_opened(
    opened: &RepositoryRead<'_>,
    request: HistoryRequest,
    cancelled: &AtomicBool,
) -> Result<HistoryPage, RpcError> {
    validate(&request, cancelled)?;
    read_page(Some(opened), request, cancelled)
}

fn validate(request: &HistoryRequest, cancelled: &AtomicBool) -> Result<(), RpcError> {
    if !(1..=MAX_HISTORY_PAGE).contains(&request.limit)
        || request.cursor.as_ref().is_some_and(|cursor| {
            !(1..MAX_HISTORY_COMMITS).contains(&cursor.offset)
                || ObjectId::from_hex(cursor.head.as_bytes()).is_err()
                || cursor.shallow.len() != 64
                || !cursor.shallow.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git history request",
        ));
    }
    check_cancelled(cancelled)
}

fn read_page(
    opened: Option<&RepositoryRead<'_>>,
    request: HistoryRequest,
    cancelled: &AtomicBool,
) -> Result<HistoryPage, RpcError> {
    let mut page = HistoryPage {
        repository_present: opened.is_some(),
        head: None,
        commits: Vec::new(),
        next: None,
        truncated: false,
    };
    let Some(opened) = opened else {
        return empty(page, &request);
    };
    let repo = &opened.repo;
    let Some(first) = head(repo)? else {
        opened.verify()?;
        return empty(page, &request);
    };
    let head_hash = first.to_string();
    let boundary = read_shallow(opened)?;
    let shallow_hash = sha256_hex(&boundary);
    let offset = if let Some(cursor) = request.cursor {
        if cursor.head != head_hash || cursor.shallow != shallow_hash {
            return Err(stale_page());
        }
        cursor.offset
    } else {
        0
    };
    let hashes = shallow_commits(repo, &boundary)?;

    let mut walk = Walk {
        repo,
        pending: BinaryHeap::new(),
        seen: BTreeSet::new(),
        remaining_bytes: MAX_TOTAL_COMMIT_BYTES,
    };
    walk.enqueue(first)?;
    let range_end = (offset + request.limit).min(MAX_HISTORY_COMMITS);
    for index in 0..range_end {
        check_cancelled(cancelled)?;
        let Some((_, _, id)) = walk.pending.pop() else {
            if index < offset {
                return Err(stale_page());
            }
            break;
        };
        let commit = walk.load(id)?;
        let parents: Vec<_> = commit.parent_ids().take(MAX_COMMIT_PARENTS + 1).collect();
        if parents.len() > MAX_COMMIT_PARENTS {
            return Err(history_limit());
        }
        let shallow = hashes.contains(&id);
        if !shallow {
            for parent in &parents {
                check_cancelled(cancelled)?;
                walk.enqueue(parent.detach())?;
            }
        }
        if index >= offset {
            let title = commit.message().map_err(|_| unverifiable())?.summary();
            let author = commit.author().map_err(|_| unverifiable())?;
            let time = author.time().map_err(|_| unverifiable())?;
            page.commits.push(HistoryCommit {
                hash: id.to_string(),
                parents: parents.iter().map(ToString::to_string).collect(),
                title: display_text(title.as_ref(), MAX_TITLE_BYTES),
                author_name: display_text(author.name.as_ref(), MAX_AUTHOR_BYTES),
                author_email: display_text(author.email.as_ref(), MAX_AUTHOR_BYTES),
                author_seconds: time.seconds,
                author_offset_seconds: time.offset,
                shallow,
            });
        }
    }
    opened.verify()?;
    check_cancelled(cancelled)?;
    if head(repo)? != Some(first) || read_shallow(opened)? != boundary {
        return Err(stale_page());
    }
    if !walk.pending.is_empty() {
        if range_end == MAX_HISTORY_COMMITS {
            page.truncated = true;
        } else {
            page.next = Some(HistoryCursor {
                head: head_hash.clone(),
                shallow: shallow_hash,
                offset: range_end,
            });
        }
    }
    page.head = Some(head_hash);
    Ok(page)
}

fn head(repo: &Repository) -> Result<Option<ObjectId>, RpcError> {
    let mut head = repo.head().map_err(|_| unverifiable())?;
    if head.is_unborn() {
        return Ok(None);
    }
    let commit = head.peel_to_commit().map_err(|_| unverifiable())?;
    Ok(Some(commit.id))
}

fn empty(page: HistoryPage, request: &HistoryRequest) -> Result<HistoryPage, RpcError> {
    if request.cursor.is_some() {
        Err(stale_page())
    } else {
        Ok(page)
    }
}

pub(super) fn read_shallow(opened: &RepositoryRead<'_>) -> Result<Vec<u8>, RpcError> {
    let directory = ConfinedDirectory::open(&opened.layout.common).map_err(|_| unverifiable())?;
    match directory.read_unaliased(Path::new("shallow"), MAX_SHALLOW_BYTES) {
        Ok(bytes) => Ok(bytes),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) if err.kind() == io::ErrorKind::InvalidData => Err(history_limit()),
        Err(_) => Err(unverifiable()),
    }
}

pub(super) fn shallow_commits(
    repo: &Repository,
    boundary: &[u8],
) -> Result<BTreeSet<ObjectId>, RpcError> {
    boundary
        .lines()
        .map(|line| {
            ObjectId::from_hex(line)
                .ok()
                .filter(|id| id.kind() == repo.object_hash())
                .ok_or_else(unverifiable)
        })
        .collect()
}

struct Walk<'repo> {
    repo: &'repo Repository,
    pending: BinaryHeap<(i64, Reverse<usize>, ObjectId)>,
    seen: BTreeSet<ObjectId>,
    remaining_bytes: u64,
}

impl<'repo> Walk<'repo> {
    fn enqueue(&mut self, id: ObjectId) -> Result<(), RpcError> {
        if !self.seen.insert(id) {
            return Ok(());
        }
        if self.seen.len() > MAX_QUEUED_COMMITS {
            return Err(history_limit());
        }
        let time = self.load(id)?.time().map_err(|_| unverifiable())?;
        self.pending
            .push((time.seconds, Reverse(self.seen.len()), id));
        Ok(())
    }

    fn load(&mut self, id: ObjectId) -> Result<Commit<'repo>, RpcError> {
        let header = self
            .repo
            .try_find_header(id)
            .map_err(|_| unverifiable())?
            .ok_or_else(unverifiable)?;
        if header.size() > MAX_COMMIT_BYTES {
            return Err(history_limit());
        }
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(header.size())
            .ok_or_else(history_limit)?;
        self.repo.find_commit(id).map_err(|_| unverifiable())
    }
}

pub(super) fn display_text(bytes: &[u8], limit: usize) -> String {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(limit)]);
    text[..text.floor_char_boundary(text.len().min(limit))].to_owned()
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(error(RpcErrorCode::Cancelled, "Git history was cancelled"))
    } else {
        Ok(())
    }
}

fn stale_page() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git history changed during pagination",
    )
}

fn history_limit() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "Git history exceeds its read limits",
    )
}
