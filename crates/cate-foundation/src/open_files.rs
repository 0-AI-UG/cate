use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::io;

const WANTED: u64 = 4096;

/// macOS lets a process open 256 files at first, fewer than the terminals and
/// watchers of a large workspace or the connections of web pages take.
pub fn raise_open_files() -> io::Result<()> {
    let limit = getrlimit(Resource::Nofile);
    let wanted = limit.maximum.map_or(WANTED, |most| most.min(WANTED));
    if limit.current.is_some_and(|now| now < wanted) {
        setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(wanted),
                ..limit
            },
        )?;
    }
    Ok(())
}
