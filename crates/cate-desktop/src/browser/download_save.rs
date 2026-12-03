use crate::workspace_connection::ResourceEndpoint;
use cate_client::{BrowserDataFailure, BrowserDownloadPayload};
use cate_foundation::{fill_random, sha256_reader};
use cate_protocol::{
    BULK_CHUNK_BYTES, BulkHandle, ClientDeclaration, browser_data_rpc::MAX_DOWNLOAD_BYTES,
};
use cate_transport::BulkTransferLimits;
use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, Stat, fstat, mkdirat, open, openat, renameat_with, stat,
    statat, unlinkat,
};
use std::{
    error::Error,
    ffi::OsString,
    fmt,
    fs::File,
    future::pending,
    io::{self, Read, Seek, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Debug)]
pub enum BrowserDownloadSaveError {
    BeforePublication(io::Error),
    Published(io::Error),
    WorkerStopped(tokio::task::JoinError),
    Request(BrowserDataFailure),
    Cancelled,
    Interrupted { publication_started: bool },
}

impl fmt::Display for BrowserDownloadSaveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BeforePublication(error) => {
                write!(formatter, "could not save browser download: {error}")
            }
            Self::Published(error) => {
                write!(
                    formatter,
                    "download was published but finalization failed: {error}"
                )
            }
            Self::WorkerStopped(error) => {
                write!(formatter, "download save result is unknown: {error}")
            }
            Self::Request(error) => {
                write!(formatter, "workspace download request failed: {error:?}")
            }
            Self::Cancelled => formatter.write_str("download save cancelled before publication"),
            Self::Interrupted {
                publication_started: true,
            } => formatter.write_str(
                "download save was interrupted after publication started; check the destination",
            ),
            Self::Interrupted {
                publication_started: false,
            } => formatter.write_str("download save was interrupted before publication"),
        }
    }
}

impl Error for BrowserDownloadSaveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(match self {
            Self::BeforePublication(error) | Self::Published(error) => error,
            Self::WorkerStopped(error) => error,
            Self::Request(_) | Self::Cancelled | Self::Interrupted { .. } => return None,
        })
    }
}

/// Save to the exact destination selected by the caller. The final name is
/// published atomically and must be vacant. Once dispatched, the native write
/// completes even if the caller stops awaiting its result.
pub async fn save_browser_download(
    payload: BrowserDownloadPayload,
    destination: PathBuf,
) -> Result<(), BrowserDownloadSaveError> {
    tokio::task::spawn_blocking(move || save(payload, &destination))
        .await
        .map_err(BrowserDownloadSaveError::WorkerStopped)?
}

fn save(
    payload: BrowserDownloadPayload,
    destination: &Path,
) -> Result<(), BrowserDownloadSaveError> {
    let before = BrowserDownloadSaveError::BeforePublication;
    if !payload.record.valid()
        || payload.bytes.len() as u64 != payload.record.length
        || sha256_reader(payload.bytes.as_slice()).map_err(before)?.1 != payload.record.sha256
    {
        return Err(before(io::Error::new(
            io::ErrorKind::InvalidData,
            "download payload differs from its record",
        )));
    }

    let mut stage = StagedDownload::new(destination).map_err(before)?;
    let mut file = stage.open_payload().map_err(before)?;
    file.write_all(&payload.bytes).map_err(before)?;
    stage.publish(file, payload.record.length, payload.record.sha256)
}

pub(crate) async fn save_download_stream(
    endpoint: Arc<ResourceEndpoint>,
    declaration: ClientDeclaration,
    handle: BulkHandle,
    destination: PathBuf,
    publishing: Arc<AtomicBool>,
    timeouts: (Duration, Duration),
    report: impl FnMut(u64) + Send,
) -> Result<(), BrowserDownloadSaveError> {
    let (transfer_timeout, idle_timeout) = timeouts;
    let before = BrowserDownloadSaveError::BeforePublication;
    let (stage, file) = tokio::task::spawn_blocking(move || {
        let mut stage = StagedDownload::new(&destination)?;
        let file = stage.open_payload()?;
        Ok::<_, io::Error>((stage, file))
    })
    .await
    .map_err(BrowserDownloadSaveError::WorkerStopped)?
    .map_err(before)?;
    let mut stage = ReceivingStage(Some(stage), tokio::runtime::Handle::current());
    let descriptor = handle.descriptor.clone();
    let mut file = tokio::fs::File::from_std(file);
    file.set_max_buf_size(BULK_CHUNK_BYTES);
    let received = tokio::time::timeout(transfer_timeout, async {
        let (channel, _child) = endpoint.bulk(declaration, handle).await?;
        channel
            .receive_with_progress(
                file,
                descriptor.clone(),
                BulkTransferLimits {
                    max_bytes: MAX_DOWNLOAD_BYTES,
                    idle_timeout,
                },
                report,
                pending(),
            )
            .await
    })
    .await
    .unwrap_or_else(|_| {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "workspace bulk deadline",
        ))
    });
    let file = match received {
        Ok(file) => file.into_std().await,
        Err(error) => {
            let stage = stage.0.take();
            tokio::task::spawn_blocking(move || drop(stage))
                .await
                .map_err(BrowserDownloadSaveError::WorkerStopped)?;
            return Err(before(error));
        }
    };
    let stage = stage.0.take().expect("prepared download destination");
    publishing.store(true, Ordering::Release);
    tokio::task::spawn_blocking(move || stage.publish(file, descriptor.length, descriptor.sha256))
        .await
        .map_err(BrowserDownloadSaveError::WorkerStopped)?
}

