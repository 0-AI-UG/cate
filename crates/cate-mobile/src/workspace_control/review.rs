//! Review of recorded agent edits, as legacy mobile's Review panel offered
//! it: the workspace's edits newest first, grouped by record, with a diff
//! read on demand. Read only; Git comparisons and mutations stay on the
//! desktop.

use cate_model::{EpochId, PanelId};
use cate_protocol::{
    Message, Reply, RpcMethod,
    agent_rpc::{
        EditCoverage, EditDiff, EditDiffRequest, EditHistory, EditHistoryCursor, EditHistoryPage,
        EditHistoryPoll, EditHistoryRequest, MAX_EDIT_HISTORY_PAGE, PollEditHistory, ReadEditDiff,
        RecordedEdit,
    },
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide, FileDiff},
};
use std::{io, time::Duration};
use tokio::time::Instant;

use super::file_view::display_path;

const RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileReviewFile {
    pub path: FilePath,
    pub kind: ChangeKind,
    /// The tool reported text the diff can show.
    pub has_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileReviewRecord {
    pub id: u64,
    pub panel: PanelId,
    pub agent: String,
    pub commit: Option<String>,
    pub files: Vec<MobileReviewFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileDiffLineKind {
    Hunk,
    Removed,
    Added,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileDiffLine {
    pub kind: MobileDiffLineKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MobileReviewDiff {
    Loading,
    Lines(Vec<MobileDiffLine>),
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileReviewLoad {
    Loading,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    First,
    Poll,
    Older(u64),
}

#[derive(Default)]
pub(super) struct MobileReview {
    epoch: Option<EpochId>,
    view: Option<u64>,
    next_view: u64,
    cursor: Option<EditHistoryCursor>,
    records: Vec<RecordedEdit>,
    next_page: Option<u64>,
    incomplete: bool,
    failed: bool,
    queued_older: bool,
    pending_list: Option<(u64, List)>,
    diff: Option<(u64, FilePath, MobileReviewDiff)>,
    /// The pages of the shown diff that were read, and their lines.
    diff_lines: Vec<MobileDiffLine>,
    diff_page: u32,
    diff_started: bool,
    pending_diff: Option<u64>,
    cancels: Vec<u64>,
    next: u64,
    retry_at: Option<Instant>,
}

fn first_page(before: Option<u64>) -> EditHistoryRequest {
    EditHistoryRequest {
        checkout: None,
        source: None,
        before,
        limit: MAX_EDIT_HISTORY_PAGE,
    }
}

impl MobileReview {
    /// Follows the ready workspace's epoch; a new epoch reads afresh.
    pub(super) fn watch(&mut self, epoch: Option<EpochId>) {
        if self.epoch == epoch {
            return;
        }
        let view = self.view;
        self.retire();
        self.epoch = epoch;
        self.view = view;
    }

    fn retire(&mut self) {
        let mut cancels = std::mem::take(&mut self.cancels);
        cancels.extend(self.pending_list.map(|(id, _)| id));
        cancels.extend(self.pending_diff);
        *self = Self {
            epoch: self.epoch.take(),
            next_view: self.next_view,
            next: self.next,
            cancels,
            ..Self::default()
        };
    }

    /// The attachment is gone with its requests; the open view reads afresh
    /// on the next one.
    pub(super) fn connection_lost(&mut self) {
        let (view, diff) = (self.view, self.diff.take());
        *self = Self {
            next_view: self.next_view,
            next: self.next,
            view,
            diff: diff.map(|(record, path, _)| (record, path, MobileReviewDiff::Loading)),
            ..Self::default()
        };
    }

    pub(super) fn open(&mut self) -> Option<u64> {
        let view = self.next_view.checked_add(1)?;
        self.retire();
        self.next_view = view;
        self.view = Some(view);
        Some(view)
    }

    pub(super) fn close(&mut self, view: u64) -> bool {
        if self.view != Some(view) {
            return false;
        }
        self.retire();
        true
    }

    pub(super) fn load(&self, view: u64) -> Option<MobileReviewLoad> {
        (self.view == Some(view)).then_some(if self.cursor.is_some() {
            MobileReviewLoad::Ready
        } else if self.failed {
            MobileReviewLoad::Failed
        } else {
            MobileReviewLoad::Loading
        })
    }

    pub(super) fn records(&self, view: u64) -> Vec<MobileReviewRecord> {
        if self.view != Some(view) || self.cursor.is_none() {
            return Vec::new();
        }
        self.records
            .iter()
            .map(|record| MobileReviewRecord {
                id: record.id,
                panel: record.source.panel.clone(),
                agent: record.provider.display_name().to_owned(),
                commit: record.commit().map(|commit| commit.id.clone()),
                files: record
                    .files
                    .iter()
                    .map(|file| MobileReviewFile {
                        path: file.changed.path.clone(),
                        kind: file.changed.kind,
                        has_text: file.coverage != EditCoverage::Unavailable,
                    })
                    .collect(),
            })
            .collect()
    }

    /// More history is retained before the loaded records.
    pub(super) fn has_older(&self, view: u64) -> bool {
        self.view == Some(view) && self.next_page.is_some()
    }

    pub(super) fn incomplete(&self, view: u64) -> bool {
        self.view == Some(view) && self.incomplete
    }

    pub(super) fn load_older(&mut self, view: u64) -> bool {
        if self.view != Some(view) || self.next_page.is_none() || self.queued_older {
            return false;
        }
        self.queued_older = true;
        true
    }

    pub(super) fn show_diff(&mut self, view: u64, record: u64, path: FilePath) -> bool {
        if self.view != Some(view)
            || !self.records.iter().any(|edit| {
                edit.id == record && edit.files.iter().any(|file| file.changed.path == path)
            })
        {
            return false;
        }
        self.cancels.extend(self.pending_diff.take());
        self.diff = Some((record, path, MobileReviewDiff::Loading));
        self.diff_lines.clear();
        self.diff_page = 0;
        self.diff_started = false;
        true
    }

    pub(super) fn diff(&self, view: u64) -> Option<(u64, String, &MobileReviewDiff)> {
        if self.view != Some(view) {
            return None;
        }
        self.diff
            .as_ref()
            .map(|(record, path, diff)| (*record, display_path(path), diff))
    }

    pub(super) fn take_requests(&mut self, now: Instant) -> io::Result<Vec<Message>> {
        let mut messages: Vec<_> = self
            .cancels
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if self.epoch.is_none() || self.view.is_none() {
            return Ok(messages);
        }
        if self.queued_older
            && let Some((id, List::Poll)) = self.pending_list
        {
            self.pending_list = None;
            messages.push(Message::Cancel { id });
        }
        if self.pending_list.is_none() && self.retry_at.is_none_or(|at| at <= now) {
            self.retry_at = None;
            let kind = match (&self.cursor, self.queued_older, self.next_page) {
                (None, ..) => Some(List::First),
                (Some(_), true, Some(before)) => Some(List::Older(before)),
                (Some(_), ..) => Some(List::Poll),
            };
            if let Some(kind) = kind {
                let id = self.next_id()?;
                let message = match (kind, &self.cursor) {
                    (List::First, _) => EditHistory::request(id, &first_page(None)),
                    (List::Older(before), _) => EditHistory::request(id, &first_page(Some(before))),
                    (List::Poll, Some(after)) => PollEditHistory::request(
                        id,
                        &EditHistoryPoll {
                            page: first_page(None),
                            after: after.clone(),
                        },
                    ),
                    (List::Poll, None) => unreachable!("polls follow a read"),
                }
                .map_err(io::Error::other)?;
                if matches!(kind, List::Older(_)) {
                    self.queued_older = false;
                }
                self.pending_list = Some((id, kind));
                messages.push(message);
            }
        }
        if !self.diff_started
            && self.pending_diff.is_none()
            && let Some((record, path, MobileReviewDiff::Loading)) = &self.diff
        {
            let request = EditDiffRequest {
                record: *record,
                path: path.clone(),
                page: self.diff_page,
            };
            let id = self.next_id()?;
            messages.push(ReadEditDiff::request(id, &request).map_err(io::Error::other)?);
            self.pending_diff = Some(id);
            self.diff_started = true;
        }
        Ok(messages)
    }

    fn next_id(&mut self) -> io::Result<u64> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("mobile review request IDs exhausted"))?;
        Ok(self.next)
    }

    pub(super) fn receive(&mut self, message: Message, now: Instant) {
        let Message::Response { id, reply } = message else {
            return;
        };
        if self.pending_diff == Some(id) {
            self.pending_diff = None;
            let diff = match reply {
                Reply::Ok(value) => ReadEditDiff::decode_output(value).ok(),
                Reply::Error(_) => None,
            };
            if let Some((_, path, state)) = self.diff.as_mut() {
                *state = match diff.filter(|diff| &diff.file.changed.path == path) {
                    Some(diff) => {
                        self.diff_lines.extend(diff_lines(&diff));
                        if self.diff_page + 1 < diff.pages {
                            self.diff_page += 1;
                            self.diff_started = false;
                            return;
                        }
                        MobileReviewDiff::Lines(std::mem::take(&mut self.diff_lines))
                    }
                    None => MobileReviewDiff::Failed,
                };
            }
            return;
        }
        let Some((pending, kind)) = self.pending_list else {
            return;
        };
        if pending != id {
            return;
        }
        self.pending_list = None;
        let page = match (reply, kind) {
            (Reply::Ok(value), List::Poll) => PollEditHistory::decode_output(value).ok(),
            (Reply::Ok(value), _) => EditHistory::decode_output(value).ok(),
            (Reply::Error(_), _) => None,
        };
        match page.filter(|page| self.current(page)) {
            Some(page) => self.apply(page, kind),
            // A refused older page leaves the loaded records as they are.
            None if matches!(kind, List::Older(_)) => {}
            None => self.retry(now),
        }
    }

    fn current(&self, page: &EditHistoryPage) -> bool {
        self.epoch.as_ref() == Some(&page.cursor.epoch)
            && page.records.len() <= usize::from(MAX_EDIT_HISTORY_PAGE)
    }

    fn apply(&mut self, page: EditHistoryPage, kind: List) {
        match kind {
            List::Older(_) => {
                self.records.extend(page.records);
                self.next_page = page.next;
            }
            List::First | List::Poll => {
                self.records = page.records;
                self.next_page = page.next;
                self.cursor = Some(page.cursor);
            }
        }
        self.incomplete = page.incomplete;
        self.failed = false;
    }

    fn retry(&mut self, now: Instant) {
        self.cursor = None;
        self.records.clear();
        self.next_page = None;
        self.failed = true;
        self.retry_at = Some(now + RETRY_DELAY);
    }

    pub(super) fn expire(&mut self, id: u64, now: Instant) {
        if self.pending_diff == Some(id) {
            self.pending_diff = None;
            if let Some((_, _, state)) = self.diff.as_mut() {
                *state = MobileReviewDiff::Failed;
            }
        } else if self.pending_list.is_some_and(|(pending, _)| pending == id) {
            self.pending_list = None;
            self.retry(now);
        }
    }

    pub(super) fn retry_at(&self, now: Instant) -> Option<Instant> {
        self.retry_at.filter(|at| *at > now && self.view.is_some())
    }
}

fn side_note(side: &DiffSide) -> Option<&'static str> {
    match side {
        DiffSide::Missing | DiffSide::Text { .. } => None,
        DiffSide::Binary => Some("Binary file."),
        DiffSide::TooLarge => Some("Too large to show."),
        DiffSide::Unsupported => Some("Cannot be shown as text."),
    }
}

fn lines(side: &DiffSide) -> Vec<&str> {
    match side {
        DiffSide::Text { text } => text.lines().collect(),
        _ => Vec::new(),
    }
}

fn diff_lines(diff: &EditDiff) -> Vec<MobileDiffLine> {
    let note = |text: &str| MobileDiffLine {
        kind: MobileDiffLineKind::Note,
        text: text.to_owned(),
    };
    let Some(fragment) = &diff.fragment else {
        return vec![note("The agent's tool did not report this change's text.")];
    };
    let FileDiff { old, new, hunks } = fragment;
    if let Some(text) = side_note(old).or(side_note(new)) {
        return vec![note(text)];
    }
    let Some(hunks) = hunks else {
        return vec![note("Too many changes to show.")];
    };
    let (old, new) = (lines(old), lines(new));
    let slice = |side: &[&str], start: u32, end: u32| -> Vec<String> {
        side.get(start as usize..end as usize)
            .unwrap_or_default()
            .iter()
            .map(|line| (*line).to_owned())
            .collect()
    };
    let mut out = Vec::new();
    for hunk in hunks {
        out.push(MobileDiffLine {
            kind: MobileDiffLineKind::Hunk,
            text: match diff
                .sections
                .iter()
                .rfind(|section| section.old <= hunk.old_start && section.new <= hunk.new_start)
            {
                Some(place) => format!(
                    "@@ -{},{} +{},{} @@",
                    hunk.old_start - place.old + place.old_start,
                    hunk.old_end - hunk.old_start,
                    hunk.new_start - place.new + place.new_start,
                    hunk.new_end - hunk.new_start
                ),
                // The tool did not say where in the file this is.
                None => "@@".into(),
            },
        });
        out.extend(
            slice(&old, hunk.old_start, hunk.old_end)
                .into_iter()
                .map(|text| MobileDiffLine {
                    kind: MobileDiffLineKind::Removed,
                    text,
                }),
        );
        out.extend(
            slice(&new, hunk.new_start, hunk.new_end)
                .into_iter()
                .map(|text| MobileDiffLine {
                    kind: MobileDiffLineKind::Added,
                    text,
                }),
        );
    }
    if out.is_empty() {
        out.push(note("No changed lines."));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::AgentProvider;
    use cate_protocol::{
        agent_rpc::{EDIT_HISTORY, EditFile, EditSection, POLL_EDIT_HISTORY, READ_EDIT_DIFF},
        repository_rpc::{ChangedFile, DiffHunk},
        terminal_rpc::SessionId,
    };

    fn epoch() -> EpochId {
        EpochId::new("review-epoch").unwrap()
    }

    fn path(name: &str) -> FilePath {
        FilePath::Utf8(name.into())
    }

    fn record(id: u64, file: &str) -> RecordedEdit {
        RecordedEdit {
            id,
            source: SessionId {
                epoch: epoch(),
                panel: PanelId::new("agent").unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "conversation".into(),
            turn: None,
            tool: None,
            created_at: None,
            pull_request: None,
            source_title: None,
            files: vec![EditFile {
                changed: ChangedFile {
                    path: path(file),
                    previous_path: None,
                    kind: ChangeKind::Modified,
                },
                coverage: EditCoverage::Fragment,
                ambiguous: false,
                additions: None,
                deletions: None,
                commit: None,
                uncommitted: false,
            }],
        }
    }

    fn page(revision: u64, records: Vec<RecordedEdit>, next: Option<u64>) -> EditHistoryPage {
        EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch: epoch(),
                revision,
            },
            records,
            next,
            incomplete: false,
            lines: Vec::new(),
        }
    }

    fn one(review: &mut MobileReview, now: Instant) -> (u64, String, serde_json::Value) {
        let mut requests: Vec<_> = review
            .take_requests(now)
            .unwrap()
            .into_iter()
            .filter(|message| matches!(message, Message::Request { .. }))
            .collect();
        assert_eq!(requests.len(), 1, "{requests:?}");
        let Message::Request { id, method, params } = requests.remove(0) else {
            unreachable!()
        };
        (id, method, params)
    }

    #[test]
    fn lists_recorded_edits_follows_new_ones_and_loads_older_pages() {
        let now = Instant::now();
        let mut review = MobileReview::default();
        review.watch(Some(epoch()));
        assert!(review.take_requests(now).unwrap().is_empty());
        let view = review.open().unwrap();
        assert_eq!(review.load(view), Some(MobileReviewLoad::Loading));
        let (id, method, params) = one(&mut review, now);
        assert_eq!(method, EDIT_HISTORY);
        assert_eq!(
            EditHistory::decode_params(params).unwrap(),
            first_page(None)
        );
        review.receive(
            Message::Response {
                id,
                reply: EditHistory::reply(&page(3, vec![record(3, "b.rs")], Some(3))).unwrap(),
            },
            now,
        );
        assert_eq!(review.load(view), Some(MobileReviewLoad::Ready));
        let records = review.records(view);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].agent, "Codex");
        assert_eq!(records[0].files[0].path, path("b.rs"));
        assert!(review.has_older(view));

        let (poll, method, _) = one(&mut review, now);
        assert_eq!(method, POLL_EDIT_HISTORY);
        assert!(review.load_older(view));
        let requests = review.take_requests(now).unwrap();
        assert_eq!(requests[0], Message::Cancel { id: poll });
        let Message::Request { id, method, params } = &requests[1] else {
            panic!("expected the older page");
        };
        assert_eq!(method, EDIT_HISTORY);
        assert_eq!(
            EditHistory::decode_params(params.clone()).unwrap().before,
            Some(3)
        );
        review.receive(
            Message::Response {
                id: *id,
                reply: EditHistory::reply(&page(3, vec![record(1, "a.rs")], None)).unwrap(),
            },
            now,
        );
        assert_eq!(
            review
                .records(view)
                .iter()
                .map(|record| record.id)
                .collect::<Vec<_>>(),
            vec![3, 1]
        );
        assert!(!review.has_older(view));

        let (id, method, _) = one(&mut review, now);
        assert_eq!(method, POLL_EDIT_HISTORY);
        review.receive(
            Message::Response {
                id,
                reply: PollEditHistory::reply(&page(
                    4,
                    vec![record(4, "c.rs"), record(3, "b.rs")],
                    Some(3),
                ))
                .unwrap(),
            },
            now,
        );
        assert_eq!(review.records(view)[0].id, 4);
        assert!(review.close(view));
        assert!(review.records(view).is_empty());
    }

    #[test]
    fn shows_every_page_of_a_diff_and_says_when_text_is_unavailable() {
        let now = Instant::now();
        let mut review = MobileReview::default();
        review.watch(Some(epoch()));
        let view = review.open().unwrap();
        let (id, ..) = one(&mut review, now);
        review.receive(
            Message::Response {
                id,
                reply: EditHistory::reply(&page(1, vec![record(7, "src/lib.rs")], None)).unwrap(),
            },
            now,
        );
        assert!(!review.show_diff(view, 7, path("other.rs")));
        assert!(review.show_diff(view, 7, path("src/lib.rs")));
        let file = record(7, "src/lib.rs").files.remove(0);
        // The first page knows its place in the file, the second does not.
        let answer = |page: u32| EditDiff {
            file: file.clone(),
            page,
            pages: 2,
            fragment: Some(FileDiff {
                old: DiffSide::Text {
                    text: "fn a() {}\nfn b() {}\n".into(),
                },
                new: DiffSide::Text {
                    text: "fn a() {}\nfn c() {}\n".into(),
                },
                hunks: Some(vec![DiffHunk {
                    old_start: 1,
                    old_end: 2,
                    new_start: 1,
                    new_end: 2,
                }]),
            }),
            sections: (page == 0)
                .then_some(EditSection {
                    old: 0,
                    new: 0,
                    old_start: 40,
                    new_start: 42,
                })
                .into_iter()
                .collect(),
        };
        for page in 0..2 {
            assert_eq!(review.diff(view).unwrap().2, &MobileReviewDiff::Loading);
            let requests = review.take_requests(now).unwrap();
            let Some(Message::Request { id, params, .. }) = requests.iter().find(
                |message| matches!(message, Message::Request { method, .. } if method == READ_EDIT_DIFF),
            ) else {
                panic!("expected the diff read");
            };
            assert_eq!(
                ReadEditDiff::decode_params(params.clone()).unwrap(),
                EditDiffRequest {
                    record: 7,
                    path: path("src/lib.rs"),
                    page,
                }
            );
            review.receive(
                Message::Response {
                    id: *id,
                    reply: ReadEditDiff::reply(&answer(page)).unwrap(),
                },
                now,
            );
        }
        let (record_id, shown, diff) = review.diff(view).unwrap();
        assert_eq!((record_id, shown.as_str()), (7, "src/lib.rs"));
        let line = |kind, text: &str| MobileDiffLine {
            kind,
            text: text.into(),
        };
        let removed = line(MobileDiffLineKind::Removed, "fn b() {}");
        let added = line(MobileDiffLineKind::Added, "fn c() {}");
        assert_eq!(
            diff,
            &MobileReviewDiff::Lines(vec![
                line(MobileDiffLineKind::Hunk, "@@ -41,1 +43,1 @@"),
                removed.clone(),
                added.clone(),
                line(MobileDiffLineKind::Hunk, "@@"),
                removed,
                added,
            ])
        );
        assert_eq!(
            diff_lines(&EditDiff {
                pages: 0,
                fragment: None,
                ..answer(0)
            }),
            [line(
                MobileDiffLineKind::Note,
                "The agent's tool did not report this change's text."
            )]
        );
    }
}
