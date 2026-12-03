use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};

/// The stream returned by an outbound local workspace dial.
pub type LocalClientStream = UnixStream;

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn private_endpoint(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "endpoint must be an absolute file path",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "endpoint has no directory"))?
        .canonicalize()?;
    let metadata = fs::metadata(&parent)?;
    if !metadata.is_dir()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o700
    {
        return Err(denied(
            "endpoint directory must be owned by this user with mode 0700",
        ));
    }
    let path = parent.join(path.file_name().expect("validated file name"));
    // Renaming a short staging socket can create a filesystem path that no
    // client can address. Validate the canonical published address first.
    std::os::unix::net::SocketAddr::from_pathname(&path)?;
    Ok(path)
}

fn check_socket(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_socket()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o600
    {
        return Err(denied("endpoint must be this user's socket with mode 0600"));
    }
    Ok(metadata)
}

fn check_peer(stream: &UnixStream) -> io::Result<()> {
    if stream.peer_cred()?.uid() != rustix::process::geteuid().as_raw() {
        return Err(denied("local peer belongs to another OS user"));
    }
    Ok(())
}

/// Owner-private Unix endpoint. Atomic publication excludes other listeners;
/// existing endpoints are never removed or replaced. Stale-owner recovery is a
/// separate runtime operation.
pub struct LocalListener {
    listener: UnixListener,
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl LocalListener {
    /// Call inside a Tokio runtime. The caller creates its private directory.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let path = private_endpoint(path)?;
        // Publish only a fully private socket, without changing process-global
        // umask or replacing an existing endpoint. Single-byte staging names
        // preserve SUN_LEN even when the final name has just one byte available.
        // Never delete unproven staging evidence left by another/crashed owner.
        for byte in b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ" {
            let stage = path.with_file_name(char::from(*byte).to_string());
            if stage == path {
                continue;
            }
            let listener = match UnixListener::bind(&stage) {
                Ok(listener) => listener,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            let metadata = fs::symlink_metadata(&stage)?;
            let mut owned = Self {
                listener,
                path: stage,
                device: metadata.dev(),
                inode: metadata.ino(),
            };
            fs::set_permissions(&owned.path, fs::Permissions::from_mode(0o600))?;
            owned.check_owned()?;
            renameat_with(CWD, &owned.path, CWD, &path, RenameFlags::NOREPLACE).map_err(
                |error| {
                    if error == rustix::io::Errno::EXIST {
                        io::Error::new(io::ErrorKind::AddrInUse, "local endpoint already exists")
                    } else {
                        error.into()
                    }
                },
            )?;
            owned.path = path;
            owned.check_owned()?;
            return Ok(owned);
        }
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "local socket staging capacity reached",
        ))
    }
    fn check_owned(&self) -> io::Result<()> {
        let metadata = check_socket(&self.path)?;
        if metadata.dev() != self.device || metadata.ino() != self.inode {
            return Err(denied("local endpoint was replaced during publication"));
        }
        Ok(())
    }

    pub async fn accept(&self) -> io::Result<UnixStream> {
        let (stream, _) = self.listener.accept().await?;
        check_peer(&stream)?;
        Ok(stream)
    }
}

impl Drop for LocalListener {
    fn drop(&mut self) {
        // A replacement path belongs to its new owner, even under the same name.
        if let Ok(metadata) = fs::symlink_metadata(&self.path)
            && metadata.file_type().is_socket()
            && metadata.dev() == self.device
            && metadata.ino() == self.inode
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Dial only an owner-private endpoint and verify its OS peer credentials.
/// This establishes OS-user identity; device registration remains the runtime's
/// responsibility. Callers apply startup/deadline policy around this future.
pub async fn connect_local(path: &Path) -> io::Result<LocalClientStream> {
    let path = private_endpoint(path)?;
    check_socket(&path)?;
    let stream = UnixStream::connect(path).await?;
    check_peer(&stream)?;
    Ok(stream)
}
