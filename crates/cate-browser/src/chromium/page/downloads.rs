//! Files that pages give to the person. They go into the one folder the desktop
//! names, without a question, and nothing here opens them.
use super::{announce, files::safe_name, get, handlers::text};
use cate_protocol::browser_host::{
    PAGE_DOWNLOADS_NEWS, PageDownload, PageDownloadState, ProbeFrameStatus,
};
use cef::{rc::Rc as _, *};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// How many finished ones stay in the list.
const FINISHED: usize = 20;
/// So many may be on their way at a time.
const RUNNING: usize = 64;
/// Longer addresses, such as those that carry the file, are not listed.
const URL_BYTES: usize = 4096;

#[derive(Default)]
struct Downloads {
    folder: Option<PathBuf>,
    last: u64,
    all: Vec<Download>,
    /// The desktop was told and has not looked since.
    told: bool,
}

struct Download {
    shown: PageDownload,
    page: u64,
    /// Chromium's number of it.
    chromium: u32,
    running: Option<DownloadItemCallback>,
    cancelled: bool,
}

thread_local! {
    static DOWNLOADS: RefCell<Downloads> = RefCell::default();
}

fn changed() {
    let told = DOWNLOADS.with_borrow_mut(|downloads| std::mem::replace(&mut downloads.told, true));
    if !told {
        announce(PAGE_DOWNLOADS_NEWS);
    }
}

pub(in super::super) fn save_in(folder: PathBuf) {
    DOWNLOADS.with_borrow_mut(|downloads| downloads.folder = Some(folder));
}

pub(in super::super) fn list() -> Vec<PageDownload> {
    DOWNLOADS.with_borrow_mut(|downloads| {
        downloads.told = false;
        downloads
            .all
            .iter()
            .map(|download| download.shown.clone())
            .collect()
    })
}

pub(in super::super) fn cancel(id: u64) -> Result<(), ProbeFrameStatus> {
    // Chromium reports the end while this runs.
    let running = DOWNLOADS.with_borrow_mut(|downloads| {
        let download = downloads
            .all
            .iter_mut()
            .find(|download| {
                download.shown.id == id && download.shown.state == PageDownloadState::Progressing
            })
            .ok_or(ProbeFrameStatus::Stale)?;
        // One that has only begun ends with its first report.
        download.cancelled = true;
        Ok(download.running.clone())
    });
    if let Some(running) = running? {
        running.cancel();
    }
    Ok(())
}

/// Whether files of this page are on their way.
pub(super) fn running(page: u64) -> bool {
    DOWNLOADS.with_borrow(|downloads| {
        downloads.all.iter().any(|download| {
            download.page == page && download.shown.state == PageDownloadState::Progressing
        })
    })
}

/// Chromium reports nothing more of what this page downloads.
pub(super) fn page_ended(page: u64) {
    let lost = DOWNLOADS.with_borrow_mut(|downloads| {
        let mut lost = false;
        for download in &mut downloads.all {
            if download.page == page && download.shown.state == PageDownloadState::Progressing {
                download.shown.state = PageDownloadState::Interrupted;
                download.running = None;
                lost = true;
            }
        }
        lost
    });
    if lost {
        changed();
    }
}

/// Short enough for a file system, with its extension.
fn shortened(name: &str) -> String {
    const BYTES: usize = 200;
    if name.len() <= BYTES {
        return name.to_owned();
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| extension.len() <= 16)
        .map_or_else(String::new, |extension| format!(".{extension}"));
    let mut end = BYTES - extension.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &name[..end])
}

/// A new name in `folder` for a file a site calls `name`.
fn place(folder: &Path, name: &str) -> (String, PathBuf) {
    let name = shortened(&safe_name(name));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let path = (now..)
        .map(|number| folder.join(format!("{number}-{name}")))
        .find(|path| path.symlink_metadata().is_err())
        .expect("some number is free");
    (name, path)
}

/// What a report leads to.
enum After {
    /// With what ends it, when the person did not want it.
    Runs(Option<DownloadItemCallback>),
    /// The page it came from.
    Ended(u64),
}

