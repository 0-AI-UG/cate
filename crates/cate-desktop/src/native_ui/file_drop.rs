use cate_desktop::{DocumentTransportError, LocalReconnectSession};
use cate_foundation::ConfinedDirectory;
use cate_protocol::file_rpc::{
    CreateEntryRequest, ENTRY_OCCUPIED, FilePath, FileSourcePage, MAX_FILE_READ_BYTES,
};
use std::{
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub(super) const DEFAULT_DROP_PARENT: &str = ".cate/tmp";
pub(super) const MAX_DROP_FILES: usize = 16;

/// Other names of one dropped file before giving up.
const DROP_NAMES: u32 = 100;

/// Copies a dropped file into `parent` under its own name, else the next free
/// one (`shot (2).png`), as Electron names a copy.
pub(super) async fn import_free_name(
    client: &mut LocalReconnectSession,
    parent: &FilePath,
    name: &FilePath,
    bytes: Vec<u8>,
    observed: Option<FileSourcePage>,
) -> Result<FilePath, DocumentTransportError> {
    for number in 1..DROP_NAMES {
        let destination = CreateEntryRequest {
            parent: parent.clone(),
            name: name.numbered(number),
        };
        match client
            .import_workspace_file(destination, bytes.clone(), observed)
            .await
        {
            Err(DocumentTransportError::Controller(
                cate_client::DocumentConnectionIssue::Remote(error),
            )) if error.message == ENTRY_OCCUPIED => {}
            other => return other,
        }
    }
    let destination = CreateEntryRequest {
        parent: parent.clone(),
        name: name.numbered(DROP_NAMES),
    };
    client
        .import_workspace_file(destination, bytes, observed)
        .await
}

/// Capture one explicitly dropped local file before offering its bytes to the runtime.
pub(super) async fn capture(path: PathBuf) -> io::Result<(FilePath, Vec<u8>)> {
    tokio::task::spawn_blocking(move || capture_file(&path))
        .await
        .map_err(io::Error::other)?
}

fn capture_file(path: &Path) -> io::Result<(FilePath, Vec<u8>)> {
    let raw = path.as_os_str().as_bytes();
    if !path.is_absolute() || raw.ends_with(b"/") || raw.ends_with(b"/.") {
        return Err(invalid_source());
    }
    let leaf = path.file_name().ok_or_else(invalid_source)?;
    let name = leaf
        .to_str()
        .map(|name| FilePath::Utf8(name.to_owned()))
        .filter(FilePath::is_name)
        .unwrap_or_else(|| FilePath::UnixBytes(leaf.as_bytes().to_vec()));
    if !name.is_name() {
        return Err(invalid_source());
    }
    let parent = path.parent().ok_or_else(invalid_source)?;
    // Resolve parent aliases such as /tmp on macOS, without resolving the
    // dropped leaf. The confined read verifies the opened file and its path.
    let root = fs::canonicalize(parent)?;
    let directory = ConfinedDirectory::open(&root)?;
    let bytes = directory.read_unaliased(Path::new(leaf), MAX_FILE_READ_BYTES as usize)?;
    if fs::canonicalize(parent)? != root {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "dropped file parent changed during capture",
        ));
    }
    Ok((name, bytes))
}

/// A dropped regular file already inside the local workspace `root`, as its
/// workspace path: like legacy, such a file opens as it is instead of being
/// copied into `.cate/tmp`.
pub(super) async fn workspace_file(root: PathBuf, dropped: PathBuf) -> Option<FilePath> {
    tokio::task::spawn_blocking(move || {
        let root = fs::canonicalize(root).ok()?;
        let file = fs::canonicalize(dropped).ok()?;
        if !fs::metadata(&file).ok()?.is_file() {
            return None;
        }
        let relative = file.strip_prefix(&root).ok()?;
        let bytes = relative.as_os_str().as_bytes();
        let path = match std::str::from_utf8(bytes) {
            Ok(text) => FilePath::Utf8(text.to_owned()),
            Err(_) => FilePath::UnixBytes(bytes.to_vec()),
        };
        (path.within_limit() && path.is_relative_file()).then_some(path)
    })
    .await
    .ok()
    .flatten()
}

fn invalid_source() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid dropped file path")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{os::unix::fs::symlink, process::Command};

    #[tokio::test]
    async fn capture_preserves_binary_contents_and_native_basename() {
        let fixture = TestRun::new().unwrap();
        let ordinary = fixture.root().join("photo.bin");
        let native = fixture.root().join(r"photo\raw.bin");
        let bytes = [0, 255, 18, 10];
        fs::write(&ordinary, bytes).unwrap();
        fs::write(&native, bytes).unwrap();
        assert_eq!(
            capture(ordinary).await.unwrap(),
            (FilePath::Utf8("photo.bin".into()), bytes.to_vec()),
        );
        assert_eq!(
            capture(native).await.unwrap(),
            (
                FilePath::UnixBytes(br"photo\raw.bin".to_vec()),
                bytes.to_vec()
            ),
        );
    }

    #[tokio::test]
    async fn only_regular_files_inside_the_workspace_open_as_they_are() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().join("workspace");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs/notes.md"), b"x").unwrap();
        fs::write(fixture.root().join("outside.md"), b"x").unwrap();
        symlink(fixture.root().join("outside.md"), root.join("alias.md")).unwrap();
        let open = |path: PathBuf| workspace_file(root.clone(), path);
        assert_eq!(
            open(root.join("docs/notes.md")).await,
            Some(FilePath::Utf8("docs/notes.md".into())),
        );
        assert_eq!(open(fixture.root().join("outside.md")).await, None);
        // A link out of the workspace is copied, not opened in place.
        assert_eq!(open(root.join("alias.md")).await, None);
        assert_eq!(open(root.join("docs")).await, None);
        assert_eq!(open(root.clone()).await, None);
    }

    #[tokio::test]
    async fn capture_refuses_aliases_special_files_and_oversize_sources() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root();
        fs::write(root.join("file"), [0]).unwrap();
        symlink("file", root.join("link")).unwrap();
        fs::create_dir(root.join("directory")).unwrap();
        assert!(
            Command::new("mkfifo")
                .arg(root.join("fifo"))
                .status()
                .unwrap()
                .success()
        );
        let large = root.join("large");
        fs::File::create(&large)
            .unwrap()
            .set_len(u64::from(MAX_FILE_READ_BYTES) + 1)
            .unwrap();

        assert!(capture(root.join("link")).await.is_err());
        for name in ["directory", "fifo"] {
            assert_eq!(
                capture(root.join(name)).await.unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
            );
        }
        assert_eq!(
            capture(large).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            capture(PathBuf::from("relative")).await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
        );
    }
}
