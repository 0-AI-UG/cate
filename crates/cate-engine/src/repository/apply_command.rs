//! The shell command that applies a whole comparison elsewhere (legacy
//! `vcs.applyCommand`). Patches are rendered from the sides the comparison
//! views read, so no Git program, filter or text conversion configured by the
//! repository runs. A file without a complete patch refuses the command.

use super::{
    RepositoryRead, combined,
    comparison::{self, CapturedSide, PatchSide},
    error, status, unverifiable,
    user_git::HostedGit,
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    MAX_CONTROL_BYTES, RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{ApplyCommandCursor, ApplyCommandPart, Comparison, DiffHunk, DiffSide},
};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    io::{self, Write as _},
    ops::Range,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(test)]
mod tests;

const CONTEXT_LINES: usize = 3;
/// Electron copies this much.
const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;
/// One reply holds this much of the command, with its JSON escapes.
const PART_BYTES: usize = MAX_CONTROL_BYTES / 2;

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
    let hash = read.repo.object_hash();
    for (old_path, path) in files(read, directory, comparison, ignore_whitespace, cancelled)? {
        if cancelled.load(Ordering::Relaxed) {
            return Err(status::cancelled_error());
        }
        let (old, new) = comparison::patch_sides(read, directory, comparison, &old_path, &path)?;
        patch.push_str(&file_patch(&old_path, &path, &old, &new, hash)?);
        if patch.len() > MAX_PATCH_BYTES {
            return Err(too_large());
        }
    }
    if patch.is_empty() {
        return Err(error(
            RpcErrorCode::Conflict,
            "The comparison has no changes to copy",
        ));
    }
    Ok(command(root, &patch))
}

/// The part of `command` that `after` asks for.
pub(super) fn part(
    command: &str,
    after: Option<&ApplyCommandCursor>,
) -> Result<ApplyCommandPart, RpcError> {
    let digest = Sha256::digest(command);
    let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let start = after.map_or(0, |after| after.offset as usize);
    let rest = command
        .get(start..)
        .filter(|_| after.is_none_or(|after| after.digest == digest))
        .ok_or_else(|| {
            error(
                RpcErrorCode::Conflict,
                "The comparison changed. Copy the command again.",
            )
        })?;
    let mut bytes = 0;
    let end = rest
        .char_indices()
        .find_map(|(at, char)| {
            // JSON writes a control character as `\u001b`.
            bytes += if char.is_ascii_control() {
                6
            } else {
                char.len_utf8().max(2)
            };
            (bytes > PART_BYTES).then_some(at)
        })
        .unwrap_or(rest.len());
    let next = start + end;
    Ok(ApplyCommandPart {
        text: rest[..end].to_owned(),
        next: (next < command.len()).then(|| ApplyCommandCursor {
            offset: next.try_into().unwrap_or(u32::MAX),
            digest,
        }),
    })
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
    hash: gix::hash::Kind,
) -> Result<String, RpcError> {
    let incomplete = || {
        error(
            RpcErrorCode::Conflict,
            &format!("A complete patch cannot be exported for {}", path.display()),
        )
    };
    let bytes = |side: &PatchSide| match &side.content {
        CapturedSide::Missing => Ok(None),
        CapturedSide::Bytes(bytes) => Ok(Some(bytes.clone())),
        CapturedSide::TooLarge | CapturedSide::Unsupported => Err(incomplete()),
    };
    let (old_bytes, new_bytes) = (bytes(old)?, bytes(new)?);
    let (created, deleted) = (old_bytes.is_none(), new_bytes.is_none());
    if created && deleted {
        return Ok(String::new());
    }
    let text = |bytes: Option<&Vec<u8>>| match bytes {
        None => DiffSide::Missing,
        Some(bytes) => comparison::text_or_binary(bytes.clone()),
    };
    let sides = [text(old_bytes.as_ref()), text(new_bytes.as_ref())];
    let binary = sides.contains(&DiffSide::Binary);
    let hunks = if binary {
        Vec::new()
    } else {
        comparison::hunks(&sides[0], &sides[1]).ok_or_else(incomplete)?
    };
    let renamed = old_path != path && !created && !deleted;
    let mode_changed = !created && !deleted && old.executable != new.executable;
    if old_bytes == new_bytes && !renamed && !mode_changed {
        return Ok(String::new());
    }

    // A created or deleted file has one path, which Git names on both sides.
    let old_name = if created { path } else { old_path };
    let new_name = if deleted { old_name } else { path };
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
    if created {
        line(format!("new file mode {}", mode(new)));
    } else if deleted {
        line(format!("deleted file mode {}", mode(old)));
    } else if mode_changed {
        line(format!("old mode {}", mode(old)));
        line(format!("new mode {}", mode(new)));
    }
    if renamed {
        line(format!("rename from {}", quoted("", old_path)));
        line(format!("rename to {}", quoted("", path)));
    }
    if binary && old_bytes != new_bytes {
        let id = |bytes: Option<&Vec<u8>>| match bytes {
            None => Ok(hash.null()),
            Some(bytes) => gix::objs::compute_hash(hash, gix::objs::Kind::Blob, bytes)
                .map_err(|_| unverifiable()),
        };
        // Git applies a binary patch only between the named contents.
        line(format!(
            "index {}..{}",
            id(old_bytes.as_ref())?,
            id(new_bytes.as_ref())?
        ));
        line("GIT binary patch".into());
        for bytes in [new_bytes, old_bytes] {
            write_literal(&mut out, &bytes.unwrap_or_default()).map_err(|_| incomplete())?;
        }
    } else if !hunks.is_empty() {
        line(match created {
            false => format!("--- {}", header_name("a/", old_path)),
            true => "--- /dev/null".into(),
        });
        line(match deleted {
            false => format!("+++ {}", header_name("b/", path)),
            true => "+++ /dev/null".into(),
        });
        let text = |side: &DiffSide| match side {
            DiffSide::Text { text } => text.clone(),
            _ => String::new(),
        };
        write_hunks(&mut out, &text(&sides[0]), &text(&sides[1]), &hunks);
    }
    Ok(out)
}

/// One whole content in Git's binary patch format: compressed, in lines of 52
/// bytes that name their length and are written in base 85.
fn write_literal(out: &mut String, bytes: &[u8]) -> io::Result<()> {
    const DIGITS: &[u8; 85] =
        b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";
    let mut writer =
        gix::zlib::stream::deflate::Write::new(Vec::new(), gix::zlib::Compression::DEFAULT);
    writer.write_all(bytes)?;
    writer.flush()?;
    let _ = writeln!(out, "literal {}", bytes.len());
    for line in writer.into_inner().chunks(52) {
        let length = line.len() as u8;
        out.push(char::from(match length {
            ..=26 => b'A' + length - 1,
            _ => b'a' + length - 27,
        }));
        for word in line.chunks(4) {
            let mut padded = [0; 4];
            padded[..word.len()].copy_from_slice(word);
            let value = u32::from_be_bytes(padded);
            for power in [85_u32.pow(4), 85_u32.pow(3), 85_u32.pow(2), 85, 1] {
                out.push(char::from(DIGITS[(value / power % 85) as usize]));
            }
        }
        out.push('\n');
    }
    out.push('\n');
    Ok(())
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
