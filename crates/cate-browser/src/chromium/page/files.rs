//! The files the person gives to pages: chosen, dropped or pasted. Pages only
//! get copies in a folder of the host.
use super::{Page, host};
use cate_protocol::browser_host::{PageFilesUse, ProbeFrameStatus};
use cef::{
    DragOperationsMask, ImplBrowser, ImplBrowserHost, ImplDragData, ImplFrame, MouseEvent,
    drag_data_create, sys::cef_drag_operations_mask_t as Operations,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// What the next press that pastes finds.
pub(super) enum Lent {
    Files(Vec<PathBuf>),
    Picture(PathBuf),
}

/// Files over the page, and whether it would take them.
pub(super) struct Dropping {
    paths: Vec<PathBuf>,
    pub(super) offered: DragOperationsMask,
}

/// How long the page has to say whether it takes what was let go.
const TAKES_WITHIN_MILLIS: i64 = 100;

/// As Electron and unlike Chromium by itself, a page is not asked to open a
/// file it did not take: it hears the drag leave it. The listener joins while
/// the event is on its way, so it runs after every one of the page. A file
/// field takes files without a listener.
const REFUSES_WHAT_NOBODY_TAKES: &str = "(() => {
    const refuse = (event) => {
        const to = event.composedPath()[0];
        if (event.defaultPrevented || !event.dataTransfer.types.includes('Files')) return;
        if (to instanceof HTMLInputElement && to.type === 'file') return;
        event.preventDefault();
        event.dataTransfer.dropEffect = 'none';
    };
    if (window.cateRefusesFiles) return;
    Object.defineProperty(window, 'cateRefusesFiles', { value: true });
    addEventListener('dragover', () => addEventListener('dragover', refuse, { once: true }), true);
})()";

fn copy() -> DragOperationsMask {
    Operations::DRAG_OPERATION_COPY.into()
}

impl Page {
    pub(in super::super) fn give_files(
        &self,
        navigation: u64,
        used: PageFilesUse,
        at: (u16, u16),
        folder: &Path,
        files: Vec<(String, Vec<u8>)>,
    ) -> Result<(), ProbeFrameStatus> {
        let browser = self.current(navigation)?;
        let host = browser.host().ok_or(ProbeFrameStatus::Unavailable)?;
        let unavailable = |_| ProbeFrameStatus::Unavailable;
        if used == PageFilesUse::Leave {
            if self.keys.borrow_mut().dropping.take().is_some() {
                host.drag_target_drag_leave();
            }
            return Ok(());
        }
        if files.is_empty() {
            return Err(ProbeFrameStatus::Stale);
        }
        if matches!(used, PageFilesUse::Paste | PageFilesUse::PastePicture) {
            let mut paths = store(folder, files).map_err(unavailable)?;
            *self.lent.borrow_mut() = Some(if used == PageFilesUse::Paste {
                Lent::Files(paths)
            } else {
                Lent::Picture(paths.swap_remove(0))
            });
            return Ok(());
        }
        let (x, y) = self.at(at.0, at.1)?;
        let at = MouseEvent { x, y, modifiers: 0 };
        if self.keys.borrow().dropping.is_none() {
            // The page may read them once they are dropped, at these paths.
            let names = files.iter().map(|(name, _)| (name.clone(), Vec::new()));
            let paths = store(folder, names.collect()).map_err(unavailable)?;
            let mut data = drag_data_create().ok_or(ProbeFrameStatus::Unavailable)?;
            for (path, (name, _)) in paths.iter().zip(&files) {
                data.add_file(
                    Some(&path.to_string_lossy().as_ref().into()),
                    Some(&name.as_str().into()),
                );
            }
            self.keys.borrow_mut().dropping = Some(Dropping {
                paths,
                offered: Operations::DRAG_OPERATION_NONE.into(),
            });
            if let Some(frame) = browser.main_frame() {
                frame.execute_java_script(Some(&REFUSES_WHAT_NOBODY_TAKES.into()), None, 0);
            }
            host.drag_target_drag_enter(Some(&mut data), Some(&at), copy());
        }
        host.drag_target_drag_over(Some(&at), copy());
        if used == PageFilesUse::Drop {
            if let Some(dropping) = &self.keys.borrow().dropping {
                for (path, (_, bytes)) in dropping.paths.iter().zip(&files) {
                    std::fs::write(path, bytes).map_err(unavailable)?;
                }
            }
            let key = self.key;
            super::super::post_later(TAKES_WITHIN_MILLIS, move || {
                if let Some(page) = super::get(key) {
                    page.let_go(at.x, at.y);
                }
            });
        }
        Ok(())
    }

    /// Drops the files, or takes them away again from a page that does not
    /// take them there. Chromium leaves that to the program around it.
    fn let_go(&self, x: i32, y: i32) {
        let Some(dropping) = self.keys.borrow_mut().dropping.take() else {
            return;
        };
        let Some(host) = self.browser().and_then(|browser| browser.host()) else {
            return;
        };
        if dropping.offered == Operations::DRAG_OPERATION_NONE.into() {
            host.drag_target_drag_leave();
        } else {
            host.drag_target_drop(Some(&MouseEvent { x, y, modifiers: 0 }));
        }
    }

    /// Puts what the person pastes where the page finds it.
    pub(super) fn lend(&self, text: Option<&str>) {
        match self.lent.borrow_mut().take() {
            Some(Lent::Files(paths)) => host().lend_files(&paths),
            Some(Lent::Picture(path)) => host().lend_picture(&path),
            None => host().set_pasteboard(text),
        }
    }
}

pub(super) fn store(folder: &Path, files: Vec<(String, Vec<u8>)>) -> std::io::Result<Vec<PathBuf>> {
    /// Counts what this host got. The first time removes the files of the
    /// hosts before it.
    static TIMES: AtomicU64 = AtomicU64::new(0);
    let time = TIMES.fetch_add(1, Ordering::Relaxed);
    if time == 0 {
        let _ = std::fs::remove_dir_all(folder);
    }
    let folder = folder.join(time.to_string());
    let mut paths = Vec::with_capacity(files.len());
    for (index, (name, bytes)) in files.into_iter().enumerate() {
        // Each file keeps its own name in its own folder.
        let directory = folder.join(index.to_string());
        std::fs::create_dir_all(&directory)?;
        let path = directory.join(safe_name(&name));
        std::fs::write(&path, bytes)?;
        paths.push(path);
    }
    Ok(paths)
}

/// The file's last path component without separators or a leading dot.
pub(super) fn safe_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.trim_start_matches('.');
    if name.is_empty() {
        "file".into()
    } else {
        name.chars().filter(|c| !c.is_control()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_file_names_stay_inside_their_folder() {
        assert_eq!(safe_name("report.pdf"), "report.pdf");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(".hidden"), "hidden");
        assert_eq!(safe_name("a\\b.txt"), "b.txt");
        assert_eq!(safe_name(""), "file");
    }
}
