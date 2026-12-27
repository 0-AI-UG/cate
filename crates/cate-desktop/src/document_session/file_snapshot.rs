use super::{LocalDocumentSession, ResourceEndpoint, download_to};
use cate_client::{FileBulkFetch, FileConnectionIssue, FileReadId};
use cate_protocol::file_rpc::{FilePath, FileSourcePage, MAX_FILE_READ_BYTES};
use std::{future::Future, io, pin::Pin, sync::Arc};
use tokio::{fs::File, io::AsyncSeekExt};

pub(super) enum FileSink {
    Pending(File),
    Receiving,
    Ready(u64, File),
}

pub(super) enum ReceivedFile {
    Bytes(Vec<u8>),
    Snapshot(File),
}

pub(super) type FileDownload = Pin<Box<dyn Future<Output = io::Result<ReceivedFile>> + Send>>;

impl LocalDocumentSession {
    pub(crate) fn read_file_to_snapshot(
        &mut self,
        path: FilePath,
        observed: Option<FileSourcePage>,
        file: File,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.file_sink.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        let read = self.read_file_owned_with_source(path, MAX_FILE_READ_BYTES, observed)?;
        self.file_sink = Some((read, FileSink::Pending(file)));
        Ok(read)
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) fn read_pdf_to_snapshot(
        &mut self,
        path: FilePath,
        observed: FileSourcePage,
        file: File,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.file_sink.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        let read = self.files.read_pdf_owned(path, observed)?;
        self.file_sink = Some((read, FileSink::Pending(file)));
        Ok(read)
    }

    pub(crate) fn take_file_snapshot(&mut self, read: FileReadId) -> Option<(u64, File)> {
        if !matches!(&self.file_sink, Some((owner, FileSink::Ready(..))) if *owner == read) {
            return None;
        }
        let Some((_, FileSink::Ready(length, file))) = self.file_sink.take() else {
            unreachable!("checked ready file snapshot");
        };
        Some((length, file))
    }

    pub(super) fn download_file(
        &mut self,
        fetch: &FileBulkFetch,
        resources: &Arc<ResourceEndpoint>,
    ) -> FileDownload {
        let sink = self
            .file_sink
            .as_mut()
            .filter(|(owner, _)| *owner == fetch.read);
        if sink.is_none() && fetch.requires_sink() {
            return Box::pin(std::future::ready(Err(io::Error::other(
                "PDF capture requires its owned file sink",
            ))));
        }
        let resources = resources.clone();
        let declaration = self.declaration.clone().expect("connected declaration");
        let handle = fetch.handle.clone();
        let limit = u64::from(fetch.max_bytes());
        match sink {
            Some((_, state)) => {
                let FileSink::Pending(file) = std::mem::replace(state, FileSink::Receiving) else {
                    unreachable!("the current fetch is taken once");
                };
                Box::pin(async move {
                    let mut file =
                        download_to(resources, declaration, handle, file, limit, |_| {}).await?;
                    file.rewind().await?;
                    Ok(ReceivedFile::Snapshot(file))
                })
            }
            None => Box::pin(async move {
                download_to(resources, declaration, handle, Vec::new(), limit, |_| {})
                    .await
                    .map(ReceivedFile::Bytes)
            }),
        }
    }

