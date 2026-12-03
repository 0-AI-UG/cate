use cate_foundation::sha256_reader;
use cate_protocol::browser_data_rpc::{DownloadUpload, MAX_DOWNLOAD_BYTES, PageDriverLease};
use std::{
    fs::File,
    io::{self, Read, Seek},
};

/// An owned file and the manifest of its content at preparation time.
pub struct BrowserDownloadFile {
    pub(crate) file: File,
    pub(crate) manifest: Box<DownloadUpload>,
}

impl BrowserDownloadFile {
    pub fn with_page_lease(mut self, lease: PageDriverLease) -> Self {
        self.manifest.lease = Some(lease);
        self
    }
}

/// Prepare a caller-owned, readable file for publishing a completed browser
/// download. The session later streams this same open file and verifies its
/// actual length and digest through the workspace bulk channel.
pub async fn prepare_browser_download_file(
    mut file: File,
    url: String,
    filename: String,
) -> io::Result<BrowserDownloadFile> {
    let mut manifest = DownloadUpload {
        upload: 1,
        url,
        filename,
        length: 0,
        sha256: [0; 32],
        lease: None,
    };
    if !manifest.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid browser download metadata",
        ));
    }
    tokio::task::spawn_blocking(move || {
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_DOWNLOAD_BYTES {
            return Err(invalid_source());
        }
        file.rewind()?;
        let (length, digest) = sha256_reader((&file).take(MAX_DOWNLOAD_BYTES + 1))?;
        if length != metadata.len() || length > MAX_DOWNLOAD_BYTES {
            return Err(invalid_source());
        }
        file.rewind()?;
        manifest.length = length;
        manifest.sha256 = digest;
        Ok(BrowserDownloadFile {
            file,
            manifest: Box::new(manifest),
        })
    })
    .await
    .map_err(io::Error::other)?
}

fn invalid_source() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a regular browser download file within the byte limit",
    )
}
