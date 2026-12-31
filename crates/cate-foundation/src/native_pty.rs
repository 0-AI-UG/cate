use filedescriptor::FileDescriptor;
use portable_pty::{CommandBuilder, MasterPty};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, Read, Write},
    os::fd::{AsRawFd, RawFd},
    path::Path,
    process::Child,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativePtySize {
    pub rows: u16,
    pub cols: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}
impl NativePtySize {
    fn native(self) -> io::Result<portable_pty::PtySize> {
        if self.rows == 0
            || self.cols == 0
            || self.rows > 4096
            || self.cols > 4096
            || u32::from(self.rows) * u32::from(self.cols) > 1024 * 1024
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid PTY size",
            ));
        }
        Ok(portable_pty::PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.pixel_width,
            pixel_height: self.pixel_height,
        })
    }
}

/// A native PTY master with nonblocking I/O and no background threads or queues.
/// Its caller owns trust, command policy and the returned child's entire lifetime.
pub struct NativePty {
    master: Box<dyn MasterPty + Send>,
    io: FileDescriptor,
}
// Borrow the master for the duration of safe duplication. No borrowed raw
// descriptor escapes and the duplicated descriptor has independent ownership.
struct MasterFd<'a>(&'a dyn MasterPty);
impl AsRawFd for MasterFd<'_> {
    fn as_raw_fd(&self) -> RawFd {
        self.0
            .as_raw_fd()
            .expect("native Unix PTY has a descriptor")
    }
}
impl NativePty {
    pub fn spawn(
        program: &Path,
        args: &[OsString],
        environment: &BTreeMap<OsString, OsString>,
        cwd: &Path,
        size: NativePtySize,
    ) -> io::Result<(Self, Child)> {
        Self::spawn_with_directory(program, args, environment, cwd, size, None)
    }

    /// Use the already verified directory for the child's native cwd when given.
    pub fn spawn_with_directory(
        program: &Path,
        args: &[OsString],
        environment: &BTreeMap<OsString, OsString>,
        cwd: &Path,
        size: NativePtySize,
        directory: Option<std::fs::File>,
    ) -> io::Result<(Self, Child)> {
        let pair = portable_pty::native_pty_system()
            .openpty(size.native()?)
            .map_err(|_| io::Error::other("PTY allocation failed"))?;
        if pair.master.as_raw_fd().is_none() {
            return Err(io::Error::other("native PTY descriptor unavailable"));
        }
        let mut io = FileDescriptor::dup(&MasterFd(pair.master.as_ref()))
            .map_err(|_| io::Error::other("PTY descriptor duplication failed"))?;
        io.set_non_blocking(true)
            .map_err(|_| io::Error::other("PTY nonblocking setup failed"))?;
        let mut command = CommandBuilder::new_explicit(program, cwd);
        command.args(args);
        command.env_clear();
        for (name, value) in environment {
            command.env(name, value);
        }
        command.cwd(cwd);
        let child = match directory {
            Some(directory) => pair.slave.spawn_command_in(command, directory),
            None => pair.slave.spawn_command(command),
        }
        .map_err(|_| io::Error::other("PTY command start failed"))?;
        // The pinned Unix backend returns std::process::Child. Retain the actual
        // unique handle in the runtime registry, rather than a cached PID/killer.
        let child: Box<dyn portable_pty::Child> = child;
        let child = match child.downcast::<Child>() {
            Ok(child) => *child,
            Err(mut child) => {
                let _ = child.kill();
                drop(pair.slave);
                drop(pair.master);
                drop(io);
                let _ = child.wait();
                return Err(io::Error::other("native PTY child type unavailable"));
            }
        };
        drop(pair.slave);
        Ok((
            Self {
                master: pair.master,
                io,
            },
            child,
        ))
    }
    /// One nonblocking read. WouldBlock is distinct from EOF; Linux PTYs report
    /// EIO after all slave handles close, which is normalized to EOF here.
    pub fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self.io.read(bytes) {
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                Ok(0)
            }
            result => result,
        }
    }
    /// One nonblocking write; callers must retain and retry any unwritten suffix.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.io.write(bytes)
    }
    /// The nonblocking descriptor, to wait for it to be ready.
    pub fn as_raw_fd(&self) -> RawFd {
        self.io.as_raw_fd()
    }
    /// The process group currently in the foreground of this terminal.
    pub fn foreground_process_group(&self) -> Option<u32> {
        self.master
            .process_group_leader()
            .and_then(|pid| u32::try_from(pid).ok())
    }
    pub fn resize(&self, size: NativePtySize) -> io::Result<()> {
        self.master
            .resize(size.native()?)
            .map_err(|_| io::Error::other("PTY resize failed"))
    }
    pub fn size(&self) -> io::Result<NativePtySize> {
        let size = self
            .master
            .get_size()
            .map_err(|_| io::Error::other("PTY size unavailable"))?;
        Ok(NativePtySize {
            rows: size.rows,
            cols: size.cols,
            pixel_width: size.pixel_width,
            pixel_height: size.pixel_height,
        })
    }
}
