//! The changed files between two snapshots, with their lines.

use super::{MAX_LIST_BYTES, MAX_PATCH_BYTES, Snapshot, refused, unverifiable};
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::ChangeKind};
use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::PathBuf};

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    /// Relative to the checkout.
    pub path: PathBuf,
    pub kind: ChangeKind,
    /// Its unified hunks; `None` when its lines are not known.
    pub patch: Option<String>,
}

impl Snapshot<'_> {
    pub(super) fn difference(&self, old: &str, new: &str) -> Result<Vec<Change>, RpcError> {
        let arguments = [
            "diff-tree",
            "-r",
            "-z",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
        ];
        let with_lines = [&arguments[..], &["--patch", old, new]].concat();
        match self.git(&with_lines, MAX_PATCH_BYTES) {
            Ok(output) => {
                if let Some(changes) = changes(&output, true) {
                    return Ok(changes);
                }
            }
            // Too much together, or an old content the repository lent is gone.
            Err(cause) if refused(&cause) || cause.code == RpcErrorCode::ResourceExhausted => {}
            Err(cause) => return Err(cause),
        }
        let only_names = [&arguments[..], &[old, new]].concat();
        let output = self.git(&only_names, MAX_LIST_BYTES)?;
        changes(&output, false).ok_or_else(unverifiable)
    }
}

/// Reads `git diff-tree -z --raw`, and the patches after it. `None` when the
/// patches do not belong to the names one by one.
fn changes(output: &[u8], with_lines: bool) -> Option<Vec<Change>> {
    let mut rest = output;
    let field = |rest: &mut &[u8]| {
        let end = rest.iter().position(|byte| *byte == 0)?;
        let field = &rest[..end];
        *rest = &rest[end + 1..];
        Some(field.to_vec())
    };
    let mut changes = Vec::new();
    let mut sections = Vec::new();
    while rest.first() == Some(&b':') {
        let status = field(&mut rest)?;
        let (kind, patches) = match status.last()? {
            b'A' => (ChangeKind::Added, 1),
            b'D' => (ChangeKind::Deleted, 1),
            b'M' => (ChangeKind::Modified, 1),
            // A file that became a link, or the other way round.
            b'T' => (ChangeKind::Modified, 2),
            _ => return None,
        };
        sections.push(patches);
        changes.push(Change {
            path: PathBuf::from(OsStr::from_bytes(&field(&mut rest)?)),
            kind,
            patch: None,
        });
    }
    if !with_lines || changes.is_empty() {
        return Some(changes);
    }
    let patches = String::from_utf8_lossy(rest.strip_prefix(b"\0")?);
    let mut starts: Vec<_> = patches
        .match_indices("diff --git ")
        .map(|(start, _)| start)
        .filter(|start| *start == 0 || patches.as_bytes()[start - 1] == b'\n')
        .collect();
    if starts.len() != sections.iter().sum::<usize>() {
        return None;
    }
    starts.push(patches.len());
    let mut first = 0;
    for (change, sections) in changes.iter_mut().zip(sections) {
        if sections == 1 {
            let section = &patches[starts[first]..starts[first + 1]];
            change.patch = section
                .find("\n@@ ")
                .map(|hunks| section[hunks + 1..].to_owned());
        }
        first += sections;
    }
    Some(changes)
}
