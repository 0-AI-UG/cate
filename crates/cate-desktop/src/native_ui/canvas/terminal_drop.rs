//! Files dropped on a terminal paste their shell-escaped paths at the
//! prompt, as the legacy terminal did. A local workspace's shell names the
//! dropped files where they are; for a remote workspace the worker first
//! copies them into the workspace's `.cate/tmp` and pastes those paths.
//! Rows dragged from the Files tree paste their workspace paths.

use super::{TerminalSurface, WorkspaceCanvas};
use crate::native_ui::{
    files::FilesDrag, terminal_keys::TerminalInput, terminal_paths::shell_words, worker::Request,
};
use cate_desktop::DesktopWorkspace;
use std::path::PathBuf;

impl WorkspaceCanvas {
    /// True when the drop was pasted into the terminal.
    pub(super) fn drop_on_terminal(
        &self,
        surface: &TerminalSurface,
        paths: &[PathBuf],
        writable: bool,
    ) -> bool {
        if !writable || paths.is_empty() {
            return false;
        }
        if !matches!(self.folder, DesktopWorkspace::Local(_)) {
            return self
                .requests
                .try_send(Request::DropOnTerminal {
                    folder: self.folder.clone(),
                    panel: surface.panel.clone(),
                    cursor: surface.frame.cursor.clone(),
                    paths: paths.to_vec(),
                })
                .is_ok();
        }
        let Some(input) = terminal_paste(paths).and_then(TerminalInput::paste_text) else {
            return false;
        };
        self.requests
            .try_send(Request::TerminalInput {
                panel: surface.panel.clone(),
                cursor: surface.frame.cursor.clone(),
                input,
            })
            .is_ok()
    }
}

impl WorkspaceCanvas {
    /// Rows dragged from the workspace's Files tree paste their paths (the
    /// files are already where the shell runs; legacy pasted its own
    /// workspace's paths as they are). True when pasted.
    pub(super) fn drop_files_rows(
        &self,
        surface: &TerminalSurface,
        drag: &FilesDrag,
        writable: bool,
    ) -> bool {
        let Some(input) = drag
            .paths()
            .filter(|_| writable)
            .and_then(|paths| shell_words(paths.iter().map(String::as_str)))
            .and_then(TerminalInput::paste_text)
        else {
            return false;
        };
        self.requests
            .try_send(Request::TerminalInput {
                panel: surface.panel.clone(),
                cursor: surface.frame.cursor.clone(),
                input,
            })
            .is_ok()
    }
}

/// The dropped paths as one space-separated, shell-escaped string; none when
/// a path is not Unicode text a shell line can carry (a control character
/// such as a newline would run the line before the person sees it).
fn terminal_paste(paths: &[PathBuf]) -> Option<String> {
    shell_words(
        paths
            .iter()
            .map(|path| path.to_str())
            .collect::<Option<Vec<_>>>()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_drops_paste_their_own_paths() {
        let paths = [
            PathBuf::from("/tmp/plain-file_1.txt"),
            PathBuf::from("/tmp/with space.txt"),
        ];
        assert_eq!(
            terminal_paste(&paths).unwrap(),
            "/tmp/plain-file_1.txt '/tmp/with space.txt'"
        );
        assert_eq!(terminal_paste(&[]), None);
        assert_eq!(terminal_paste(&[PathBuf::from("/tmp/a\nb")]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_text_pastes_nothing() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let paths = [
            PathBuf::from("/tmp/ok"),
            PathBuf::from(OsStr::from_bytes(b"/tmp/\xff")),
        ];
        assert_eq!(terminal_paste(&paths), None);
    }
}

#[cfg(test)]
mod phase2_terminal_drop_format;
