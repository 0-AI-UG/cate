use super::{
    Code, ConfinedAppendStamp, ConfinedAppendWindow, ConfinedDirectory, HEADER_BYTES, ReadPlan,
    RpcError, Source, Value, WindowPage, error, normalize_title, normalized_timestamp, rpc,
    sha256_hex,
    stream::{Group, RecentPage, Record, ReverseRecords},
};
use cate_foundation::DirectoryEntryKind;
use rpc::ConversationRole;
use std::{
    io,
    path::{Path, PathBuf},
};

const MAX_BUCKET_ENTRIES: usize = 128;
const MAX_BUCKET_NAME_BYTES: usize = 32 * 1024;

pub(super) fn transcript_path(workspace: &Path, session: &str) -> PathBuf {
    let key = sha256_hex(workspace.as_os_str().as_encoded_bytes());
    Path::new(&key[..16]).join(session).join("messages.jsonl")
}

/// Resume binds the canonical session whose metadata names this workspace
/// and whose transcript keeps its first saved record. Kiro rewrites the
/// metadata on a title change, so only its identity is checked.
pub(super) fn resume_digest(
    directory: &ConfinedDirectory,
    header: &[u8],
    source: &Source,
    workspace: &Path,
) -> Option<String> {
    if transcript_path(workspace, &source.session) != source.relative {
        return None;
    }
    verified_metadata(directory, &source.relative, &source.session, workspace).ok()?;
    let end = header.iter().position(|byte| *byte == b'\n')?;
    serde_json::from_slice::<Value>(&header[..end])
        .ok()
        .filter(|first| first["payload"].is_object())
        .map(|_| sha256_hex(&header[..end]))
}

pub(super) struct Selection {
    pub(super) relative: PathBuf,
    pub(super) stamp: Option<ConfinedAppendStamp>,
    pub(super) title: Option<String>,
    parent_identity: (u64, u64),
}

impl Selection {
    pub(super) fn verify(
        &self,
        directory: &ConfinedDirectory,
        session: &str,
        workspace: &Path,
    ) -> Result<Option<String>, RpcError> {
        let metadata = verified_metadata(directory, &self.relative, session, workspace)?;
        if !directory
            .unaliased_directory_identity(self.relative.parent().expect("Kiro session parent"))
            .is_ok_and(|identity| identity == self.parent_identity)
        {
            return Err(unavailable());
        }
        Ok(metadata["title"].as_str().and_then(normalize_title))
    }
}

pub(super) fn resolve_source(
    directory: &ConfinedDirectory,
    root: &Path,
    source: &Source,
    workspace: &Path,
) -> Result<Selection, RpcError> {
    let canonical_parent = source.relative.parent().expect("Kiro session parent");
    match directory.unaliased_directory_identity(canonical_parent) {
        Ok(identity) => {
            return select(
                directory,
                source.relative.clone(),
                &source.session,
                workspace,
                identity,
            );
        }
        Err(failure) if failure.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(unavailable()),
    }
    // A client with workspace file access must not be able to supply fallback metadata.
    if root.starts_with(workspace) || workspace.starts_with(root) {
        return Err(unavailable());
    }
    let mut listing = directory
        .list_unaliased(Path::new("."))
        .map_err(|_| unavailable())?;
    let page = listing
        .next_page(MAX_BUCKET_ENTRIES, MAX_BUCKET_NAME_BYTES)
        .map_err(|_| unavailable())?;
    if !page.complete {
        return Err(error(
            Code::Gone,
            "Kiro session bucket scan exceeds its limits",
        ));
    }

    let mut transcript = None;
    let mut metadata_only = None;
    let mut metadata_ambiguous = false;
    for bucket in page.entries {
        let name = bucket.name.as_encoded_bytes();
        if bucket.kind != DirectoryEntryKind::Directory
            || name.len() != 16
            || !name
                .iter()
                .all(|&byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            continue;
        }
        let parent = Path::new(&bucket.name).join(&source.session);
        let Ok(identity) = directory.unaliased_directory_identity(&parent) else {
            continue;
        };
        let Ok(candidate) = select(
            directory,
            parent.join("messages.jsonl"),
            &source.session,
            workspace,
            identity,
        ) else {
            continue;
        };
        if candidate.stamp.is_some() {
            if transcript.replace(candidate).is_some() {
                return Err(error(Code::Gone, "Kiro session bucket is ambiguous"));
            }
        } else if metadata_only.replace(candidate).is_some() {
            metadata_ambiguous = true;
        }
    }
    if !listing.observation().unchanged().unwrap_or(false)
        || !matches!(directory.unaliased_directory_identity(canonical_parent), Err(failure) if failure.kind() == io::ErrorKind::NotFound)
    {
        return Err(error(
            Code::Conflict,
            "Kiro session buckets changed during discovery",
        ));
    }
    if transcript.is_none() && metadata_ambiguous {
        return Err(error(Code::Gone, "Kiro session bucket is ambiguous"));
    }
    let mut selection = transcript.or(metadata_only).ok_or_else(unavailable)?;
    selection.title = selection.verify(directory, &source.session, workspace)?;
    Ok(selection)
}

