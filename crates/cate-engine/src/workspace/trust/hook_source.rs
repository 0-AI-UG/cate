//! Which process a report of Cate's code in an agent CLI comes from. Its
//! terminal is proven by the token; the process only tells an agent from one
//! that runs inside it.

use rustix::process::Pid;

#[derive(Clone, Copy)]
pub(crate) struct HookSource {
    /// The terminal's number.
    pub terminal: u64,
    pub pid: Option<u32>,
}

const MAX_ANCESTORS: usize = 16;

/// The nearest of `pid` and the processes above it, up to `owner`, that `is`
/// says yes to.
pub(super) fn first_above(pid: u32, owner: Pid, is: impl Fn(u32) -> bool) -> Option<u32> {
    let owner = owner.as_raw_pid() as u32;
    std::iter::successors(Some(pid), |pid| {
        (*pid != owner).then(|| parent_of(*pid)).flatten()
    })
    .take(MAX_ANCESTORS)
    .find(|pid| is(*pid))
}

/// Whether `pid` runs under `above`.
pub(super) fn runs_under(pid: u32, above: u32) -> bool {
    std::iter::successors(parent_of(pid), |pid| parent_of(*pid))
        .take(MAX_ANCESTORS)
        .any(|parent| parent == above)
}

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    let parent = cate_foundation::NativeProcessIdentity::observe(pid)?.parent;
    (parent > 1).then_some(parent)
}

#[cfg(not(target_os = "macos"))]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name before the fields can hold anything.
    let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
    parent.parse().ok().filter(|parent| *parent > 1)
}
