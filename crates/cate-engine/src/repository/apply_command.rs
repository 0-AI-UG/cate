//! The shell command that applies a whole comparison elsewhere (legacy
//! `vcs.applyCommand`). Patches are rendered from the sides the comparison
//! views read, so no Git program, filter or text conversion configured by the
//! repository runs. A file without a complete text patch refuses the command.

use super::{
    RepositoryRead, combined,
    comparison::{self, PatchSide},
    error, status, unverifiable,
    user_git::HostedGit,
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    MAX_CONTROL_BYTES, RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{Comparison, DiffHunk, DiffSide},
};
use std::{
    fmt::Write as _,
    ops::Range,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(test)]
mod tests;

const CONTEXT_LINES: usize = 3;
/// The command and its JSON escapes fit in one reply.
const MAX_COMMAND_BYTES: usize = MAX_CONTROL_BYTES - 1024;

pub(super) fn read_primary(
    root: &Path,
    git: HostedGit,
    comparison: Option<&Comparison>,
    ignore_whitespace: bool,
    cancelled: &AtomicBool,
) -> Result<String, RpcError> {
    let read = RepositoryRead::open_with(root, git)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    let directory = ConfinedDirectory::open(root).map_err(|_| unverifiable())?;
    self::read(&read, &directory, comparison, ignore_whitespace, cancelled)
}

/// Absent `comparison` is HEAD versus the checkout.
pub(super) fn read(
    read: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    comparison: Option<&Comparison>,
    ignore_whitespace: bool,
    cancelled: &AtomicBool,
) -> Result<String, RpcError> {
    let root = read.root.to_str().ok_or_else(|| {
        error(
            RpcErrorCode::InvalidRequest,
            "The repository path cannot be written in a command",
        )
    })?;
    let mut patch = String::new();
    for (old_path, path) in files(read, directory, comparison, ignore_whitespace, cancelled)? {
        if cancelled.load(Ordering::Relaxed) {
            return Err(status::cancelled_error());
        }
        let (old, new) = comparison::patch_sides(read, directory, comparison, &old_path, &path)?;
        patch.push_str(&file_patch(&old_path, &path, &old, &new)?);
        if patch.len() > MAX_COMMAND_BYTES {
            return Err(too_large());
        }
    }
    if patch.is_empty() {
        return Err(error(
            RpcErrorCode::Conflict,
            "The comparison has no changes to copy",
        ));
    }
    let command = command(root, &patch);
    if serde_json::to_string(&command).map_or(true, |json| json.len() > MAX_COMMAND_BYTES) {
        return Err(too_large());
    }
    Ok(command)
}

/// The old and new path of every compared file.
fn files(
    read: &RepositoryRead<'_>,
    directory: &ConfinedDirectory,
    comparison: Option<&Comparison>,
    ignore_whitespace: bool,
    cancelled: &AtomicBool,
) -> Result<Vec<(PathBuf, PathBuf)>, RpcError> {
    let pair = |old: FilePath, new: FilePath| {
        Ok((comparison::file_path(old)?, comparison::file_path(new)?))
    };
    let Some(comparison) = comparison else {
        let mut rows = Vec::new();
        let mut after = None;
        loop {
            let page = combined::read_status(
                read,
                directory,
                ignore_whitespace,
                after.as_ref(),
                cancelled,
            )?;
            if page.truncated {
                return Err(too_large());
            }
            rows.extend(page.rows);
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        return rows
            .into_iter()
            .map(|row| {
                let old = row.staged.and_then(|staged| staged.previous_path);
                let new = row.working.map(|working| working.path);
                pair(
                    old.unwrap_or_else(|| row.index_path.clone()),
                    new.unwrap_or(row.index_path),
                )
            })
            .collect();
    };
    let list = status::opened_changed_files(
        read,
        directory,
        comparison.clone(),
        ignore_whitespace,
        cancelled,
    )?;
    if list.truncated {
        return Err(too_large());
    }
    list.files
        .into_iter()
        .map(|file| {
            pair(
                file.previous_path.unwrap_or_else(|| file.path.clone()),
                file.path,
            )
        })
        .collect()
}

fn too_large() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "The comparison is too large to copy. Export it with git diff instead.",
    )
}

/// The patch as a quoted here-document, so the shell expands nothing in it.
fn command(root: &str, patch: &str) -> String {
    let mut marker = "CATE_DIFF_PATCH".to_owned();
    while patch.lines().any(|line| line == marker) {
        marker.push('_');
    }
    let root = root.replace('\'', "'\"'\"'");
    format!("git -C '{root}' apply <<'{marker}'\n{patch}{marker}")
}

