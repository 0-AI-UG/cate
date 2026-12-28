//! Copies Cate puts among a checkout's temporary files, so that an agent and a
//! file panel read them: what a phone attaches to a prompt, and a file from
//! outside that a chat opens. Each is kept once, under the hash of its bytes.

use crate::repository::worktrees::start::ignore_cate_folder;
use cate_foundation::{ConfinedFileWriter, FileContentVersion, sha256_hex};
use cate_protocol::{RpcError, RpcErrorCode, file_rpc::MAX_AGENT_IMAGE_BYTES};
use std::{
    fs, io,
    path::Path,
    time::{Duration, SystemTime},
};

/// Where drops and drafts lie too, in the checkout.
const FOLDER: &str = ".cate/tmp";
const IGNORE: &str = "*\n";
/// A copy unused this long goes when the next one is made: days, as a queued
/// prompt may still name it.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub(crate) const MAX_BYTES: usize = MAX_AGENT_IMAGE_BYTES as usize;
/// Copies are `cate-<hash>-<name>`; nothing else is ever removed.
const PREFIX: &str = "cate-";
const HASH: usize = 16;
const NAME_BYTES: usize = 100;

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
            c if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') => c,
            _ => '-',
        })
        .collect();
    let mut start = safe.len().saturating_sub(NAME_BYTES);
    while !safe.is_char_boundary(start) {
        start += 1;
    }
    safe[start..].to_owned()
}

/// Whether `name` is one `keep` gives.
fn own(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(hash, _)| hash.len() == HASH && hash.bytes().all(|b| b.is_ascii_hexdigit()))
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
    let hash = sha256_hex(bytes);
    let file = format!("{PREFIX}{}-{}", &hash[..HASH], clean(name));
    let target = Path::new(FOLDER).join(&file);
    match writer.read_unaliased(&target, MAX_BYTES) {
        Ok(found) if found == bytes => {
            // Used again: its days start over.
            let _ = fs::File::open(checkout.join(&target))
                .and_then(|found| found.set_modified(SystemTime::now()));
        }
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => writer
            .publish_new_file(&target, bytes, false)
            .map_err(failed)?,
        _ => {
            return Err(refused(
                "Another file already lies where the copy would go.",
            ));
        }
    }
    drop_old(&writer, checkout, &file);
    checkout
        .join(target)
        .into_os_string()
        .into_string()
        .map_err(|_| refused("The workspace's path is not text."))
}

/// Removes old copies; one that stays is tried again next time.
fn drop_old(writer: &ConfinedFileWriter, checkout: &Path, keep: &str) {
    let Ok(entries) = fs::read_dir(checkout.join(FOLDER)) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let old = entry
            .metadata()
            .and_then(|found| found.modified())
            .ok()
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .is_some_and(|age| age > KEPT);
        if name == keep || !own(&name) || !old {
            continue;
        }
        let path = Path::new(FOLDER).join(&name);
        if let Ok(bytes) = writer.read_unaliased(&path, MAX_BYTES) {
            let _ = writer.remove_matching(&path, FileContentVersion::of(&bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_cannot_name_its_way_out_and_only_cates_old_copies_go() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let checkout = run.root().canonicalize().unwrap().join("checkout");
        fs::create_dir(&checkout).unwrap();
        for name in ["../../x", "/etc/passwd", "a\\..\\b", "..", "x/..", "a\0b\n"] {
            let copy = keep(&checkout, name, name.as_bytes()).unwrap();
            assert_eq!(
                Path::new(&copy).parent(),
                Some(checkout.join(FOLDER).as_path()),
                "{copy}"
            );
        }
        let long_ago = SystemTime::now() - KEPT * 2;
        let age = |file: &Path| {
            fs::File::open(file)
                .unwrap()
                .set_modified(long_ago)
                .unwrap()
        };
        let drop = checkout.join(FOLDER).join("report.pdf");
        fs::write(&drop, "a person's").unwrap();
        age(&drop);
        let old = keep(&checkout, "old.png", b"old").unwrap();
        let reused = keep(&checkout, "reused.png", b"reused").unwrap();
        age(Path::new(&old));
        age(Path::new(&reused));
        assert_eq!(keep(&checkout, "reused.png", b"reused").unwrap(), reused);
        assert!(!Path::new(&old).exists());
        assert!(drop.exists());
        assert!(fs::metadata(&reused).unwrap().modified().unwrap() > long_ago);

        fs::write(&reused, "changed by someone").unwrap();
        assert!(keep(&checkout, "reused.png", b"reused").is_err());
        assert_eq!(fs::read(&reused).unwrap(), b"changed by someone");
    }
}
