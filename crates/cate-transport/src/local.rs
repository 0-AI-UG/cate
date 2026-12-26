use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};

/// The stream returned by an outbound local workspace dial.
pub type LocalClientStream = UnixStream;

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

/// A published endpoint: the socket file in its private directory, and the
/// address `bind`/`connect` use for it. They differ when the file path is
/// longer than `sun_path`: then a short private link reaches the directory.
struct Endpoint {
    file: PathBuf,
    address: PathBuf,
}

fn private_endpoint(path: &Path) -> io::Result<Endpoint> {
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
    let name = path.file_name().expect("validated file name");
    let file = parent.join(name);
    // Renaming a short staging socket can create a filesystem path that no
    // client can address. Validate the canonical published address first.
    if std::os::unix::net::SocketAddr::from_pathname(&file).is_ok() {
        return Ok(Endpoint {
            address: file.clone(),
            file,
        });
    }
    let address = short_link(&parent)?.join(name);
    std::os::unix::net::SocketAddr::from_pathname(&address)?;
    Ok(Endpoint { file, address })
}

/// Like legacy, a directory too deep for a socket address is reached through
/// `/tmp/cate-<uid>/<directory name>`, a symlink to it. Every process computes
/// the same link whatever its environment. The socket file itself, and so the
/// endpoint lock, stays in the private directory. Dialers repair a link a tmp
/// cleaner removed; a short directory another user could write is refused.
fn short_link(directory: &Path) -> io::Result<PathBuf> {
    let uid = rustix::process::geteuid().as_raw();
    let root = PathBuf::from(format!("/tmp/cate-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(&root)?;
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(denied(
            "the short endpoint directory is not private to this user",
        ));
    }
    let name = directory
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "endpoint has no directory"))?;
    // A workspace folder is named by its own hash. Every data root has a
    // `machine` folder, so that name alone would make them share one link.
    let link = if name == "machine" {
        let mut hash = DefaultHasher::new();
        directory.hash(&mut hash);
        root.join(format!("machine-{:016x}", hash.finish()))
    } else {
        root.join(name)
    };
    for _ in 0..2 {
        match fs::read_link(&link) {
            Ok(target) if target == directory => return Ok(link),
            Ok(_) => fs::remove_file(&link)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                return Err(denied("the short endpoint name is not a link"));
            }
            Err(error) => return Err(error),
        }
        match std::os::unix::fs::symlink(directory, &link) {
            Ok(()) => return Ok(link),
            // A concurrent dialer made a link: check where it points.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "the short endpoint link keeps changing",
    ))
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
        let Endpoint { file, address } = private_endpoint(path)?;
        // Publish only a fully private socket, without changing process-global
        // umask or replacing an existing endpoint. Single-byte staging names
        // preserve SUN_LEN even when the final name has just one byte available.
        // Never delete unproven staging evidence left by another/crashed owner.
        for byte in b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ" {
            let stage = address.with_file_name(char::from(*byte).to_string());
            if stage == address {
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
            renameat_with(CWD, &owned.path, CWD, &file, RenameFlags::NOREPLACE).map_err(
                |error| {
                    if error == rustix::io::Errno::EXIST {
                        io::Error::new(io::ErrorKind::AddrInUse, "local endpoint already exists")
                    } else {
                        error.into()
                    }
                },
            )?;
            owned.path = file;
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

/// Which runtime on this computer a connection is for: the socket to dial
/// and, on the machine's socket, the workspace its hello names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAddress {
    socket: PathBuf,
    workspace: Option<String>,
}

impl LocalAddress {
    /// A workspace of the machine whose daemon listens on `socket`.
    pub fn workspace_of_machine(socket: PathBuf, workspace: String) -> Self {
        Self {
            socket,
            workspace: Some(workspace),
        }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    pub fn workspace(&self) -> Option<&str> {
        self.workspace.as_deref()
    }

    /// The hello that every connection to this address starts with.
    pub fn hello(&self) -> cate_protocol::HelloInfo {
        cate_protocol::HelloInfo::from(cate_protocol::VersionInfo::default())
            .naming(self.workspace.clone())
    }

    pub async fn connect(&self) -> io::Result<LocalClientStream> {
        connect_local(&self.socket).await
    }
}

/// A socket that serves one workspace, or the machine itself.
impl From<PathBuf> for LocalAddress {
    fn from(socket: PathBuf) -> Self {
        Self {
            socket,
            workspace: None,
        }
    }
}

/// Dial only an owner-private endpoint and verify its OS peer credentials.
/// This establishes OS-user identity; device registration remains the runtime's
/// responsibility. Callers apply startup/deadline policy around this future.
pub async fn connect_local(path: &Path) -> io::Result<LocalClientStream> {
    let Endpoint { file, address } = private_endpoint(path)?;
    check_socket(&file)?;
    let stream = UnixStream::connect(address).await?;
    check_peer(&stream)?;
    Ok(stream)
}