fn select(
    directory: &ConfinedDirectory,
    relative: PathBuf,
    session: &str,
    workspace: &Path,
    parent_identity: (u64, u64),
) -> Result<Selection, RpcError> {
    verified_metadata(directory, &relative, session, workspace)?;
    let stamp = match directory.append_stamp(&relative) {
        Ok(stamp) => Some(stamp),
        Err(failure) if failure.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(unavailable()),
    };
    let mut selection = Selection {
        relative,
        stamp,
        title: None,
        parent_identity,
    };
    selection.title = selection.verify(directory, session, workspace)?;
    Ok(selection)
}

fn verified_metadata(
    directory: &ConfinedDirectory,
    relative: &Path,
    session: &str,
    workspace: &Path,
) -> Result<Value, RpcError> {
    directory
        .read_unaliased(&relative.with_file_name("session.json"), HEADER_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|metadata| {
            metadata["id"] == session
                && metadata["workspacePaths"][0].as_str().map(Path::new) == Some(workspace)
        })
        .ok_or_else(unavailable)
}

fn unavailable() -> RpcError {
    error(Code::Gone, "verified Kiro transcript is unavailable")
}

pub(super) fn read_windows(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    window: &ConfinedAppendWindow,
) -> Result<WindowPage, RpcError> {
    let mut records = ReverseRecords::new(directory, plan, window);
    let mut pending: Option<(Option<String>, Group)> = None;
    let mut page = RecentPage::default();
    while let Some(Record {
        boundary,
        line,
        skipped_bytes,
    }) = records.next()?
    {
        if skipped_bytes
            && let Some((_, group)) = pending.take()
            && !page.push_verbatim(group, true)
        {
            break;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let payload = &record["payload"];
        let (role, execution) = match payload["type"].as_str() {
            Some("user") => (ConversationRole::User, None),
            Some("assistant") if payload["operationType"] == "Say" => (
                ConversationRole::Assistant,
                payload["executionId"].as_str().filter(|id| !id.is_empty()),
            ),
            _ => continue,
        };
        let Some(text) = payload["content"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        else {
            continue;
        };
        if pending
            .as_ref()
            .is_some_and(|(current, _)| execution.is_none() || current.as_deref() != execution)
            && let Some((_, group)) = pending.take()
            && !page.push_verbatim(group, false)
        {
            break;
        }
        let (_, group) = pending
            .get_or_insert_with(|| (execution.map(str::to_owned), Group::new(role, boundary)));
        group.prepend(text, "", normalized_timestamp(&record["timestamp"]));
    }
    if let Some((_, group)) = pending {
        page.push_verbatim(group, records.before > 0);
    }
    Ok(page.finish(records.before))
}

#[cfg(test)]
#[path = "kiro/phase2_metadata_validation.rs"]
mod phase2_metadata_validation;