    pub(super) fn finish_file_download(
        &mut self,
        fetch: &FileBulkFetch,
        result: io::Result<ReceivedFile>,
    ) -> Result<(), FileConnectionIssue> {
        match result {
            Ok(ReceivedFile::Bytes(bytes)) => {
                self.files.complete_bulk_fetch(fetch, bytes)?;
            }
            Ok(ReceivedFile::Snapshot(file)) => {
                if let Some((owner, state @ FileSink::Receiving)) = self.file_sink.as_mut()
                    && *owner == fetch.read
                    && self.files.complete_bulk_fetch_to_sink(fetch)
                {
                    *state = FileSink::Ready(fetch.handle.descriptor.length, file);
                }
            }
            Err(_) => self.files.fail_bulk_fetch(fetch),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::ClientId;
    use cate_protocol::{
        BulkDescriptor, BulkHandle, BulkTicket, ClientDeclaration, Message, RpcMethod, VersionInfo,
        file_rpc as rpc,
    };
    use cate_test_support::TestRun;
    use cate_transport::{BulkChannel, BulkTransferLimits, LocalListener, NegotiatedConnection};
    use std::{future::pending, path::Path, time::Duration};
    use tokio::{io::AsyncReadExt, time::Instant};

    #[tokio::test]
    async fn listed_pdf_uses_the_exact_unlinked_sink_above_the_ordinary_read_limit() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let socket = fixture.root().join("bulk.sock");
        let listener = LocalListener::bind(&socket).unwrap();
        let resources = Arc::new(ResourceEndpoint::Local(socket.into()));
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![3],
            name: "PDF snapshot fixture".into(),
            features: vec![],
        };
        let mut session = LocalDocumentSession::new(ClientId::new("pdf-snapshot-fixture").unwrap());
        session.declaration = Some(declaration.clone());
        let attachment = session.files.attach().unwrap();
        let header = b"%PDF-";
        let length = u64::from(MAX_FILE_READ_BYTES) + 1;
        let body_length = length - header.len() as u64;
        let bytes = std::io::Read::chain(
            header.as_slice(),
            std::io::Read::take(std::io::repeat(0x7b), body_length),
        );
        let (_, sha256) = cate_foundation::sha256_reader(bytes).unwrap();
        let handle = BulkHandle {
            ticket: BulkTicket::from_bytes([8; 16]),
            descriptor: BulkDescriptor {
                id: 1,
                length,
                sha256,
            },
        };
        let observed = FileSourcePage {
            listing: 1,
            page: 1,
        };
        let path = FilePath::UnixBytes(b"capture.pdf".to_vec());
        let file = cate_foundation::open_unlinked_file(fixture.root()).unwrap();
        let read = session
            .read_pdf_to_snapshot(path.clone(), observed, File::from_std(file))
            .unwrap();
        assert!(session.take_file_snapshot(read).is_none());
        let requests = session.files.take_requests().unwrap();
        let [request] = requests.as_slice() else {
            panic!("expected one PDF capture request");
        };
        let Message::Request { id, method, params } = &request.message else {
            panic!("expected PDF capture request");
        };
        assert_eq!(method, rpc::CAPTURE_PDF);
        let capture = rpc::CapturePdf::decode_params(params.clone()).unwrap();
        assert_eq!((capture.path, capture.observed), (path, observed));
        session
            .files
            .receive(
                attachment,
                Message::Response {
                    id: *id,
                    reply: rpc::CapturePdf::reply(&handle).unwrap(),
                },
            )
            .unwrap();
        let fetch = session.files.take_bulk_fetch().unwrap();
        assert_eq!(fetch.read, read);
        assert!(fetch.requires_sink());
        assert_eq!(fetch.max_bytes(), rpc::MAX_FILE_PDF_CAPTURE_BYTES);

        let owned_sink = session.file_sink.take();
        let missing_sink = session.download_file(&fetch, &resources).await;
        assert!(matches!(missing_sink, Err(error)
            if error.to_string() == "PDF capture requires its owned file sink"));
        session.file_sink = owned_sink;
        let send = async {
            let deadline = Instant::now() + Duration::from_secs(5);
            let (connection, received) = NegotiatedConnection::accept_bulk(
                listener.accept().await.unwrap(),
                VersionInfo::default(),
                &declaration,
                deadline,
            )
            .await
            .unwrap();
            assert_eq!(received, handle);
            let (reader, writer) = connection.into_parts();
            let source = header
                .as_slice()
                .chain(tokio::io::repeat(0x7b).take(body_length));
            BulkChannel::from_parts(reader, writer)
                .unwrap()
                .send(
                    source,
                    handle.descriptor.clone(),
                    BulkTransferLimits {
                        max_bytes: u64::from(rpc::MAX_FILE_PDF_CAPTURE_BYTES),
                        idle_timeout: Duration::from_secs(5),
                    },
                    pending(),
                )
                .await
                .unwrap();
        };
        let receive = session.download_file(&fetch, &resources);
        let (_, received) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(send, receive)
        })
        .await
        .unwrap();
        assert!(matches!(&received, Ok(ReceivedFile::Snapshot(_))));
        session.finish_file_download(&fetch, received).unwrap();
        let (verified_length, mut snapshot) = session.take_file_snapshot(read).unwrap();
        assert_eq!(verified_length, length);
        assert_eq!(snapshot.metadata().await.unwrap().len(), length);
        let mut raw = [0; 5];
        snapshot.read_exact(&mut raw).await.unwrap();
        assert_eq!(&raw, header);
        snapshot.rewind().await.unwrap();
        assert_eq!(
            cate_foundation::sha256_reader(snapshot.into_std().await).unwrap(),
            (length, sha256)
        );
        assert!(session.take_file_snapshot(read).is_none());
        assert!(session.take_file_result_for(read).is_none());
        let releases = session.files.take_requests().unwrap();
        let [release] = releases.as_slice() else {
            panic!("expected one PDF release request");
        };
        let Message::Request { method, params, .. } = &release.message else {
            panic!("expected PDF release request");
        };
        assert_eq!(method, rpc::RELEASE);
        assert_eq!(rpc::Release::decode_params(params.clone()).unwrap(), handle);
    }
}
