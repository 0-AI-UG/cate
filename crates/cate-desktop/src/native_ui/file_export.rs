use cate_desktop::DesktopWorkspace;
use cate_foundation::{FileLockMode, PrivateFileLock, fill_random, prepare_private_directory};
use cate_protocol::file_rpc::{FilePath, MAX_FILE_READ_BYTES};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

const LIMIT: usize = 16;
const PREFIX: &str = "document-";
const EXTENSIONS: [&str; 11] = [
    "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "pdf",
];

pub(super) fn extension(path: &FilePath) -> Option<&'static str> {
    if cate_desktop::is_pdf_path(path) {
        return Some("pdf");
    }
    let path = match path {
        FilePath::Utf8(path) => Path::new(path),
        FilePath::UnixBytes(path) => Path::new(std::ffi::OsStr::from_bytes(path)),
        FilePath::WindowsUtf16(path) => {
            return extension(&FilePath::Utf8(String::from_utf16(path).ok()?));
        }
    };
    let extension = path.extension()?.as_bytes();
    EXTENSIONS
        .into_iter()
        .find(|candidate| extension.eq_ignore_ascii_case(candidate.as_bytes()))
}

pub(super) struct ExportFile {
    pub extension: &'static str,
    pub bytes: Vec<u8>,
}

pub(super) struct FileExports {
    storage: Option<ExportStorage>,
    opening: Option<Opening>,
}

struct Opening {
    workspace: DesktopWorkspace,
    task: tokio::task::JoinHandle<io::Result<(ExportStorage, io::Result<()>)>>,
}

impl FileExports {
    pub fn new(data_root: &Path) -> Self {
        Self {
            storage: Some(ExportStorage::new(data_root)),
            opening: None,
        }
    }

    /// The exports of one main window. The first keeps the device's export
    /// directory; each further window holds its own lease in a subdirectory.
    pub fn for_window(data_root: &Path, window: std::num::NonZeroU64) -> Self {
        let mut exports = Self::new(data_root);
        if window.get() > 1
            && let Some(storage) = exports.storage.as_mut()
        {
            storage.directory = storage.directory.join(format!("window-{window}"));
        }
        exports
    }

    #[cfg(test)]
    pub fn with_opener(mut self, opener: PathBuf) -> Self {
        self.storage.as_mut().expect("new export storage").opener = opener;
        self
    }

    pub fn start(&mut self, workspace: DesktopWorkspace, file: ExportFile) -> io::Result<()> {
        if self.opening.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another local copy is opening",
            ));
        }
        let mut storage = self
            .storage
            .take()
            .ok_or_else(|| io::Error::other("document export storage is unavailable"))?;
        let task = tokio::spawn(async move {
            let (storage, path) = tokio::task::spawn_blocking(move || {
                let path = storage.stage(file);
                (storage, path)
            })
            .await
            .map_err(io::Error::other)?;
            let opened = match path {
                Ok(path) => storage.launch(&path).await,
                Err(error) => Err(error),
            };
            Ok((storage, opened))
        });
        self.opening = Some(Opening { workspace, task });
        Ok(())
    }

    pub async fn wait(&mut self) -> (DesktopWorkspace, io::Result<()>) {
        let Some(opening) = self.opening.as_mut() else {
            return std::future::pending().await;
        };
        let result = (&mut opening.task)
            .await
            .map_err(io::Error::other)
            .and_then(|result| result);
        let workspace = self.opening.take().expect("completed export").workspace;
        let opened = match result {
            Ok((storage, opened)) => {
                self.storage = Some(storage);
                opened
            }
            Err(error) => Err(error),
        };
        (workspace, opened)
    }

    pub async fn finish(mut self) {
        if self.opening.is_some() {
            let _ = self.wait().await;
        }
    }
}

struct ExportStorage {
    directory: PathBuf,
    lease: Option<PrivateFileLock>,
    files: Vec<PathBuf>,
    opener: PathBuf,
}

impl ExportStorage {
    fn new(data_root: &Path) -> Self {
        Self {
            directory: data_root.join("file-exports"),
            lease: None,
            files: Vec::new(),
            opener: PathBuf::from("/usr/bin/open"),
        }
    }