/// Dropping an in-progress transfer cleans its private stage on a native
/// worker. An outstanding write only holds the already-open payload inode.
struct ReceivingStage(Option<StagedDownload>, tokio::runtime::Handle);

impl Drop for ReceivingStage {
    fn drop(&mut self) {
        if let Some(stage) = self.0.take() {
            self.1.spawn_blocking(move || drop(stage));
        }
    }
}

struct StagedDownload {
    parent: File,
    parent_path: PathBuf,
    leaf: OsString,
    name: String,
    directory: File,
    payload: Option<Stat>,
}

impl StagedDownload {
    fn new(destination: &Path) -> io::Result<Self> {
        let (directory_path, leaf) = destination
            .parent()
            .zip(destination.file_name())
            .filter(|(_, leaf)| {
                destination.is_absolute()
                    && destination
                        .as_os_str()
                        .as_bytes()
                        .rsplit(|&byte| byte == b'/')
                        .next()
                        == Some(leaf.as_bytes())
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected an absolute file destination",
                )
            })?;
        let parent = File::from(open(
            directory_path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let leaf = leaf.to_owned();
        let mut nonce = [0; 16];
        fill_random(&mut nonce)?;
        let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        let name = format!(".cate-download-{suffix}");
        mkdirat(&parent, &name, Mode::RWXU)?;
        let directory = File::from(openat(
            &parent,
            &name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = directory.metadata()?;
        if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o777 != 0o700
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "download staging directory must be private",
            ));
        }
        Ok(Self {
            parent,
            parent_path: directory_path.to_owned(),
            leaf,
            name,
            directory,
            payload: None,
        })
    }

