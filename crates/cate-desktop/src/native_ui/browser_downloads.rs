use super::browser_library::BrowserLibrary;
use cate_desktop::{
    BrowserDownloadProgress, BrowserDownloadSaveError, BrowserDownloadTransferKind,
    LocalReconnectSession,
};
use cate_protocol::browser_data_rpc::BrowserDownload;
use gpui_kit::{
    Context, Div, Role,
    base::Disableable,
    component::{ActiveTheme, button::Button},
    div,
    prelude::*,
};
use std::{path::PathBuf, sync::Arc};

pub(super) enum DownloadAction {
    Show,
    Refresh,
    Save {
        record: Box<BrowserDownload>,
        destination: PathBuf,
    },
    Cancel(u64),
    Remove(Box<BrowserDownload>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveSave {
    sequence: u64,
    filename: String,
    destination: PathBuf,
    progress: Option<BrowserDownloadProgress>,
}

impl ActiveSave {
    fn label(&self) -> String {
        let Some(progress) = self.progress else {
            return format!("Preparing to save {}…", self.filename);
        };
        format!(
            "Saving {} · {} of {} bytes",
            self.filename, progress.transferred_bytes, progress.total_bytes,
        )
    }

    fn reconcile_progress(&mut self, progress: Option<BrowserDownloadProgress>) {
        if let Some(progress) =
            progress.filter(|sample| sample.kind == BrowserDownloadTransferKind::Save)
        {
            self.progress = Some(progress);
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct DownloadSnapshot {
    records: Option<Vec<BrowserDownload>>,
    list_error: Option<String>,
    active: Option<ActiveSave>,
    removing: bool,
    operation_status: Option<String>,
    /// The local file the latest save on this client published. Open and
    /// Reveal act on it alone, never on a shared record's row.
    saved: Option<PathBuf>,
}

impl DownloadSnapshot {
    pub fn can_save(&self, record: &BrowserDownload) -> bool {
        !self.busy()
            && self
                .records
                .as_ref()
                .is_some_and(|rows| rows.contains(record))
    }

    fn busy(&self) -> bool {
        self.active.is_some() || self.removing
    }

    fn can_cancel(&self, sequence: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|save| save.sequence == sequence)
    }

    fn finish_save(&mut self, result: Result<(), BrowserDownloadSaveError>) {
        let finished = self.active.take();
        self.saved = finished
            .filter(|_| result.is_ok())
            .map(|save| save.destination);
        self.operation_status = Some(match result {
            Ok(()) => "Download saved.".into(),
            Err(BrowserDownloadSaveError::Cancelled) => "Download save cancelled.".into(),
            Err(error) => error.to_string(),
        });
    }
}

#[cfg(test)]
mod runtime_test;

#[derive(Default)]
pub(super) struct DownloadSession {
    shown: bool,
    watching: bool,
    next_save: u64,
    snapshot: Arc<DownloadSnapshot>,
}

impl DownloadSession {
    pub fn save_active(&self) -> bool {
        self.snapshot.active.is_some()
    }

    pub fn snapshot(&self) -> &Arc<DownloadSnapshot> {
        &self.snapshot
    }

    pub fn hide(&mut self, client: &mut LocalReconnectSession) {
        self.shown = false;
        if self.watching {
            client.stop_watching_browser_downloads();
            self.watching = false;
        }
        if self.snapshot.records.is_some() || self.snapshot.list_error.is_some() {
            let snapshot = Arc::make_mut(&mut self.snapshot);
            snapshot.records = None;
            snapshot.list_error = None;
        }
    }

    pub fn act(&mut self, client: &mut LocalReconnectSession, action: DownloadAction) {
        match action {
            DownloadAction::Show => {
                self.shown = true;
            }
            DownloadAction::Refresh if self.shown && self.watching && !self.snapshot.busy() => {
                client.refresh_browser_downloads();
            }
            DownloadAction::Save {
                record,
                destination,
            } if self.shown => {
                if self.snapshot.can_save(&record) {
                    self.save(client, *record, destination);
                } else if !self.snapshot.busy() {
                    Arc::make_mut(&mut self.snapshot).operation_status =
                        Some("The download changed before saving.".into());
                }
            }
            DownloadAction::Remove(record) if self.shown && !self.snapshot.busy() => {
                let present = self.snapshot.can_save(&record);
                let snapshot = Arc::make_mut(&mut self.snapshot);
                snapshot.removing = present && client.remove_browser_download(&record.id);
                snapshot.operation_status = Some(if snapshot.removing {
                    "Removing download…".into()
                } else {
                    "The workspace could not accept the download removal.".into()
                });
            }
            DownloadAction::Cancel(sequence)
                if self.shown
                    && self.snapshot.can_cancel(sequence)
                    && !client.cancel_browser_download_transfer() =>
            {
                Arc::make_mut(&mut self.snapshot).operation_status =
                    Some("The save could no longer be cancelled.".into());
            }
            _ => {}
        }
    }

    fn save(
        &mut self,
        client: &mut LocalReconnectSession,
        record: BrowserDownload,
        destination: PathBuf,
    ) {
        let Some(sequence) = self.next_save.checked_add(1) else {
            return;
        };
        let snapshot = Arc::make_mut(&mut self.snapshot);
        if destination.is_absolute()
            && client.save_browser_download_to(&record.id, destination.clone())
        {
            self.next_save = sequence;
            snapshot.operation_status = None;
            snapshot.saved = None;
            snapshot.active = Some(ActiveSave {
                sequence,
                filename: record.filename,
                destination,
                progress: None,
            });
        } else {
            snapshot.operation_status = Some("The download is no longer available to save.".into());
        }
    }

    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) {
        if self.shown && !self.watching {
            self.watching = client.watch_browser_downloads();
        }
        if self.watching {
            let (records, error) = match client.session().browser_downloads() {
                Some(Ok(records)) => (Some(records), None),
                Some(Err(error)) => (None, Some(super::browser_session::error_label(error))),
                None => (None, None),
            };
            if self.snapshot.records.as_deref() != records || self.snapshot.list_error != error {
                let snapshot = Arc::make_mut(&mut self.snapshot);
                snapshot.records = records.map(<[_]>::to_vec);
                snapshot.list_error = error;
            }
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
        if let Some(result) = client.take_browser_download_removal()
            && self.snapshot.removing
        {
            let snapshot = Arc::make_mut(&mut self.snapshot);
            snapshot.removing = false;
            snapshot.operation_status = Some(match result {
                Ok(()) => "Download removed.".into(),
                Err(error) => super::browser_session::error_label(&error),
            });
        }
    }
}

pub(super) fn controls(snapshot: &DownloadSnapshot, cx: &Context<BrowserLibrary>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            Button::new("browser-downloads-refresh")
                .label("Refresh Downloads")
                .disabled(snapshot.busy())
                .on_click(cx.listener(|view, _, _, _| view.download(DownloadAction::Refresh))),
        )
        .when_some(snapshot.active.as_ref(), |bar, active| {
            let sequence = active.sequence;
            bar.child(div().child(active.label())).child(
                Button::new("browser-download-cancel")
                    .label("Cancel Save")
                    .on_click(cx.listener(move |view, _, _, _| {
                        view.download(DownloadAction::Cancel(sequence));
                    })),
            )
        })
}

pub(super) fn rows(
    snapshot: &DownloadSnapshot,
    choosing: bool,
    cx: &Context<BrowserLibrary>,
) -> Div {
    div()
        .when_some(snapshot.operation_status.as_ref(), |list, status| {
            list.child(
                div()
                    .id("browser-download-operation-status")
                    .role(Role::Label)
                    .aria_value(status.clone())
                    .px_4()
                    .py_2()
                    .child(status.clone()),
            )
        })
        .when_some(snapshot.saved.clone(), |list, saved| {
            let reveal = saved.clone();
            list.child(
                div()
                    .flex()
                    .gap_2()
                    .px_4()
                    .pb_2()
                    .child(
                        Button::new("browser-open-saved-download")
                            .label("Open")
                            .on_click(move |_, _, cx| cx.open_with_system(&saved)),
                    )
                    .child(
                        Button::new("browser-reveal-saved-download")
                            .label("Show in Finder")
                            .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                    ),
            )
        })
        .children(snapshot.records.iter().flatten().map(|record| {
            let disabled = choosing || snapshot.busy();
            let save_record = record.clone();
            let remove_record = record.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_ellipsis_middle().child(record.filename.clone()))
                        .child(
                            div()
                                .text_sm()
                                .text_ellipsis_middle()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{} bytes · {}", record.length, record.url)),
                        ),
                )
                .child(
                    Button::new(format!("browser-save-download-{}", record.id))
                        .label("Save Download")
                        .disabled(disabled)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.pick_download(save_record.clone(), cx);
                        })),
                )
                .child(
                    Button::new(format!("browser-remove-download-{}", record.id))
                        .label("Remove Download")
                        .disabled(disabled)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.request_download_removal(remove_record.clone(), cx);
                        })),
                )
        }))
}

