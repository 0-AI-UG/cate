use cate_foundation::{ConfinedFileWriter, FileContentVersion, JsonStore};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

const PREFIX: &str = "worktree-stage-";
const RECEIPT_SUFFIX: &str = ".owner";
const RECEIPT_BYTES: usize = 512;
type Identity = (u64, u64);

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    token: String,
    storage: Identity,
    stage: Identity,
}

fn valid_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn receipt_name(token: &str) -> PathBuf {
    PathBuf::from(format!("{PREFIX}{token}{RECEIPT_SUFFIX}"))
}

pub(in crate::repository::worktrees) fn path(storage: &Path, token: &str) -> PathBuf {
    storage.join(format!("{PREFIX}{token}"))
}

pub(super) fn record(storage: &Path, token: &str, stage: Identity) -> io::Result<()> {
    let storage_identity = storage_identity(storage)?;
    let receipt = Receipt {
        token: token.to_owned(),
        storage: storage_identity,
        stage,
    };
    let mut store = JsonStore::new(
        &storage.join(receipt_name(token)),
        RECEIPT_BYTES,
        |receipt: &Receipt| valid_token(&receipt.token),
    )
    .map_err(io::Error::other)?;
    if store.load_strict().map_err(io::Error::other)?.is_some() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    store.save(&receipt).map_err(io::Error::other)
}

fn storage_identity(storage: &Path) -> io::Result<Identity> {
    super::real_directory(storage)?.ok_or_else(|| io::ErrorKind::NotFound.into())
}

fn read_receipt(
    writer: &ConfinedFileWriter,
    name: &Path,
    token: &str,
    storage: Identity,
) -> Option<(Receipt, Vec<u8>)> {
    let bytes = writer.read_unaliased(name, RECEIPT_BYTES).ok()?;
    let receipt: Receipt = serde_json::from_slice(&bytes).ok()?;
    (receipt.token == token && receipt.storage == storage).then_some((receipt, bytes))
}

/// The live stage owner or durable creation journal proves the stage identity.
pub(in crate::repository::worktrees) fn cleanup(
    storage: &Path,
    token: &str,
    stage: Identity,
) -> io::Result<()> {
    let writer = ConfinedFileWriter::open(storage)?;
    let parent = File::open(storage)?;
    let storage_identity = storage_identity(storage)?;
    let name = receipt_name(token);
    let marker = read_receipt(&writer, &name, token, storage_identity)
        .filter(|(receipt, _)| receipt.stage == stage);
    cleanup_matching(
        storage,
        &writer,
        &parent,
        token,
        stage,
        marker.as_ref().map(|(_, bytes)| bytes.as_slice()),
    )
}

/// The exclusive workspace runtime lease excludes live stage owners here.
pub(in crate::repository::worktrees) fn reclaim(
    storage: &Path,
    retained: impl Fn(&str) -> bool,
) -> io::Result<()> {
    let writer = ConfinedFileWriter::open(storage)?;
    let parent = File::open(storage)?;
    let storage_identity = storage_identity(storage)?;
    for entry in fs::read_dir(storage)?.take(super::MAX_GIT_METADATA_ENTRIES) {
        let entry = entry?;
        let name = entry.file_name();
        let Some(token) = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX)?.strip_suffix(RECEIPT_SUFFIX))
        else {
            continue;
        };
        if !valid_token(token) || retained(token) {
            continue;
        }
        if let Some((receipt, bytes)) =
            read_receipt(&writer, Path::new(&name), token, storage_identity)
        {
            cleanup_matching(
                storage,
                &writer,
                &parent,
                token,
                receipt.stage,
                Some(&bytes),
            )?;
        }
    }
    Ok(())
}

fn cleanup_matching(
    storage: &Path,
    writer: &ConfinedFileWriter,
    parent: &File,
    token: &str,
    stage: Identity,
    receipt: Option<&[u8]>,
) -> io::Result<()> {
    let directory = path(storage, token);
    let name = directory.file_name().expect("private stage name");
    let scoped = writer.open_directory_publisher(Path::new("."))?;
    match scoped.child_directory_identity(name) {
        Ok(Some(current)) if current == stage => {
            // Anchor a visible creation receipt before discarding its source.
            parent.sync_all()?;
            fs::remove_dir_all(directory)?;
            parent.sync_all()?;
        }
        Ok(None) => {}
        // A replaced or unreadable slot supplies no authority to remove it.
        _ => return Ok(()),
    }
    if let Some(bytes) = receipt {
        writer.remove_matching(&receipt_name(token), FileContentVersion::of(bytes))?;
    }
    Ok(())
}
