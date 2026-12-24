//! What a page host reaches outside of its sandbox, tried from inside the
//! host. Only hosts built for tests contain this.

use std::{fs, io, net::TcpStream, os::unix::net::UnixStream, path::Path, process::Command};

/// Tries what a test lists in the profile, one `kind argument` per line, and
/// writes down how each ended.
pub(super) fn attempt(profile: &Path) {
    let Ok(list) = fs::read_to_string(profile.join("test-reach")) else {
        return;
    };
    let tried: String = list
        .lines()
        .filter_map(|line| line.split_once(' ').map(|parts| (line, parts)))
        .map(|(line, (kind, argument))| {
            let result = match kind {
                "read" => fs::read(argument).map(drop),
                "list" => fs::read_dir(argument).map(drop),
                "write" => fs::write(argument, b"written"),
                "run" => Command::new(argument).status().map(drop),
                "connect" => TcpStream::connect(argument).map(drop),
                "socket" => UnixStream::connect(argument).map(drop),
                _ => Err(io::ErrorKind::Unsupported.into()),
            };
            match result {
                Ok(()) => format!("{line}: worked\n"),
                Err(error) => format!("{line}: {:?}\n", error.kind()),
            }
        })
        .collect();
    let part = profile.join("test-reached.part");
    fs::write(&part, tried).expect("write what a test host reached");
    fs::rename(part, profile.join("test-reached")).expect("finish what it reached");
}
