use std::convert::TryFrom;
use std::mem::{self, MaybeUninit};
use std::os::fd::{AsFd, AsRawFd};

#[repr(C)]
#[derive(Clone, Copy)]
struct AuditToken([u32; 8]);

#[link(name = "bsm")]
extern "C" {
    fn audit_token_to_pid(token: AuditToken) -> libc::pid_t;
}

extern "C" {
    fn proc_pidpath_audittoken(token: *mut AuditToken, buf: *mut libc::c_void, size: u32) -> i32;
}

/// Identifies the exact process incarnation that connected a Darwin local socket.
#[derive(Clone, Copy)]
pub struct NativeProcessPeer {
    pid: u32,
    token: AuditToken,
}

impl NativeProcessPeer {
    pub fn observe(socket: &impl AsFd, pid: u32) -> Option<Self> {
        let mut token = AuditToken([0; 8]);
        let mut size = mem::size_of::<AuditToken>() as libc::socklen_t;
        // LOCAL_PEERTOKEN writes an audit_token_t into the full buffer. The
        // descriptor is borrowed for the entire syscall.
        let result = unsafe {
            libc::getsockopt(
                socket.as_fd().as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERTOKEN,
                (&mut token as *mut AuditToken).cast(),
                &mut size,
            )
        };
        if result != 0 || size as usize != mem::size_of::<AuditToken>() {
            return None;
        }
        // Darwin's libbsm accessor interprets the kernel-returned token.
        let token_pid = unsafe { audit_token_to_pid(token) };
        (u32::try_from(token_pid).ok() == Some(pid)).then_some(Self { pid, token })
    }

    pub fn identity(self) -> Option<NativeProcessIdentity> {
        // Compare the kernel's PID version before and after the BSD snapshot so
        // that a process taking this PID cannot stand in for the socket peer.
        if !self.is_live() {
            return None;
        }
        let process = NativeProcessIdentity::observe(self.pid)?;
        self.is_live().then_some(process)
    }

    fn is_live(self) -> bool {
        let mut token = self.token;
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // Both pointers refer to live buffers of the size expected by libproc.
        // The syscall checks the audit token's PID version. The path is unused.
        let written = unsafe {
            proc_pidpath_audittoken(&mut token, path.as_mut_ptr().cast(), path.len() as u32)
        };
        written > 0
    }
}

/// A single Darwin kernel snapshot of a live process, including PID incarnation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeProcessIdentity {
    pub pid: u32,
    pub parent: u32,
    pub uid: u32,
    pub birth: (u64, u64),
}

impl NativeProcessIdentity {
    pub fn observe(pid: u32) -> Option<Self> {
        let native_pid = i32::try_from(pid).ok().filter(|&pid| pid > 0)?;
        let size = i32::try_from(mem::size_of::<libc::proc_bsdinfo>()).ok()?;
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        // Darwin documents PROC_PIDTBSDINFO as writing this exact record.
        // The writable allocation is valid and aligned for its full size.
        let written = unsafe {
            libc::proc_pidinfo(
                native_pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if written != size {
            return None;
        }
        // A full record was written by the kernel, and each field accepts every bit pattern.
        let info = unsafe { info.assume_init() };
        // Darwin proc.h declares SRUN, SSLEEP and SSTOP as 2, 3 and 4.
        if info.pbi_pid != pid || !(2..=4).contains(&info.pbi_status) || info.pbi_start_tvsec == 0 {
            return None;
        }
        Some(Self {
            pid,
            parent: info.pbi_ppid,
            uid: info.pbi_uid,
            birth: (info.pbi_start_tvsec, info.pbi_start_tvusec),
        })
    }
}
