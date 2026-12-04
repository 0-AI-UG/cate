//! Read-only view of one Editor panel's file. Legacy mobile showed the file an
//! Editor panel holds; this view reads one immutable capture through the
//! runtime's file service when the app opens the panel. It never writes.

use cate_client::{
    FileAttachment, FileBulkFetch, FileConnection, FileConnectionIssue, FileReadFailure, FileReadId,
};
use cate_model::{FilePath, Panel, PanelId};
use cate_protocol::{Message, RpcErrorCode};

/// Largest file the phone reads for display.
pub const MAX_MOBILE_FILE_BYTES: u32 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MobileFileContent {
    Loading,
    Text(String),
    Binary,
    /// The Editor panel holds no file.
    NoFile,
    /// The file is in a linked checkout, which this view does not read.
    LinkedCheckout,
    TooLarge,
    Failed(String),
}

struct View {
    id: u64,
    panel: PanelId,
    path: Option<FilePath>,
    read: Option<FileReadId>,
    started: bool,
    content: MobileFileContent,
}

#[derive(Default)]
pub(super) struct MobileFileView {
    connection: FileConnection,
    attachment: Option<FileAttachment>,
    view: Option<View>,
    next_view: u64,
}

pub fn display_path(path: &FilePath) -> String {
    match path {
        FilePath::Utf8(path) => path.clone(),
        FilePath::UnixBytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        FilePath::WindowsUtf16(units) => String::from_utf16_lossy(units),
    }
}

impl MobileFileView {
    pub(super) fn attach(&mut self) -> Result<(), FileConnectionIssue> {
        self.attachment = Some(self.connection.attach()?);
        if let Some(view) = self.view.as_mut()
            && view.content == MobileFileContent::Loading
        {
            view.read = None;
            view.started = false;
        }
        Ok(())
    }

    pub(super) fn connection_lost(&mut self) {
        if let Some(attachment) = self.attachment.take() {
            self.connection.connection_lost(attachment);
        }
        if let Some(view) = self.view.as_mut()
            && view.content == MobileFileContent::Loading
        {
            view.read = None;
            view.started = false;
        }
    }

    /// Shows `panel`'s file in place of any file shown before.
    pub(super) fn open(&mut self, id: PanelId, panel: &Panel) -> Option<u64> {
        let view = self.next_view.checked_add(1)?;
        self.close_current();
        self.next_view = view;
        let (path, content) = match (panel.editor_file_path(), &panel.worktree) {
            (None, _) => (None, MobileFileContent::NoFile),
            (Some(_), Some(_)) => (None, MobileFileContent::LinkedCheckout),
            (Some(path), None) => (Some(path), MobileFileContent::Loading),
        };
        self.view = Some(View {
            id: view,
            panel: id,
            path,
            read: None,
            started: false,
            content,
        });
        Some(view)
    }

    pub(super) fn panel(&self) -> Option<&PanelId> {
        self.view.as_ref().map(|view| &view.panel)
    }

    pub(super) fn snapshot(&self, view: u64) -> Option<(Option<String>, &MobileFileContent)> {
        self.view
            .as_ref()
            .filter(|current| current.id == view)
            .map(|view| (view.path.as_ref().map(display_path), &view.content))
    }

    pub(super) fn close(&mut self, view: u64) -> bool {
        if self.view.as_ref().is_none_or(|current| current.id != view) {
            return false;
        }
        self.close_current();
        true
    }

    fn close_current(&mut self) {
        if let Some(read) = self.view.take().and_then(|view| view.read) {
            self.connection.cancel_read(read);
        }
    }

    pub(super) fn take_requests(&mut self) -> Vec<Message> {
        if self.attachment.is_none() {
            return Vec::new();
        }
        if let Some(view) = self.view.as_mut()
            && !view.started
            && !self.connection.busy()
            && let Some(path) = view.path.clone()
        {
            view.started = true;
            match self.connection.read(path, MAX_MOBILE_FILE_BYTES) {
                Ok(read) => view.read = Some(read),
                Err(issue) => view.content = MobileFileContent::Failed(issue.to_string()),
            }
        }
        match self.connection.take_requests() {
            Ok(outbound) => outbound.into_iter().map(|out| out.message).collect(),
            Err(issue) => {
                self.fail(issue);
                Vec::new()
            }
        }
    }

    pub(super) fn receive(&mut self, message: Message) {
        let Some(attachment) = self.attachment else {
            return;
        };
        if let Err(issue) = self.connection.receive(attachment, message) {
            self.fail(issue);
        }
        self.collect();
    }

    pub(super) fn expire(&mut self, id: u64) {
        let Some(attachment) = self.attachment else {
            return;
        };
        if let Err(issue) = self.connection.request_expired(attachment, id) {
            self.fail(issue);
        }
        self.collect();
    }