impl Downloads {
    fn start(&mut self, page: u64, slot: u64, item: &DownloadItem, name: &str) -> Option<String> {
        let running = |download: &&Download| download.running.is_some();
        if self.all.iter().filter(running).count() >= RUNNING {
            return None;
        }
        let (filename, path) = place(self.folder.as_deref()?, name);
        let path = path.to_str()?.to_owned();
        self.last += 1;
        let web = |url: &String| {
            url.len() <= URL_BYTES && (url.starts_with("http://") || url.starts_with("https://"))
        };
        // What a page made itself has the address of the page.
        let url = Some(text(Some(&CefString::from(&item.url()))))
            .filter(web)
            .or_else(|| Some(get(page)?.state().address.clone()).filter(web))
            .unwrap_or_default();
        self.all.push(Download {
            shown: PageDownload {
                id: self.last,
                slot,
                url,
                filename,
                path: path.clone(),
                received: 0,
                total: 0,
                state: PageDownloadState::Progressing,
            },
            page,
            chromium: item.id(),
            running: None,
            cancelled: false,
        });
        Some(path)
    }

    fn update(
        &mut self,
        item: &DownloadItem,
        callback: Option<DownloadItemCallback>,
    ) -> Option<After> {
        let download = self.all.iter_mut().find(|download| {
            download.chromium == item.id() && download.shown.state == PageDownloadState::Progressing
        })?;
        let shown = &mut download.shown;
        let bytes = |bytes: i64| u64::try_from(bytes).unwrap_or(0);
        shown.received = bytes(item.received_bytes());
        shown.total = bytes(item.total_bytes());
        shown.state = if item.is_complete() == 1 {
            PageDownloadState::Completed
        } else if item.is_canceled() == 1 || download.cancelled && item.is_in_progress() == 0 {
            PageDownloadState::Cancelled
        } else if item.is_interrupted() == 1 {
            PageDownloadState::Interrupted
        } else {
            let cancel = download.cancelled && download.running.is_none();
            download.running = callback;
            return Some(After::Runs(
                cancel.then(|| download.running.clone()).flatten(),
            ));
        };
        download.running = None;
        let page = download.page;
        self.forget_old();
        Some(After::Ended(page))
    }

    fn forget_old(&mut self) {
        let finished = |download: &Download| download.shown.state != PageDownloadState::Progressing;
        let mut extra = self
            .all
            .iter()
            .filter(|download| finished(download))
            .count()
            .saturating_sub(FINISHED);
        self.all.retain(|download| {
            let goes = extra > 0 && finished(download);
            extra -= usize::from(goes);
            !goes
        });
    }
}

wrap_download_handler! {
    pub(super) struct Saves {
        page: u64,
    }

    impl DownloadHandler {
        /// The preview of a PDF only shows it.
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> std::os::raw::c_int {
            get(self.page).is_some_and(|page| page.state().pdf.is_none()).into()
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> std::os::raw::c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else {
                return 0;
            };
            let slot = |key| get(key).and_then(|page| page.state().slot);
            // A link that opens a new page for a file: the page never comes.
            let opener = || slot(super::opened::opener(self.page)?.key);
            let Some(slot) = slot(self.page).or_else(opener) else {
                return 0;
            };
            let name = text(suggested_name);
            let path = DOWNLOADS
                .with_borrow_mut(|downloads| downloads.start(self.page, slot, item, &name));
            // Without an answer Chromium drops it.
            let Some(path) = path else { return 0 };
            changed();
            callback.cont(Some(&path.as_str().into()), 0);
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let after = DOWNLOADS
                .with_borrow_mut(|downloads| downloads.update(item, callback.cloned()));
            changed();
            let page = match after {
                Some(After::Ended(page)) => page,
                Some(After::Runs(Some(unwanted))) => return unwanted.cancel(),
                _ => return,
            };
            // Its tab was closed while it ran, or it never was a page.
            let over = get(page).is_some_and(|page| {
                let state = page.state();
                state.slot.is_none() && (state.address.is_empty() || !page.is_opened())
            });
            if over && !running(page) {
                super::close(page);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_stays_in_its_folder_and_replaces_nothing() {
        let folder = std::env::temp_dir().join(format!("cate-downloads-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["../../a.txt", "/etc/a.txt", "a/../a.txt"] {
            let (shown, path) = place(&folder, name);
            assert_eq!(path.parent(), Some(folder.as_path()), "{name}");
            assert!(!shown.contains('/'), "{shown}");
        }
        let (_, first) = place(&folder, "a.txt");
        std::fs::write(&first, "first").unwrap();
        let (shown, second) = place(&folder, "a.txt");
        assert_eq!(shown, "a.txt");
        assert_ne!(first, second);
        let long = format!("{}.tar", "ä".repeat(300));
        let (shown, path) = place(&folder, &long);
        assert!(shown.len() <= 200 && shown.ends_with(".tar"), "{shown}");
        std::fs::write(path, "").unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
