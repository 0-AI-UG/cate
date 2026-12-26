//! The Browser downloads behind the Browser toolbar popover. A file a page
//! saves here lies in the person's Downloads, and a finished one is copied to
//! the workspace. The record of that copy is all other clients have: opening or
//! revealing it first saves it on this client, then acts on that local file.

use cate_desktop::{
    BrowserDownloadFile, BrowserDownloadProgress, BrowserDownloadSaveError,
    BrowserDownloadTransferKind, DesktopWorkspace, LocalReconnectSession,
};
use cate_model::PanelId;
use cate_protocol::{
    browser_data_rpc::BrowserDownload,
    browser_host::{PageDownload, PageDownloadState},
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};

const FINISHED_LOCAL: usize = 20;

/// A file a page saves on this device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LocalDownload {
    /// The page host and its number there. Both grow.
    pub key: (u64, u64),
    pub panel: Option<PanelId>,
    pub download: PageDownload,
}

impl LocalDownload {
    pub fn is_active(&self) -> bool {
        self.download.state == PageDownloadState::Progressing
    }

    /// As the Electron app writes it.
    pub fn status(&self) -> String {
        let PageDownload {
            received, total, ..
        } = self.download;
        match self.download.state {
            PageDownloadState::Completed => format_bytes(total.max(received)),
            PageDownloadState::Cancelled => "Cancelled".into(),
            PageDownloadState::Interrupted => "Failed".into(),
            PageDownloadState::Progressing if total > 0 => {
                format!("{} of {}", format_bytes(received), format_bytes(total))
            }
            PageDownloadState::Progressing => format!("{} downloaded", format_bytes(received)),
        }
    }