/// One file in Git's extended diff format; empty when nothing changed.
fn file_patch(
    old_path: &Path,
    path: &Path,
    old: &PatchSide,
    new: &PatchSide,
) -> Result<String, RpcError> {
    let incomplete = || {
        error(
            RpcErrorCode::Conflict,
            &format!("A complete patch cannot be exported for {}", path.display()),
        )
    };
    let side = |side: &PatchSide| match &side.content {
        DiffSide::Missing => Ok(None),
        DiffSide::Text { text } => Ok(Some(text.clone())),
        DiffSide::Binary | DiffSide::TooLarge | DiffSide::Unsupported => Err(incomplete()),
    };
    let (old_text, new_text) = (side(old)?, side(new)?);
    if old_text.is_none() && new_text.is_none() {
        return Ok(String::new());
    }
    let hunks = comparison::hunks(&old.content, &new.content).ok_or_else(incomplete)?;
    let renamed = old_path != path && old_text.is_some() && new_text.is_some();
    let mode_changed = old_text.is_some() && new_text.is_some() && old.executable != new.executable;
    if old_text == new_text && !renamed && !mode_changed {
        return Ok(String::new());
    }

    // A created or deleted file has one path, which Git names on both sides.
    let old_name = if old_text.is_some() { old_path } else { path };
    let new_name = if new_text.is_some() { path } else { old_name };
    let mut out = format!(
        "diff --git {} {}\n",
        quoted("a/", old_name),
        quoted("b/", new_name)
    );
    let mode = |side: &PatchSide| if side.executable { "100755" } else { "100644" };
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    if old_text.is_none() {
        line(format!("new file mode {}", mode(new)));
    } else if new_text.is_none() {
        line(format!("deleted file mode {}", mode(old)));
    } else if mode_changed {
        line(format!("old mode {}", mode(old)));
        line(format!("new mode {}", mode(new)));
    }
    if renamed {
        line(format!("rename from {}", quoted("", old_path)));
        line(format!("rename to {}", quoted("", path)));
    }
    if !hunks.is_empty() {
        line(match old_text {
            Some(_) => format!("--- {}", header_name("a/", old_path)),
            None => "--- /dev/null".into(),
        });
        line(match new_text {
            Some(_) => format!("+++ {}", header_name("b/", path)),
            None => "+++ /dev/null".into(),
        });
        write_hunks(
            &mut out,
            old_text.as_deref().unwrap_or_default(),
            new_text.as_deref().unwrap_or_default(),
            &hunks,
        );
    }
    Ok(out)
}

/// `hunks` in unified form with three context lines.
pub(crate) fn write_hunks(out: &mut String, old: &str, new: &str, hunks: &[DiffHunk]) {
    let old: Vec<_> = old.split_inclusive('\n').collect();
    let new: Vec<_> = new.split_inclusive('\n').collect();
    let mut rest = hunks;
    while let Some(first) = rest.first() {
        // Changes whose contexts touch share one hunk.
        let joined = rest
            .windows(2)
            .take_while(|pair| (pair[1].old_start - pair[0].old_end) as usize <= 2 * CONTEXT_LINES)
            .count()
            + 1;
        let (group, later) = rest.split_at(joined);
        rest = later;
        let last = &group[joined - 1];
        let lead = CONTEXT_LINES.min(first.old_start as usize);
        let trail = CONTEXT_LINES.min(old.len() - last.old_end as usize);
        let old_range = first.old_start as usize - lead..last.old_end as usize + trail;
        let new_range = first.new_start as usize - lead..last.new_end as usize + trail;
        let _ = writeln!(out, "@@ -{} +{} @@", span(&old_range), span(&new_range));
        let mut at = old_range.start;
        for hunk in group {
            write_lines(out, ' ', &old[at..hunk.old_start as usize]);
            write_lines(
                out,
                '-',
                &old[hunk.old_start as usize..hunk.old_end as usize],
            );
            write_lines(
                out,
                '+',
                &new[hunk.new_start as usize..hunk.new_end as usize],
            );
            at = hunk.old_end as usize;
        }
        write_lines(out, ' ', &old[at..old_range.end]);
    }
}

/// An empty range names the line before it, as Git writes it.
fn span(range: &Range<usize>) -> String {
    let start = if range.is_empty() {
        range.start
    } else {
        range.start + 1
    };
    format!("{start},{}", range.len())
}

fn write_lines(out: &mut String, prefix: char, lines: &[&str]) {
    for line in lines {
        out.push(prefix);
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push_str("\n\\ No newline at end of file\n");
        }
    }
}

/// A file header ends a name that holds a space with a tab, as Git does.
fn header_name(prefix: &str, path: &Path) -> String {
    let mut name = quoted(prefix, path);
    if !name.starts_with('"') && name.contains(' ') {
        name.push('\t');
    }
    name
}

/// Git's C-style quoting of a name with control, quote or non-ASCII bytes.
fn quoted(prefix: &str, path: &Path) -> String {
    let bytes = path.as_os_str().as_bytes();
    let plain = |byte: &u8| (b' '..=b'~').contains(byte) && !matches!(byte, b'"' | b'\\');
    let mut name = prefix.to_owned();
    if bytes.iter().all(plain) {
        name.extend(bytes.iter().map(|byte| char::from(*byte)));
        return name;
    }
    for byte in bytes {
        if plain(byte) {
            name.push(char::from(*byte));
        } else {
            let _ = write!(name, "\\{byte:03o}");
        }
    }
    format!("\"{name}\"")
}