    async fn launch(&self, path: &Path) -> io::Result<()> {
        let status = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::process::Command::new(&self.opener)
                .arg(path)
                .kill_on_drop(true)
                .status(),
        )
        .await
        .map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, "system application did not answer")
        })??;
        if !status.success() {
            return Err(io::Error::other(
                "the system application refused the document",
            ));
        }
        Ok(())
    }

    fn stage(&mut self, file: ExportFile) -> io::Result<PathBuf> {
        if file.bytes.len() > MAX_FILE_READ_BYTES as usize || !EXTENSIONS.contains(&file.extension)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid document export",
            ));
        }
        if file.extension == "pdf" && !file.bytes.starts_with(b"%PDF-") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace file lacks a PDF header",
            ));
        }
        if self.files.len() == LIMIT {
            return Err(io::Error::other(
                "document export limit reached for this app run",
            ));
        }
        if self.lease.is_none() {
            prepare_private_directory(&self.directory)?;
            let lease = PrivateFileLock::try_acquire(
                &self.directory.join("export.lock"),
                FileLockMode::Exclusive,
            )?;
            // A previous run can leave at most LIMIT reserved files. The lock
            // excludes other desktop processes while reclaiming those copies.
            for (index, entry) in fs::read_dir(&self.directory)?.enumerate() {
                let entry = entry?;
                if index > LIMIT * 2 {
                    return Err(io::Error::other(
                        "too many entries in the document export directory",
                    ));
                }
                if reserved_name(&entry.file_name()) && entry.file_type()?.is_file() {
                    fs::remove_file(entry.path())?;
                }
            }
            self.lease = Some(lease);
        }
        let mut nonce = [0; 16];
        fill_random(&mut nonce)?;
        let id = u128::from_le_bytes(nonce);
        let path = self
            .directory
            .join(format!("{PREFIX}{id:032x}.{}", file.extension));
        let mut output = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        let result = output
            .write_all(&file.bytes)
            .and_then(|()| output.sync_all());
        if let Err(error) = result {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        self.files.push(path.clone());
        Ok(path)
    }
}

fn reserved_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(PREFIX))
        .and_then(|name| name.split_once('.'))
        .is_some_and(|(id, ext)| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                && EXTENSIONS.contains(&ext)
        })
}

impl Drop for ExportStorage {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn exports_exact_bytes_privately_and_reaps_only_reserved_files() {
        let fixture = TestRun::new().unwrap();
        let mut owner = ExportStorage::new(fixture.root());
        prepare_private_directory(&owner.directory).unwrap();
        let stale = owner.directory.join(format!("{PREFIX}{:032x}.docx", 1));
        fs::write(&stale, b"stale export").unwrap();
        let unrelated = owner.directory.join("keep.docx");
        fs::write(&unrelated, b"user data").unwrap();
        let alias = owner.directory.join(format!("{PREFIX}{:032x}.docx", 2));
        symlink(&unrelated, &alias).unwrap();
        let new_file = || ExportFile {
            extension: "docx",
            bytes: b"verified snapshot".to_vec(),
        };
        let copy = owner.stage(new_file()).unwrap();
        assert!(!stale.exists());
        assert!(alias.is_symlink());
        assert_eq!(fs::read(&unrelated).unwrap(), b"user data");
        assert_eq!(fs::read(&copy).unwrap(), b"verified snapshot");
        assert_eq!(
            fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            ExportStorage::new(fixture.root())
                .stage(new_file())
                .is_err()
        );
        drop(owner);
        assert!(!copy.exists());
        assert!(alias.is_symlink());
    }

    #[test]
    fn only_document_extensions_are_offered_for_system_open() {
        assert_eq!(
            extension(&FilePath::Utf8("workspace/Report.DOCX".into())),
            Some("docx")
        );
        assert_eq!(
            extension(&FilePath::UnixBytes(b"folder/\xff.xlsx".to_vec())),
            Some("xlsx")
        );
        assert_eq!(
            extension(&FilePath::Utf8("report.docx.command".into())),
            None
        );
        assert_eq!(extension(&FilePath::Utf8("report.PDF".into())), Some("pdf"));
    }

    #[test]
    fn a_pdf_without_its_header_creates_no_export() {
        let fixture = cate_test_support::TestRun::new().unwrap();
        let mut storage = ExportStorage::new(fixture.root());
        let error = storage
            .stage(ExportFile {
                extension: "pdf",
                bytes: b"different file type".to_vec(),
            })
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!storage.directory.exists());
    }
}