    pub(super) fn take_bulk_fetch(&mut self) -> Option<FileBulkFetch> {
        self.connection.take_bulk_fetch()
    }

    pub(super) fn complete_bulk_fetch(&mut self, fetch: &FileBulkFetch, bytes: Option<Vec<u8>>) {
        match bytes {
            Some(bytes) => {
                if let Err(issue) = self.connection.complete_bulk_fetch(fetch, bytes) {
                    self.connection.fail_bulk_fetch(fetch);
                    self.fail(issue);
                }
            }
            None => self.connection.fail_bulk_fetch(fetch),
        }
        self.collect();
    }

    fn fail(&mut self, issue: FileConnectionIssue) {
        if let Some(view) = self.view.as_mut()
            && view.content == MobileFileContent::Loading
        {
            view.content = MobileFileContent::Failed(issue.to_string());
        }
    }

    fn collect(&mut self) {
        let Some(view) = self.view.as_mut() else {
            return;
        };
        let Some(read) = view.read else {
            return;
        };
        let Some(result) = self.connection.take_result_for(read) else {
            return;
        };
        view.read = None;
        view.content = match result.result {
            Ok(bytes) if bytes.bytes.contains(&0) => MobileFileContent::Binary,
            Ok(bytes) => match String::from_utf8(bytes.bytes) {
                Ok(text) => MobileFileContent::Text(text),
                Err(_) => MobileFileContent::Binary,
            },
            Err(FileReadFailure::Remote(error))
                if error.code == RpcErrorCode::ResourceExhausted =>
            {
                MobileFileContent::TooLarge
            }
            Err(FileReadFailure::Remote(error)) => MobileFileContent::Failed(error.message),
            Err(failure) => MobileFileContent::Failed(format!("{failure:?}")),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{PanelKind, WorktreeId};
    use cate_protocol::{
        BulkDescriptor, BulkHandle, BulkTicket, Reply, RpcError, RpcMethod,
        file_rpc::{self as rpc, FileReadRequest},
    };

    fn editor(path: Option<&str>, worktree: Option<&str>) -> Panel {
        Panel {
            kind: PanelKind::Editor,
            title: "notes.md".into(),
            canvas: None,
            worktree: worktree.map(|id| WorktreeId::new(id).unwrap()),
            fields: path
                .map(|path| {
                    [(
                        "filePath".to_owned(),
                        serde_json::to_value(FilePath::Utf8(path.into())).unwrap(),
                    )]
                    .into_iter()
                    .collect()
                })
                .unwrap_or_default(),
        }
    }

    fn read_request(files: &mut MobileFileView) -> (u64, FileReadRequest) {
        let mut requests = files.take_requests();
        assert_eq!(requests.len(), 1);
        let Message::Request { id, method, params } = requests.remove(0) else {
            panic!("expected a file read");
        };
        assert_eq!(method, rpc::READ);
        (id, rpc::Read::decode_params(params).unwrap())
    }

    const NOTES: &[u8] = b"# Notes\nread only\n";
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0];
    const EXPECTED: &[u8] = b"expected";

    /// SHA-256 digests of the fixture contents (`shasum -a 256`).
    fn digest(bytes: &[u8]) -> [u8; 32] {
        match bytes {
            NOTES => [
                0xd3, 0xf9, 0xce, 0x03, 0x1a, 0x88, 0x55, 0x60, 0x74, 0xef, 0x6a, 0x9a, 0x0d, 0x91,
                0x82, 0x09, 0x62, 0x85, 0xcb, 0xd2, 0x5e, 0x96, 0x70, 0x64, 0x07, 0xd0, 0x7c, 0xb6,
                0xda, 0xaa, 0x11, 0xea,
            ],
            PNG => [
                0xad, 0x91, 0x23, 0x5e, 0x88, 0x22, 0x92, 0x46, 0x98, 0x12, 0xe1, 0x6d, 0xa0, 0xb8,
                0xfc, 0x77, 0x07, 0x5a, 0x7c, 0x6d, 0x6f, 0x87, 0x60, 0xc2, 0x4b, 0xe1, 0x4a, 0x5c,
                0x79, 0x25, 0x08, 0xcf,
            ],
            EXPECTED => [
                0xce, 0xa2, 0x3d, 0xd4, 0xb8, 0x7e, 0x8b, 0x00, 0xd1, 0x9f, 0xb9, 0xcc, 0xaa, 0xef,
                0x93, 0xe9, 0x73, 0x53, 0xc7, 0x35, 0x3e, 0x20, 0x70, 0xf3, 0xba, 0xf0, 0x5a, 0xeb,
                0x39, 0x95, 0xdf, 0xf4,
            ],
            _ => panic!("no fixture digest"),
        }
    }

    fn handle(bytes: &[u8]) -> BulkHandle {
        BulkHandle {
            ticket: BulkTicket::from_bytes([7; 16]),
            descriptor: BulkDescriptor {
                id: 1,
                length: bytes.len() as u64,
                sha256: digest(bytes),
            },
        }
    }

    #[test]
    fn reads_the_editor_file_once_and_releases_its_capture() {
        let mut files = MobileFileView::default();
        files.attach().unwrap();
        let panel = PanelId::new("editor").unwrap();
        let view = files
            .open(panel.clone(), &editor(Some("docs/notes.md"), None))
            .unwrap();
        let (id, request) = read_request(&mut files);
        assert_eq!(request.path, FilePath::Utf8("docs/notes.md".into()));
        assert_eq!(request.max_bytes, MAX_MOBILE_FILE_BYTES);
        assert_eq!(
            files.snapshot(view),
            Some((Some("docs/notes.md".into()), &MobileFileContent::Loading))
        );
        let text = NOTES;
        files.receive(Message::Response {
            id,
            reply: rpc::Read::reply(&handle(text)).unwrap(),
        });
        let fetch = files.take_bulk_fetch().unwrap();
        assert!(files.take_bulk_fetch().is_none());
        files.complete_bulk_fetch(&fetch, Some(text.to_vec()));
        assert_eq!(
            files.snapshot(view).unwrap().1,
            &MobileFileContent::Text("# Notes\nread only\n".into())
        );
        let mut release = files.take_requests();
        let Some(Message::Request { method, .. }) = release.pop() else {
            panic!("expected the capture release");
        };
        assert_eq!(method, rpc::RELEASE);
        assert!(files.close(view));
        assert!(files.snapshot(view).is_none());
    }

    #[test]
    fn reports_missing_linked_oversized_binary_and_corrupt_files_without_inventing_text() {
        let mut files = MobileFileView::default();
        files.attach().unwrap();
        let panel = PanelId::new("editor").unwrap();
        let empty = files.open(panel.clone(), &editor(None, None)).unwrap();
        assert_eq!(files.snapshot(empty).unwrap().1, &MobileFileContent::NoFile);
        assert!(files.take_requests().is_empty());
        let linked = files
            .open(panel.clone(), &editor(Some("a.rs"), Some("linked")))
            .unwrap();
        assert_eq!(
            files.snapshot(linked).unwrap().1,
            &MobileFileContent::LinkedCheckout
        );
        assert!(files.take_requests().is_empty());

        let large = files
            .open(panel.clone(), &editor(Some("big.log"), None))
            .unwrap();
        let (id, _) = read_request(&mut files);
        files.receive(Message::Response {
            id,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "too large".into(),
            }),
        });
        assert_eq!(
            files.snapshot(large).unwrap().1,
            &MobileFileContent::TooLarge
        );

