//! The one socket of the machine's daemon. Holding its lock is being the
//! daemon, so whatever socket the holder finds has no owner left.
use cate_foundation::{FileLockMode, PrivateFileLock, paths::DataPaths, prepare_private_directory};
use cate_transport::LocalListener;
use std::{fs, io, os::unix::fs::FileTypeExt, path::Path};

pub(crate) struct MachineSocket {
    pub(crate) listener: LocalListener,
    /// The data root, resolved.
    pub(crate) data: DataPaths,
    // Declared last: the socket is removed while the lock is still held.
    _lock: PrivateFileLock,
}

impl MachineSocket {
    /// Call inside a Tokio runtime.
    pub(crate) fn bind(data_root: &Path) -> io::Result<Self> {
        let data = DataPaths::new(data_root)?;
        prepare_private_directory(&data.root)?;
        let data = DataPaths::new(&data.root.canonicalize()?)?;
        prepare_private_directory(&data.machine)?;
        let lock = PrivateFileLock::try_acquire(
            &data.machine.join("runtime.lock"),
            FileLockMode::Exclusive,
        )
        .map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock => io::Error::new(
                io::ErrorKind::AddrInUse,
                "another Cate daemon serves this machine",
            ),
            _ => error,
        })?;
        let socket = data.machine_socket();
        match fs::symlink_metadata(&socket) {
            Ok(left) if left.file_type().is_socket() => fs::remove_file(&socket)?,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(Self {
            listener: LocalListener::bind(&socket)?,
            data,
            _lock: lock,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use cate_transport::connect_local;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn the_machine_socket_is_private_and_held_by_one_daemon() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("data");
        let daemon = MachineSocket::bind(&root).unwrap();
        let socket = daemon.data.machine_socket();
        assert_eq!(mode(&daemon.data.machine), 0o700);
        assert_eq!(mode(&socket), 0o600);
        assert_eq!(
            MachineSocket::bind(&root).err().map(|error| error.kind()),
            Some(io::ErrorKind::AddrInUse)
        );
        // A refused second daemon leaves the first one's socket working.
        let (dialed, accepted) = tokio::join!(connect_local(&socket), daemon.listener.accept());
        dialed.unwrap();
        accepted.unwrap();
    }

    #[tokio::test]
    async fn a_daemon_replaces_the_socket_an_ended_one_left() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("data");
        let socket = MachineSocket::bind(&root).unwrap().data.machine_socket();
        // What a killed daemon leaves behind.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        let daemon = MachineSocket::bind(&root).unwrap();
        let (dialed, accepted) = tokio::join!(connect_local(&socket), daemon.listener.accept());
        dialed.unwrap();
        accepted.unwrap();
    }

    #[tokio::test]
    async fn two_deep_data_roots_each_reach_their_own_daemon() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        // Too long for a socket address, so each is reached through a link.
        let deep = fixture.root().join("d".repeat(90));
        fs::create_dir(&deep).unwrap();
        let first = MachineSocket::bind(&deep.join("one")).unwrap();
        let second = MachineSocket::bind(&deep.join("two")).unwrap();
        for daemon in [&first, &second, &first] {
            let socket = daemon.data.machine_socket();
            let (dialed, accepted) = tokio::join!(connect_local(&socket), daemon.listener.accept());
            dialed.unwrap();
            accepted.unwrap();
        }
    }
}
