//! Copies Cate puts among a checkout's temporary files, so that an agent and a
//! file panel read them: what a phone attaches to a prompt, and a file from
//! outside that a chat opens (Electron's `storeOnce`). A copy keeps its name,
//! `shot (2).png` beside another `shot.png`, and the same bytes under one name
//! are kept once. Like drops, copies stay until a person removes them.

use crate::repository::worktrees::start::ignore_cate_folder;
use cate_foundation::{ConfinedFileWriter, sha256_hex};
use cate_protocol::{RpcError, RpcErrorCode, file_rpc::MAX_AGENT_IMAGE_BYTES};
use std::{io, path::Path};

/// Where drops and drafts lie too, in the checkout.
const FOLDER: &str = ".cate/tmp";
const IGNORE: &str = "*\n";
pub(crate) const MAX_BYTES: usize = MAX_AGENT_IMAGE_BYTES as usize;
const NAME_BYTES: usize = 100;
/// Other copies of one name before giving up.
const NAMES: u32 = 1000;

/// An answer the person reads.
pub(crate) fn refused(message: impl Into<String>) -> RpcError {
    RpcError {
        code: RpcErrorCode::InvalidRequest,
        message: message.into(),
    }
}

/// The last part of `name` as a name a file panel takes, with its ending.
fn clean(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = last
        .chars()
        .map(|c| match c {
            c if c.is_control() || c == ':' => '-',
            _ => c,
        })
        .collect();
    let mut start = safe.len().saturating_sub(NAME_BYTES);
    while !safe.is_char_boundary(start) {
        start += 1;
    }
    match &safe[start..] {
        "" | "." | ".." => "download".into(),
        name => name.into(),
    }
}

/// `name`, then `name (2)` and so on, before its ending.
fn numbered(name: &str, number: u32) -> String {
    if number == 1 {
        return name.into();
    }
    match name.rfind('.').filter(|dot| *dot > 0) {
        Some(dot) => format!("{} ({number}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({number})"),
    }
}

/// Keeps `bytes` once below the checkout and says where. No link is followed
/// and no other file replaced. Blocking.
pub(crate) fn keep(checkout: &Path, name: &str, bytes: &[u8]) -> Result<String, RpcError> {
    let failed = |_| refused("The file could not be copied into the workspace.");
    let writer = ConfinedFileWriter::open(checkout).map_err(failed)?;
    writer.ensure_directories(Path::new(FOLDER)).map_err(|_| {
        refused("`.cate/tmp` in this workspace is a link or not a folder, so nothing was copied.")
    })?;
    ignore_cate_folder(checkout, &writer).map_err(failed)?;
    // The folder's own too: a checkout may bring a `.cate/.gitignore` of its
    // own.
    let ignore = Path::new(FOLDER).join(".gitignore");
    match writer.read_unaliased(&ignore, 64) {
        Ok(found) if found == IGNORE.as_bytes() => {}
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => writer
            .publish_new_file(&ignore, IGNORE.as_bytes(), false)
            .map_err(failed)?,
        _ => {
            return Err(refused(
                "`.cate/tmp/.gitignore` is not Cate's own, so nothing was copied.",
            ));
        }
    }
    let name = clean(name);
    let wanted = sha256_hex(bytes);
    for number in 1..=NAMES {
        let target = Path::new(FOLDER).join(numbered(&name, number));
        match writer.read_unaliased(&target, MAX_BYTES) {
            Ok(found) if sha256_hex(&found) == wanted => {}
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
                match writer.publish_new_file(&target, bytes, false) {
                    Ok(()) => {}
                    Err(cause) if cause.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(cause) => return Err(failed(cause)),
                }
            }
            // Another file, a link or a folder has this name.
            _ => continue,
        }
        return checkout
            .join(target)
            .into_os_string()
            .into_string()
            .map_err(|_| refused("The workspace's path is not text."));
    }
    Err(refused(
        "There are too many files of this name in `.cate/tmp`.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn a_copy_cannot_name_its_way_out_and_never_replaces_another_file() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let base = run.root().canonicalize().unwrap();
        let checkout = base.join("checkout");
        fs::create_dir(&checkout).unwrap();
        let folder = checkout.join(FOLDER);
        for name in ["../../x", "/etc/passwd", "a\\..\\b", "..", "x/..", "a\0b\n"] {
            let copy = keep(&checkout, name, name.as_bytes()).unwrap();
            assert_eq!(Path::new(&copy).parent(), Some(folder.as_path()), "{copy}");
        }
        let first = keep(&checkout, "shot.png", b"one").unwrap();
        assert_eq!(Path::new(&first), folder.join("shot.png"));
        assert_eq!(keep(&checkout, "shot.png", b"one").unwrap(), first);
        fs::write(base.join("secret"), "two").unwrap();
        symlink(base.join("secret"), folder.join("shot (2).png")).unwrap();
        let second = keep(&checkout, "shot.png", b"two").unwrap();
        assert_eq!(Path::new(&second), folder.join("shot (3).png"));
        assert_eq!(fs::read(first).unwrap(), b"one");
    }
}