pub(super) fn list_error(snapshot: &DownloadSnapshot) -> Option<&String> {
    snapshot.list_error.as_ref()
}

pub(super) fn status(snapshot: &DownloadSnapshot) -> Option<&'static str> {
    match snapshot.records.as_deref() {
        None => Some("Loading downloads…"),
        Some([]) => Some("No downloads"),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_selection_is_bound_to_the_displayed_record() {
        let record = BrowserDownload {
            id: "a".repeat(32),
            url: "https://example.test/file".into(),
            filename: "fixture.bin".into(),
            length: 3,
            sha256: [1; 32],
            origin: None,
            completed_at: 1,
        };
        let mut snapshot = DownloadSnapshot {
            records: Some(vec![record.clone()]),
            ..Default::default()
        };
        assert!(snapshot.can_save(&record));
        snapshot.records.as_mut().unwrap()[0].sha256 = [2; 32];
        assert!(!snapshot.can_save(&record));
        snapshot.records = Some(vec![record.clone()]);
        snapshot.active = Some(ActiveSave {
            sequence: 1,
            filename: record.filename.clone(),
            destination: PathBuf::from("/saved/fixture.bin"),
            progress: None,
        });
        assert!(!snapshot.can_save(&record));
        snapshot.active = None;
        snapshot.removing = true;
        assert!(!snapshot.can_save(&record));
        snapshot.removing = false;
        snapshot.records = Some(vec![]);
        assert!(!snapshot.can_save(&record));
    }

    #[test]
    fn progress_tracks_only_the_native_save() {
        let mut save = ActiveSave {
            sequence: 1,
            filename: "fixture.bin".into(),
            destination: PathBuf::from("/saved/fixture.bin"),
            progress: None,
        };
        assert_eq!(save.label(), "Preparing to save fixture.bin…");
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
        assert_eq!(save.label(), "Saving fixture.bin · 2 of 3 bytes");
    }

    #[test]
    fn cancellation_is_bound_to_the_current_save() {
        let mut snapshot = DownloadSnapshot {
            active: Some(ActiveSave {
                sequence: 2,
                filename: "fixture.bin".into(),
                destination: PathBuf::from("/saved/fixture.bin"),
                progress: None,
            }),
            ..Default::default()
        };
        assert!(!snapshot.can_cancel(1));
        assert!(snapshot.can_cancel(2));
        snapshot.finish_save(Err(BrowserDownloadSaveError::Cancelled));
        assert!(!snapshot.can_cancel(2));
        assert_eq!(
            snapshot.operation_status.as_deref(),
            Some("Download save cancelled.")
        );
    }

    #[test]
    fn legacy_browser_download_shows_byte_progress_for_the_only_cancellable_save() {
        let mut snapshot = DownloadSnapshot {
            active: Some(ActiveSave {
                sequence: 17,
                filename: "archive.zip".into(),
                destination: PathBuf::from("/saved/archive.zip"),
                progress: None,
            }),
            ..Default::default()
        };
        let active = snapshot.active.as_mut().unwrap();
        active.reconcile_progress(Some(BrowserDownloadProgress {
            kind: BrowserDownloadTransferKind::Save,
            transferred_bytes: 512,
            total_bytes: 1024,
        }));
        assert_eq!(active.label(), "Saving archive.zip · 512 of 1024 bytes");
        assert!(snapshot.can_cancel(17));
        assert!(!snapshot.can_cancel(18));

        snapshot.finish_save(Err(BrowserDownloadSaveError::Cancelled));
        assert!(!snapshot.can_cancel(17));
        assert_eq!(
            snapshot.operation_status.as_deref(),
            Some("Download save cancelled.")
        );
    }

    #[test]
    fn only_a_completed_local_save_offers_open_and_reveal() {
        let active = |sequence| ActiveSave {
            sequence,
            filename: "fixture.bin".into(),
            destination: PathBuf::from(format!("/saved/{sequence}.bin")),
            progress: None,
        };
        let mut snapshot = DownloadSnapshot {
            active: Some(active(1)),
            ..Default::default()
        };
        assert!(snapshot.saved.is_none());
        snapshot.finish_save(Ok(()));
        assert_eq!(snapshot.saved, Some(PathBuf::from("/saved/1.bin")));
        assert_eq!(
            snapshot.operation_status.as_deref(),
            Some("Download saved.")
        );

        snapshot.active = Some(active(2));
        snapshot.finish_save(Err(BrowserDownloadSaveError::Cancelled));
        assert!(snapshot.saved.is_none());
    }
}