    fn open_payload(&mut self) -> io::Result<File> {
        let file = File::from(openat(
            &self.directory,
            "payload",
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        self.payload = Some(fstat(&file)?);
        Ok(file)
    }

    fn publish(
        self,
        mut file: File,
        length: u64,
        digest: [u8; 32],
    ) -> Result<(), BrowserDownloadSaveError> {
        let before = BrowserDownloadSaveError::BeforePublication;
        self.check_payload(fstat(&file).map_err(io::Error::from).map_err(before)?)
            .map_err(before)?;
        file.rewind().map_err(before)?;
        if sha256_reader((&file).take(length + 1)).map_err(before)? != (length, digest) {
            return Err(before(io::Error::new(
                io::ErrorKind::InvalidData,
                "staged download differs from its record",
            )));
        }
        file.sync_all()
            .and_then(|()| self.directory.sync_all())
            .map_err(before)?;
        self.check_parent().map_err(before)?;
        self.check_payload_name(&self.directory, "payload")
            .map_err(before)?;
        renameat_with(
            &self.directory,
            "payload",
            &self.parent,
            &self.leaf,
            RenameFlags::NOREPLACE,
        )
        .map_err(io::Error::from)
        .map_err(before)?;
        self.cleanup()
            .and_then(|()| self.parent.sync_all())
            .and_then(|()| self.check_parent())
            .and_then(|()| self.check_payload_name(&self.parent, self.leaf.as_os_str()))
            .map_err(BrowserDownloadSaveError::Published)
    }

    fn check_payload_name(
        &self,
        directory: &File,
        name: impl AsRef<std::ffi::OsStr>,
    ) -> io::Result<()> {
        self.check_payload(statat(directory, name.as_ref(), AtFlags::SYMLINK_NOFOLLOW)?)
    }

    fn check_payload(&self, current: Stat) -> io::Result<()> {
        if self
            .payload
            .as_ref()
            .is_some_and(|owned| (owned.st_dev, owned.st_ino) == (current.st_dev, current.st_ino))
        {
            Ok(())
        } else {
            Err(io::Error::other("download staging payload was replaced"))
        }
    }

    fn check_parent(&self) -> io::Result<()> {
        let staged = fstat(&self.parent)?;
        let selected = stat(&self.parent_path)?;
        if (staged.st_dev, staged.st_ino) != (selected.st_dev, selected.st_ino) {
            return Err(io::Error::other(
                "download destination directory was replaced",
            ));
        }
        Ok(())
    }

    fn cleanup(&self) -> io::Result<()> {
        match statat(&self.directory, "payload", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(payload) => {
                self.check_payload(payload)?;
                unlinkat(&self.directory, "payload", AtFlags::empty())?;
            }
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        let path = match statat(&self.parent, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(path) => path,
            Err(rustix::io::Errno::NOENT) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let staged = fstat(&self.directory)?;
        if path.st_dev != staged.st_dev || path.st_ino != staged.st_ino {
            return Err(io::Error::other("download staging directory was replaced"));
        }
        unlinkat(&self.parent, &self.name, AtFlags::REMOVEDIR)?;
        Ok(())
    }
}

impl Drop for StagedDownload {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::browser_data_rpc::BrowserDownload;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink};

    fn payload(bytes: &[u8]) -> BrowserDownloadPayload {
        BrowserDownloadPayload {
            record: BrowserDownload {
                id: "a".repeat(32),
                url: "https://example.test/download".into(),
                filename: "suggested.bin".into(),
                length: bytes.len() as u64,
                sha256: sha256_reader(bytes).unwrap().1,
                completed_at: 1,
                origin: None,
            },
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn download_save_refuses_a_replaced_destination_directory() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let chosen = fixture.root().join("chosen");
        let relocated = fixture.root().join("relocated");
        let destination = chosen.join("download.bin");
        fs::create_dir(&chosen).unwrap();
        let mut stage = StagedDownload::new(&destination).unwrap();
        let mut file = stage.open_payload().unwrap();
        let bytes = b"download bytes";
        file.write_all(bytes).unwrap();

        fs::rename(&chosen, &relocated).unwrap();
        fs::create_dir(&chosen).unwrap();
        fs::write(chosen.join("keep"), b"replacement").unwrap();

        let (length, digest) = sha256_reader(bytes.as_slice()).unwrap();
        let result = stage.publish(file, length, digest);
        assert!(matches!(
            result,
            Err(BrowserDownloadSaveError::BeforePublication(error))
                if error.to_string() == "download destination directory was replaced"
        ));
        assert!(!destination.exists());
        assert_eq!(fs::read(chosen.join("keep")).unwrap(), b"replacement");
        assert_eq!(fs::read_dir(&chosen).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&relocated).unwrap().count(), 0);

        let alias = fixture.root().join("alias");
        symlink(&chosen, &alias).unwrap();
        save(payload(bytes), &alias.join("download.bin")).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), bytes);
    }

    #[test]
    fn download_save_refuses_a_replaced_staging_payload() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let destination = fixture.root().join("chosen.bin");
        let mut stage = StagedDownload::new(&destination).unwrap();
        let stage_path = fixture.root().join(&stage.name);
        let mut file = stage.open_payload().unwrap();
        let bytes = b"verified download";
        file.write_all(bytes).unwrap();
        fs::rename(stage_path.join("payload"), stage_path.join("displaced")).unwrap();
        fs::write(stage_path.join("payload"), b"replacement").unwrap();

        let (length, digest) = sha256_reader(bytes.as_slice()).unwrap();
        assert!(matches!(
            stage.publish(file, length, digest),
            Err(BrowserDownloadSaveError::BeforePublication(error))
                if error.to_string() == "download staging payload was replaced"
        ));
        assert!(!destination.exists());
        assert_eq!(fs::read(stage_path.join("displaced")).unwrap(), bytes);
        assert_eq!(
            fs::read(stage_path.join("payload")).unwrap(),
            b"replacement"
        );
    }

    #[tokio::test]
    async fn download_save_validates_bytes_and_never_replaces_existing_files() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let destination = fixture.root().join("chosen.bin");
        let mut corrupt = payload(b"good");
        corrupt.bytes.copy_from_slice(b"evil");
        assert!(matches!(
            save_browser_download(corrupt, destination.clone()).await,
            Err(BrowserDownloadSaveError::BeforePublication(error))
                if error.kind() == io::ErrorKind::InvalidData
        ));
        assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 0);

        let (first, second) = tokio::join!(
            save_browser_download(payload(b"first"), destination.clone()),
            save_browser_download(payload(b"second"), destination.clone()),
        );
        let (written, rejected): (&[u8], _) = match (first, second) {
            (Ok(()), Err(error)) => (b"first", error),
            (Err(error), Ok(())) => (b"second", error),
            _ => panic!("exactly one save must create the file"),
        };
        assert!(
            matches!(rejected, BrowserDownloadSaveError::BeforePublication(error)
            if error.kind() == io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(&destination).unwrap(), written);
        assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);

        let link = fixture.root().join("existing-link");
        symlink(&destination, &link).unwrap();
        assert!(matches!(
            save_browser_download(payload(b"other"), link.clone()).await,
            Err(BrowserDownloadSaveError::BeforePublication(error))
                if error.kind() == io::ErrorKind::AlreadyExists
        ));
        assert_eq!(fs::read_link(&link).unwrap(), destination);
        assert_eq!(fs::read(link).unwrap(), written);
        assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 2);
    }
}
