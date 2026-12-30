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

/// The nearest process `pid` started that `is` says yes to. The one that
/// reports can be a wrapper: Codex from npm is Node, which starts the program.
pub(super) fn first_below(pid: u32, is: impl Fn(u32) -> bool) -> Option<u32> {
    let started = processes();
    let mut level = vec![pid];
    for _ in 0..MAX_ANCESTORS {
        let mut next: Vec<u32> = (started.iter())
            .filter(|(_, parent)| level.contains(parent))
            .map(|(pid, _)| *pid)
            .collect();
        next.sort_unstable();
        if next.is_empty() {
            break;
        }
        if let Some(found) = next.iter().find(|pid| is(**pid)) {
            return Some(*found);
        }
        level = next;
    }
    None
}

/// Whether `pid` runs under `above`.
pub(super) fn runs_under(pid: u32, above: u32) -> bool {
    std::iter::successors(parent_of(pid), |pid| parent_of(*pid))
        .take(MAX_ANCESTORS)
        .any(|parent| parent == above)
}

/// Every process, with the one that started it.
#[cfg(target_os = "macos")]
fn processes() -> Vec<(u32, u32)> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, ProcessRefreshKind::new());
    (system.processes().iter())
        .filter_map(|(pid, process)| Some((pid.as_u32(), process.parent()?.as_u32())))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn processes() -> Vec<(u32, u32)> {
    (std::fs::read_dir("/proc").into_iter().flatten().flatten())
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter_map(|pid| Some((pid, parent_of(pid)?)))
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapper_is_followed_down_to_the_program_it_started() {
        let mut wrapper = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 30 & read line; kill $!"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let sleeps = |pid| {
            crate::workspace::trust::processes::programs::program_name(pid)
                .is_some_and(|name| name == "sleep")
        };
        let start = std::time::Instant::now();
        let mut found = None;
        while found.is_none() && start.elapsed().as_secs() < 10 {
            found = first_below(wrapper.id(), sleeps);
        }
        // Ends the wrapper, which ends what it started.
        drop(wrapper.stdin.take());
        let under = found.is_some_and(|found| found != wrapper.id());
        wrapper.wait().unwrap();
        assert!(under);
        assert_eq!(first_below(wrapper.id(), sleeps), None);
    }
}