        let binary = files
            .open(panel.clone(), &editor(Some("logo.png"), None))
            .unwrap();
        let (id, _) = read_request(&mut files);
        let bytes = PNG;
        files.receive(Message::Response {
            id,
            reply: rpc::Read::reply(&handle(bytes)).unwrap(),
        });
        let fetch = files.take_bulk_fetch().unwrap();
        files.complete_bulk_fetch(&fetch, Some(bytes.to_vec()));
        assert_eq!(
            files.snapshot(binary).unwrap().1,
            &MobileFileContent::Binary
        );
        // The next read waits for the released capture.
        let Some(Message::Request { id, method, .. }) = files.take_requests().pop() else {
            panic!("expected the capture release");
        };
        assert_eq!(method, rpc::RELEASE);
        files.receive(Message::Response {
            id,
            reply: rpc::Release::reply(&true).unwrap(),
        });

        let corrupt = files.open(panel, &editor(Some("a.txt"), None)).unwrap();
        let (id, _) = read_request(&mut files);
        files.receive(Message::Response {
            id,
            reply: rpc::Read::reply(&handle(EXPECTED)).unwrap(),
        });
        let fetch = files.take_bulk_fetch().unwrap();
        files.complete_bulk_fetch(&fetch, Some(b"tampered".to_vec()));
        assert!(matches!(
            files.snapshot(corrupt).unwrap().1,
            MobileFileContent::Failed(_)
        ));
    }

    #[test]
    fn a_lost_connection_reads_the_open_file_again_after_reattach() {
        let mut files = MobileFileView::default();
        files.attach().unwrap();
        let panel = PanelId::new("editor").unwrap();
        let view = files
            .open(panel, &editor(Some("src/main.rs"), None))
            .unwrap();
        let _ = read_request(&mut files);
        files.connection_lost();
        assert!(files.take_requests().is_empty());
        files.attach().unwrap();
        let (_, request) = read_request(&mut files);
        assert_eq!(request.path, FilePath::Utf8("src/main.rs".into()));
        assert_eq!(files.snapshot(view).unwrap().1, &MobileFileContent::Loading);
    }
}