    pub fn forget_old(downloads: &mut Vec<Self>) {
        let finished = downloads.iter().filter(|one| !one.is_active()).count();
        let mut extra = finished.saturating_sub(FINISHED_LOCAL);
        downloads.retain(|one| {
            let goes = extra > 0 && !one.is_active();
            extra -= usize::from(goes);
            !goes
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AfterSave {
    Open,
    Reveal,
}

pub(super) enum DownloadAction {
    Save {
        record: Box<BrowserDownload>,
        destination: PathBuf,
        then: AfterSave,
    },
    Cancel(u64),
    /// Ends one that a page saves here.
    CancelLocal((u64, u64)),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveSave {
    sequence: u64,
    id: String,
    destination: PathBuf,
    then: AfterSave,
    progress: Option<BrowserDownloadProgress>,
}

impl ActiveSave {
    fn reconcile_progress(&mut self, progress: Option<BrowserDownloadProgress>) {
        if let Some(progress) =
            progress.filter(|sample| sample.kind == BrowserDownloadTransferKind::Save)
        {
            self.progress = Some(progress);
        }
    }
}

/// A finished save the view opens or reveals once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FinishedSave {
    pub sequence: u64,
    pub path: PathBuf,
    pub then: AfterSave,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct DownloadSnapshot {
    records: Vec<BrowserDownload>,
    active: Option<ActiveSave>,
    /// Local files this client saved, by record id.
    saved: BTreeMap<String, PathBuf>,
    finished: Option<FinishedSave>,
    local: Vec<LocalDownload>,
    /// The workspace's record of each file saved here.
    copies: BTreeMap<(u64, u64), String>,
}

impl DownloadSnapshot {
    #[cfg(test)]
    pub fn records(&self) -> &[BrowserDownload] {
        &self.records
    }

    /// The records of files that this client did not save itself.
    pub fn others(&self) -> impl Iterator<Item = &BrowserDownload> {
        self.records
            .iter()
            .filter(|record| !self.copies.values().any(|copy| *copy == record.id))
    }

    /// What pages saved here, the newest last.
    pub fn local(&self) -> &[LocalDownload] {
        &self.local
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && self.local.is_empty()
    }

    pub fn is_busy(&self) -> bool {
        self.is_saving() || self.local.iter().any(LocalDownload::is_active)
    }

    pub fn saved(&self, record: &BrowserDownload) -> Option<&PathBuf> {
        self.saved.get(&record.id)
    }

    pub fn finished(&self) -> Option<&FinishedSave> {
        self.finished.as_ref()
    }

    pub fn can_save(&self, record: &BrowserDownload) -> bool {
        self.active.is_none() && self.records.contains(record)
    }

    /// The running save of `record`: its sequence and transferred/total bytes.
    pub fn saving(&self, record: &BrowserDownload) -> Option<(u64, Option<(u64, u64)>)> {
        let active = self.active.as_ref().filter(|save| save.id == record.id)?;
        Some((
            active.sequence,
            active
                .progress
                .map(|progress| (progress.transferred_bytes, progress.total_bytes)),
        ))
    }

    pub fn is_saving(&self) -> bool {
        self.active.is_some()
    }

    fn finish_save(&mut self, result: Result<(), BrowserDownloadSaveError>) {
        let Some(save) = self.active.take() else {
            return;
        };
        if result.is_ok() {
            self.saved.insert(save.id, save.destination.clone());
            self.finished = Some(FinishedSave {
                sequence: save.sequence,
                path: save.destination,
                then: save.then,
            });
        }
    }
}

/// Where a save starts: the local workspace folder, else the file system root.
pub(super) fn download_directory(workspace: &DesktopWorkspace) -> PathBuf {
    match workspace {
        DesktopWorkspace::Local(path) => path.clone(),
        DesktopWorkspace::Remote { .. } | DesktopWorkspace::Direct { .. } => PathBuf::from("/"),
    }
}

/// Byte counts as the legacy popover writes them.
pub(super) fn format_bytes(value: u64) -> String {
    const KB: f64 = 1024.0;
    let bytes = value as f64;
    if value < 1024 {
        format!("{value} B")
    } else if bytes < KB * KB {
        format!("{:.1} KB", bytes / KB)
    } else if bytes < KB * KB * KB {
        format!("{:.1} MB", bytes / (KB * KB))
    } else {
        format!("{:.1} GB", bytes / (KB * KB * KB))
    }
}

#[cfg(test)]
mod runtime_test;

#[derive(Default)]
pub(super) struct DownloadSession {
    watching: bool,
    next_save: u64,
    snapshot: Arc<DownloadSnapshot>,
    /// Finished files on their way to the workspace, one at a time.
    copies: VecDeque<((u64, u64), BrowserDownloadFile)>,
    copying: Option<(u64, u64)>,
}

impl DownloadSession {
    pub fn save_active(&self) -> bool {
        self.snapshot.active.is_some()
    }

    pub fn snapshot(&self) -> &Arc<DownloadSnapshot> {
        &self.snapshot
    }

    pub fn act(&mut self, client: &mut LocalReconnectSession, action: DownloadAction) {
        match action {
            DownloadAction::Save {
                record,
                destination,
                then,
            } if self.snapshot.can_save(&record) && destination.is_absolute() => {
                let Some(sequence) = self.next_save.checked_add(1) else {
                    return;
                };
                if client.save_browser_download_to(&record.id, destination.clone()) {
                    self.next_save = sequence;
                    Arc::make_mut(&mut self.snapshot).active = Some(ActiveSave {
                        sequence,
                        id: record.id,
                        destination,
                        then,
                        progress: None,
                    });
                }
            }
            DownloadAction::Cancel(sequence)
                if self
                    .snapshot
                    .active
                    .as_ref()
                    .is_some_and(|save| save.sequence == sequence) =>
            {
                client.cancel_browser_download_transfer();
            }
            _ => {}
        }
    }

    pub fn saved_here(
        &mut self,
        downloads: &[LocalDownload],
        finished: Vec<((u64, u64), BrowserDownloadFile)>,
    ) {
        if self.snapshot.local != downloads {
            Arc::make_mut(&mut self.snapshot).local = downloads.to_vec();
        }
        self.copies.extend(finished);
    }

    /// Hands the finished files to the workspace, where agents find them.
    fn copy_to_workspace(&mut self, client: &mut LocalReconnectSession) {
        if let Some(result) = client.take_browser_download_publication()
            && let Some(key) = self.copying.take()
            && let Ok(record) = result
        {
            // Without one the file stays on this device only.
            Arc::make_mut(&mut self.snapshot)
                .copies
                .insert(key, record.id);
        }
        if self.copying.is_none()
            && let Some((key, file)) = self.copies.pop_front()
        {
            match client.publish_browser_download_file(file) {
                Ok(()) => self.copying = Some(key),
                Err(file) => self.copies.push_front((key, file)),
            }
        }
    }

    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) {
        self.copy_to_workspace(client);
        if !self.watching {
            self.watching = client.watch_browser_downloads();
        }
        let records = match client.session().browser_downloads() {
            Some(Ok(records)) => records,
            _ => &[],
        };
        if self.snapshot.records != records {
            Arc::make_mut(&mut self.snapshot).records = records.to_vec();
        }
        if let Some(result) = client.take_browser_download_save() {
            Arc::make_mut(&mut self.snapshot).finish_save(result);
        } else if let Some(active) = &self.snapshot.active {
            let progress = *client.subscribe_browser_download_progress().borrow();
            let mut updated = active.clone();
            updated.reconcile_progress(progress);
            if &updated != active {
                Arc::make_mut(&mut self.snapshot).active = Some(updated);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> BrowserDownload {
        BrowserDownload {
            id: "a".repeat(32),
            url: "https://example.test/file".into(),
            filename: "fixture.bin".into(),
            length: 3,
            sha256: [1; 32],
            origin: None,
            completed_at: 1,
        }
    }

    fn active(sequence: u64) -> ActiveSave {
        ActiveSave {
            sequence,
            id: record().id,
            destination: PathBuf::from(format!("/saved/{sequence}.bin")),
            then: AfterSave::Open,
            progress: None,
        }
    }

    #[test]
    fn a_save_is_bound_to_the_displayed_record() {
        let record = record();
        let mut snapshot = DownloadSnapshot {
            records: vec![record.clone()],
            ..Default::default()
        };
        assert!(snapshot.can_save(&record));
        snapshot.records[0].sha256 = [2; 32];
        assert!(!snapshot.can_save(&record));
        snapshot.records = vec![record.clone()];
        snapshot.active = Some(active(1));
        assert!(!snapshot.can_save(&record));
        assert_eq!(snapshot.saving(&record), Some((1, None)));
    }

    #[test]
    fn legacy_browser_download_shows_byte_progress_for_the_only_cancellable_save() {
        let mut save = active(1);
        let progress = BrowserDownloadProgress {
            kind: BrowserDownloadTransferKind::Read,
            transferred_bytes: 2,
            total_bytes: 3,
        };
        save.reconcile_progress(Some(progress));
        assert!(save.progress.is_none());
        save.reconcile_progress(Some(BrowserDownloadProgress {
            kind: BrowserDownloadTransferKind::Save,
            ..progress
        }));
        save.reconcile_progress(None);
        assert_eq!(
            save.progress.map(|sample| sample.transferred_bytes),
            Some(2)
        );
    }

    #[test]
    fn only_a_completed_local_save_offers_open_and_reveal() {
        let record = record();
        let mut snapshot = DownloadSnapshot {
            active: Some(active(1)),
            ..Default::default()
        };
        snapshot.finish_save(Err(BrowserDownloadSaveError::Cancelled));
        assert!(snapshot.saved(&record).is_none());
        assert!(snapshot.finished().is_none());

        snapshot.active = Some(active(2));
        snapshot.finish_save(Ok(()));
        assert_eq!(
            snapshot.saved(&record),
            Some(&PathBuf::from("/saved/2.bin"))
        );
        assert_eq!(
            snapshot.finished(),
            Some(&FinishedSave {
                sequence: 2,
                path: PathBuf::from("/saved/2.bin"),
                then: AfterSave::Open,
            })
        );
    }

    #[test]
    fn a_file_saved_here_says_how_far_it_is_and_hides_its_copy() {
        let mut local = LocalDownload {
            key: (1, 1),
            panel: None,
            download: PageDownload {
                id: 1,
                slot: 1,
                url: "https://example.test/file".into(),
                filename: "fixture.bin".into(),
                path: "/home/Downloads/1-fixture.bin".into(),
                received: 1024,
                total: 2048,
                state: PageDownloadState::Progressing,
            },
        };
        assert_eq!(local.status(), "1.0 KB of 2.0 KB");
        local.download.total = 0;
        assert_eq!(local.status(), "1.0 KB downloaded");
        for (state, status) in [
            (PageDownloadState::Completed, "1.0 KB"),
            (PageDownloadState::Cancelled, "Cancelled"),
            (PageDownloadState::Interrupted, "Failed"),
        ] {
            local.download.state = state;
            assert_eq!(local.status(), status);
        }
        let mut snapshot = DownloadSnapshot {
            records: vec![record()],
            local: vec![local.clone()],
            ..Default::default()
        };
        assert_eq!(snapshot.others().count(), 1);
        snapshot.copies.insert(local.key, record().id);
        assert_eq!(snapshot.others().count(), 0);

        let mut many = (0..30)
            .map(|number| LocalDownload {
                key: (1, number),
                ..local.clone()
            })
            .collect::<Vec<_>>();
        many[0].download.state = PageDownloadState::Progressing;
        LocalDownload::forget_old(&mut many);
        let kept: Vec<_> = many.iter().map(|one| one.key.1).collect();
        assert_eq!(kept, std::iter::once(0).chain(10..30).collect::<Vec<_>>());
    }

    #[test]
    fn sizes_read_as_the_legacy_popover() {
        assert_eq!(format_bytes(3), "3 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
    }
}
