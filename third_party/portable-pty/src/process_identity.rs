use std::convert::TryFrom;
use std::mem::{self, MaybeUninit};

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
