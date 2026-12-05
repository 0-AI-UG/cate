use super::{MAX_FILES_PER_EDIT, MAX_FRAGMENT_BYTES, MAX_PATH_BYTES};

mod grok;
use cate_model::AgentProvider;
use cate_protocol::{
    agent_rpc::{EditCoverage, EditDiff, EditFile},
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, ChangedFile, DiffSide, FileDiff},
};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, open, openat, statat};
use rustix::io::Errno;
use serde_json::Value;
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

pub(super) struct Report<'a> {
    /// The provider's operation ID, when it reports one.
    pub tool: Option<&'a str>,
    pub cwd: &'a Path,
    pub files: Vec<EditDiff>,
}

pub(in crate::workspace::trust) fn reports_edit(payload: &Value) -> bool {
    matches!(
        (
            payload["hook_event_name"].as_str(),
            payload["tool_name"].as_str()
        ),
        (
            Some("PostToolUse"),
            Some("Edit" | "MultiEdit" | "Write" | "apply_patch" | "fileChange")
        ) | (Some("PostToolUse" | "postToolUse"), Some("str_replace"))
            | (Some("afterFileEdit"), _)
    ) || (payload["hook_event_name"] == "postToolUse" && payload["tool_input"]["patch"].is_string())
        || (payload["type"] == "tool_execution_end" && payload["edit"].is_object())
        || grok::reports_edit(payload)
        || opencode_edit_part(payload).is_some()
}

fn opencode_edit_part(payload: &Value) -> Option<&Value> {
    let part = &payload["part"];
    (payload["type"] == "message.part.updated"
        && part["type"] == "tool"
        && matches!(part["tool"].as_str(), Some("edit" | "write"))
        && part["state"]["status"] == "completed"
        && payload["sessionID"].is_string()
        && part["sessionID"] == payload["sessionID"])
        .then_some(part)
}

fn inside(root: &Path, cwd: &Path) -> bool {
    cwd.strip_prefix(root)
        .is_ok_and(|relative| relative.components().all(normal))
}

pub(super) fn capture<'a>(
    provider: AgentProvider,
    root: &Path,
    payload: &'a Value,
) -> Option<Report<'a>> {
    match provider {
        AgentProvider::OpenCode => return opencode(root, payload),
        AgentProvider::Cursor => return cursor(root, payload),
        AgentProvider::Pi => return pi(root, payload),
        AgentProvider::Grok => return grok::capture(root, payload),
        AgentProvider::ClaudeCode | AgentProvider::Codex | AgentProvider::Kiro => {}
    }
    let tool = payload["tool_use_id"]
        .as_str()
        .filter(|id| super::valid_id(id))?;
    let cwd = Path::new(payload["cwd"].as_str()?);
    if !inside(root, cwd) {
        return None;
    }
    let input = &payload["tool_input"];
    let files = match (
        provider,
        payload["hook_event_name"].as_str()?,
        payload["tool_name"].as_str()?,
    ) {
        (AgentProvider::ClaudeCode, "PostToolUse", "Edit") => {
            let path = relative(root, cwd, input["file_path"].as_str()?)?;
            vec![replacement(
                path,
                input["old_string"].as_str()?,
                input["new_string"].as_str()?,
            )?]
        }
        (AgentProvider::ClaudeCode, "PostToolUse", "MultiEdit") => {
            let path = relative(root, cwd, input["file_path"].as_str()?)?;
            vec![replacements(
                path,
                input["edits"].as_array()?,
                "old_string",
                "new_string",
            )?]
        }
        (AgentProvider::ClaudeCode, "PostToolUse", "Write") => {
            // Claude reports whether Write created or replaced the file, and
            // the replaced text. Never read the file after the fact: it may
            // already contain later writes.
            let path = relative(root, cwd, input["file_path"].as_str()?)?;
            let after = input["content"].as_str()?;
            let response = &payload["tool_response"];
            if response.is_null() {
                // Without the replaced text, record which file it wrote.
                return Some(Report {
                    tool: Some(tool),
                    cwd,
                    files: vec![file(path, None, ChangeKind::Modified, None)],
                });
            }
            if relative(root, cwd, response["filePath"].as_str()?)? != path
                || response["content"].as_str()? != after
            {
                return None;
            }
            match response["type"].as_str()? {
                "create" => vec![creation(path, after)],
                "update" => vec![replacement(
                    path,
                    response["originalFile"].as_str()?,
                    after,
                )?],
                _ => return None,
            }
        }
        (AgentProvider::Codex, "PostToolUse", "apply_patch")
            if payload["tool_response"]["content"].is_array() =>
        {
            // A structured response reports each file's before and after
            // text (legacy typed diffs).
            structured_diffs(root, cwd, payload["tool_response"]["content"].as_array()?)?
        }
        (AgentProvider::Codex, "PostToolUse", "fileChange") => {
            // App-server fileChange items carry a path and unified diff per
            // file.
            file_changes(root, cwd, input["changes"].as_array()?)?
        }
        (AgentProvider::Codex, "PostToolUse", "apply_patch") => {
            // Codex's command-wrapped hook carries the completed tool output.
            // A failure here may have partially applied a patch. Its input is
            // insufficient evidence for which files were actually changed.
            const SUCCESS: &str = "Success. Updated the following files:";
            let mut output = payload["tool_response"].as_str()?.lines();
            if !match output.next()? {
                SUCCESS => true,
                "Exit code: 0" => output.any(|line| line == SUCCESS),
                _ => false,
            } {
                return None;
            }
            let command = input["command"].as_str().or_else(|| input.as_str())?;
            patch(root, cwd, command)?
        }
        (AgentProvider::Kiro, "PostToolUse" | "postToolUse", "str_replace") => {
            let path = relative(root, cwd, input["path"].as_str()?)?;
            let response = &payload["tool_response"];
            let successful = response["success"] == true
                || response.as_str().is_some_and(|text| {
                    text.trim_end_matches(['\r', '\n'])
                        .strip_prefix("Replaced text in ")
                        .and_then(|reported| relative(root, cwd, reported))
                        .as_ref()
                        == Some(&path)
                });
            if !successful
                || payload["success"] == false
                || !payload["error_type"].is_null()
                || response["is_error"] == true
                || [&response["status"], &payload["status"]]
                    .into_iter()
                    .any(|status| matches!(status.as_str(), Some("error" | "failed" | "declined")))
            {
                return None;
            }
            vec![replacement(
                path,
                input["oldStr"].as_str()?,
                input["newStr"].as_str()?,
            )?]
        }
        _ => return None,
    };
    (!files.is_empty()).then_some(Report {
        tool: Some(tool),
        cwd,
        files,
    })
}

fn opencode<'a>(root: &Path, payload: &'a Value) -> Option<Report<'a>> {
    let part = opencode_edit_part(payload)?;
    let tool = part["callID"].as_str().filter(|id| super::valid_id(id))?;
    let cwd = Path::new(payload["directory"].as_str()?);
    if !inside(root, cwd) {
        return None;
    }
    let state = &part["state"];
    let input = &state["input"];
    let path = relative(root, cwd, input["filePath"].as_str()?)?;
    if part["tool"] == "write" {
        // A whole-file write reports whether the file existed, but no
        // before image. OpenCode may format the written text.
        let metadata = &state["metadata"];
        let reported = metadata["filepath"]
            .as_str()
            .filter(|path| Path::new(path).is_absolute())?;
        if relative(root, cwd, reported)? != path || !input["content"].is_string() {
            return None;
        }
        let kind = match metadata["exists"].as_bool()? {
            true => ChangeKind::Modified,
            false => ChangeKind::Added,
        };
        return Some(Report {
            tool: Some(tool),
            cwd,
            files: vec![file(path, None, kind, None)],
        });
    }
    let before = input["oldString"].as_str()?;
    let after = input["newString"].as_str()?;
    let edit = if before.is_empty() {
        opencode_creation(root, cwd, path, after, state)?
    } else {
        replacement(path, before, after)?
    };
    Some(Report {
        tool: Some(tool),
        cwd,
        files: vec![edit],
    })
}

/// Cursor's afterFileEdit is its authoritative edit report; its generic
/// postToolUse Write carries only the new contents of the same edit. The
/// event names no operation, so each delivery is its own record. Other
/// generic tools count when their input is a patch (legacy `edits.ts`).
fn cursor<'a>(root: &Path, payload: &'a Value) -> Option<Report<'a>> {
    let cwd = Path::new(payload["workspace_roots"][0].as_str()?);
    if !inside(root, cwd) {
        return None;
    }
    match payload["hook_event_name"].as_str()? {
        "afterFileEdit" => {}
        "postToolUse" if payload["tool_name"] != "Write" => {
            let tool = payload["tool_use_id"]
                .as_str()
                .filter(|id| super::valid_id(id))?;
            let failed = payload["tool_output"]
                .as_str()
                .and_then(|output| serde_json::from_str::<Value>(output).ok())
                .is_some_and(|output| output["success"] == false);
            if failed {
                return None;
            }
            let files = patch(root, cwd, payload["tool_input"]["patch"].as_str()?)?;
            return (!files.is_empty()).then_some(Report {
                tool: Some(tool),
                cwd,
                files,
            });
        }
        _ => return None,
    }
    let tool = match &payload["tool_use_id"] {
        Value::Null => None,
        id => Some(id.as_str().filter(|id| super::valid_id(id))?),
    };
    let path = relative(root, cwd, payload["file_path"].as_str()?)?;
    let file = replacements(
        path,
        payload["edits"].as_array()?,
        "old_string",
        "new_string",
    )?;
    Some(Report {
        tool,
        cwd,
        files: vec![file],
    })
}

/// Cate's Pi extension forwards the arguments of a successful built-in
/// `edit` or `write` call, and whether a written file existed when the call
/// started. Oversized arguments arrive as the path alone.
fn pi<'a>(root: &Path, payload: &'a Value) -> Option<Report<'a>> {
    if payload["type"] != "tool_execution_end"
        || payload["executed"] == false
        || payload["isError"] != false
    {
        return None;
    }
    let tool = payload["toolCallId"]
        .as_str()
        .filter(|id| super::valid_id(id))?;
    let cwd = Path::new(payload["cwd"].as_str()?);
    if !inside(root, cwd) {
        return None;
    }
    let edit = &payload["edit"];
    let path = relative(root, cwd, edit["path"].as_str()?)?;
    let file = match (payload["toolName"].as_str()?, edit["existed"].as_bool()) {
        ("edit", _) => match edit["edits"].as_array() {
            Some(edits) => replacements(path, edits, "oldText", "newText")?,
            None => file(path, None, ChangeKind::Modified, None),
        },
        ("write", Some(false)) => match edit["content"].as_str() {
            Some(content) => creation(path, content),
            None => file(path, None, ChangeKind::Added, None),
        },
        // Pi reports no replaced text for a write over an existing file.
        ("write", Some(true)) => file(path, None, ChangeKind::Modified, None),
        _ => return None,
    };
    Some(Report {
        tool: Some(tool),
        cwd,
        files: vec![file],
    })
}

/// Several exact replacements in one file. Each pair is a separate fragment;
/// together they show what changed, not where in the file.
fn replacements(path: FilePath, edits: &[Value], old: &str, new: &str) -> Option<EditDiff> {
    if edits.is_empty() || edits.len() > MAX_FILES_PER_EDIT * 4 {
        return None;
    }
    let (mut before, mut after) = (String::new(), String::new());
    for edit in edits {
        for (text, field) in [(&mut before, old), (&mut after, new)] {
            let part = edit[field].as_str()?;
            text.push_str(part);
            if !part.is_empty() && !part.ends_with('\n') {
                text.push('\n');
            }
        }
    }
    replacement(path, &before, &after)
}

fn structured_diffs(root: &Path, cwd: &Path, content: &[Value]) -> Option<Vec<EditDiff>> {
    if content.len() > MAX_FILES_PER_EDIT {
        return None;
    }
    let mut edits: Vec<EditDiff> = Vec::new();
    for item in content.iter().filter(|item| item["type"] == "diff") {
        let path = relative(root, cwd, item["path"].as_str()?)?;
        let after = item["newText"].as_str()?;
        let edit = match &item["oldText"] {
            Value::Null => creation(path, after),
            before => replacement(path, before.as_str()?, after)?,
        };
        if edits
            .iter()
            .any(|seen| seen.file.changed.path == edit.file.changed.path)
        {
            return None;
        }
        edits.push(edit);
    }
    Some(edits)
}

fn file_changes(root: &Path, cwd: &Path, changes: &[Value]) -> Option<Vec<EditDiff>> {
    if changes.is_empty() || changes.len() > MAX_FILES_PER_EDIT {
        return None;
    }
    let mut edits: Vec<EditDiff> = Vec::new();
    for change in changes {
        let path = relative(root, cwd, change["path"].as_str()?)?;
        if edits.iter().any(|seen| seen.file.changed.path == path) {
            return None;
        }
        let Some(diff) = change["diff"].as_str().filter(|diff| !diff.is_empty()) else {
            edits.push(file(path, None, ChangeKind::Modified, None));
            continue;
        };
        let reported = change["kind"]["type"].as_str().map(|kind| match kind {
            "add" => ChangeKind::Added,
            "delete" => ChangeKind::Deleted,
            _ => ChangeKind::Modified,
        });
        edits.push(unified_change(path, None, reported, diff)?);
    }
    Some(edits)
}

/// One file's unified diff hunks as a fragment: what changed, not where.
fn unified_change(
    path: FilePath,
    previous: Option<FilePath>,
    reported: Option<ChangeKind>,
    diff: &str,
) -> Option<EditDiff> {
    if diff.len() > MAX_FRAGMENT_BYTES {
        return None;
    }
    let (mut before, mut after) = (String::new(), String::new());
    let (mut adds, mut deletes, mut in_hunk) = (true, true, false);
    for line in diff.lines() {
        if let Some(ranges) = line.strip_prefix("@@ ") {
            let mut ranges = ranges.split_whitespace();
            let (old, new) = (ranges.next()?, ranges.next()?);
            adds &= old.starts_with("-0,0");
            deletes &= new.starts_with("+0,0");
            in_hunk = true;
            continue;
        }
        // File headers precede the first hunk; a missing final newline
        // marker is no content.
        if !in_hunk || line.starts_with('\\') {
            continue;
        }
        match line.as_bytes().first() {
            Some(b'+') => push_line(&mut after, &line[1..]),
            Some(b'-') => push_line(&mut before, &line[1..]),
            Some(b' ') => {
                push_line(&mut before, &line[1..]);
                push_line(&mut after, &line[1..]);
            }
            None => {
                push_line(&mut before, "");
                push_line(&mut after, "");
            }
            _ => return None,
        }
    }
    let kind = match reported {
        Some(kind) => kind,
        None if adds && !after.is_empty() => ChangeKind::Added,
        None if deletes && !before.is_empty() => ChangeKind::Deleted,
        None => ChangeKind::Modified,
    };
    let fragment = fragment(&before, &after).map(|mut diff| {
        match kind {
            ChangeKind::Added => diff.old = DiffSide::Missing,
            ChangeKind::Deleted => diff.new = DiffSide::Missing,
            _ => {}
        }
        diff
    });
    Some(file(path, previous, kind, fragment))
}

/// A Git path as `diff --git` writes it: plain, or quoted with C escapes
/// that spell non-ASCII names as octal UTF-8 bytes.
fn git_path(value: &str) -> Option<String> {
    let Some(body) = value.strip_prefix('"') else {
        return Some(value.to_owned());
    };
    let body = body.strip_suffix('"')?;
    let mut bytes = Vec::with_capacity(body.len());
    let mut chars = body.bytes().peekable();
    while let Some(byte) = chars.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let escaped = chars.next()?;
        bytes.push(match escaped {
            b'a' => 0x07,
            b'b' => 0x08,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'r' => b'\r',
            b'\\' | b'"' => escaped,
            b'0'..=b'3' => {
                let mut value = escaped - b'0';
                for _ in 0..2 {
                    let digit = chars.next().filter(u8::is_ascii_digit)?;
                    (digit <= b'7').then_some(())?;
                    value = value * 8 + (digit - b'0');
                }
                value
            }
            _ => return None,
        });
    }
    String::from_utf8(bytes).ok()
}

/// A `diff --git` patch, one section per file (legacy `filesFromPatch`).
/// A section whose path leaves the checkout is skipped.
fn git_patch(root: &Path, cwd: &Path, text: &str) -> Option<Vec<EditDiff>> {
    let mut sections: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            sections.push(String::new());
        }
        if let Some(section) = sections.last_mut() {
            section.push_str(line);
            section.push('\n');
        }
    }
    let mut edits: Vec<EditDiff> = Vec::new();
    for section in &sections {
        let header = |prefix: &str| {
            section
                .lines()
                .take_while(|line| !line.starts_with("@@"))
                .find_map(|line| line.strip_prefix(prefix))
                .map(|path| path.split('\t').next().unwrap_or(path))
        };
        let side = |value: Option<&str>, prefix: &str| -> Option<Option<String>> {
            match value {
                None | Some("/dev/null") => Some(None),
                Some(value) => {
                    let path = git_path(value)?;
                    Some(Some(path.strip_prefix(prefix).unwrap_or(&path).to_owned()))
                }
            }
        };
        let (Some(source), Some(target)) = (side(header("--- "), "a/"), side(header("+++ "), "b/"))
        else {
            continue;
        };
        let kind = match (&source, &target) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), None) => ChangeKind::Deleted,
            (Some(old), Some(new)) if old != new => ChangeKind::Renamed,
            (Some(_), Some(_)) => ChangeKind::Modified,
            (None, None) => continue,
        };
        let Some(path) = target
            .as_deref()
            .or(source.as_deref())
            .and_then(|path| relative(root, cwd, path))
        else {
            continue;
        };
        let previous = match kind {
            ChangeKind::Renamed => {
                match source.as_deref().and_then(|path| relative(root, cwd, path)) {
                    Some(previous) => Some(previous),
                    None => continue,
                }
            }
            _ => None,
        };
        if edits.iter().any(|seen| seen.file.changed.path == path) {
            return None;
        }
        if edits.len() == MAX_FILES_PER_EDIT {
            return None;
        }
        edits.push(unified_change(path, previous, Some(kind), section)?);
    }
    Some(edits)
}

fn creation(path: FilePath, after: &str) -> EditDiff {
    file(
        path,
        None,
        ChangeKind::Added,
        fragment("", after).map(|mut diff| {
            diff.old = DiffSide::Missing;
            diff
        }),
    )
}

fn opencode_creation(
    root: &Path,
    cwd: &Path,
    path: FilePath,
    after: &str,
    state: &Value,
) -> Option<EditDiff> {
    let diff = &state["metadata"]["filediff"];
    let reported = diff["file"]
        .as_str()
        .filter(|path| Path::new(path).is_absolute())?;
    let reported = relative(root, cwd, reported)?;
    let additions = diff["additions"].as_u64()?;
    if after.is_empty()
        || reported != path
        || diff["deletions"].as_u64()? != 0
        || state["output"].as_str()?.lines().next() != Some("Edit applied successfully.")
    {
        return None;
    }
    // OpenCode can format the new file before completion. Only retain the
    // requested text as a fragment, and omit it if the final line count differs.
    Some(if additions == after.lines().count() as u64 {
        creation(path, after)
    } else {
        file(path, None, ChangeKind::Added, None)
    })
}

fn replacement(path: FilePath, before: &str, after: &str) -> Option<EditDiff> {
    (before != after).then(|| file(path, None, ChangeKind::Modified, fragment(before, after)))
}

fn normal(component: Component<'_>) -> bool {
    matches!(component, Component::Normal(name) if !name.eq_ignore_ascii_case(std::ffi::OsStr::new(".git")))
}

fn relative(root: &Path, cwd: &Path, value: &str) -> Option<FilePath> {
    if value.is_empty() || value.len() > MAX_PATH_BYTES || value.chars().any(char::is_control) {
        return None;
    }
    let absolute = cwd.join(value);
    let path = absolute.strip_prefix(root).ok()?;
    if path.as_os_str().is_empty() || !path.components().all(normal) {
        return None;
    }
    // Collect the normal components so equivalent names cannot produce
    // different evidence keys (for example a//b and a/b).
    let path: std::path::PathBuf = path.components().collect();
    Some(FilePath::Utf8(path.to_str()?.to_owned()))
}

/// Check only native entry types via the attested workspace descriptor.
/// Missing paths still describe historical deletions or rename sources.
pub(super) fn confined(root: &Path, identity: (u64, u64), edits: &[EditDiff]) -> bool {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let Ok(root) = open(root, flags, Mode::empty()).map(File::from) else {
        return false;
    };
    if !root
        .metadata()
        .is_ok_and(|stat| (stat.dev(), stat.ino()) == identity)
    {
        return false;
    }
    edits.iter().all(|file| {
        let change = &file.file.changed;
        std::iter::once(&change.path)
            .chain(change.previous_path.iter())
            .all(|path| {
                let FilePath::Utf8(path) = path else {
                    return false;
                };
                let mut directory = None;
                let mut parts = Path::new(path).components().peekable();
                while let Some(Component::Normal(name)) = parts.next() {
                    let parent = directory.as_ref().unwrap_or(&root);
                    if parts.peek().is_none() {
                        return match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
                            Ok(stat) => {
                                FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                                    && stat.st_nlink == 1
                            }
                            Err(Errno::NOENT) => true,
                            Err(_) => false,
                        };
                    }
                    directory = match openat(parent, name, flags, Mode::empty()) {
                        Ok(opened) => Some(File::from(opened)),
                        Err(Errno::NOENT) => return true,
                        Err(_) => return false,
                    };
                }
                false
            })
    })
}

fn fragment(before: &str, after: &str) -> Option<FileDiff> {
    if before.len().saturating_add(after.len()) > MAX_FRAGMENT_BYTES
        || before.contains('\0')
        || after.contains('\0')
    {
        return None;
    }
    let diff = crate::repository::diff_sides(
        DiffSide::Text {
            text: before.into(),
        },
        DiffSide::Text { text: after.into() },
    );
    diff.hunks
        .as_ref()
        .is_some_and(|hunks| !hunks.is_empty())
        .then_some(diff)
}

fn file(
    path: FilePath,
    previous_path: Option<FilePath>,
    kind: ChangeKind,
    fragment: Option<FileDiff>,
) -> EditDiff {
    EditDiff {
        file: EditFile {
            changed: ChangedFile {
                path,
                previous_path,
                kind,
            },
            coverage: if fragment.is_some() {
                EditCoverage::Fragment
            } else {
                EditCoverage::Unavailable
            },
        },
        fragment,
    }
}

fn header(line: &str) -> Option<(ChangeKind, &str)> {
    [
        ("*** Add File: ", ChangeKind::Added),
        ("*** Delete File: ", ChangeKind::Deleted),
        ("*** Update File: ", ChangeKind::Modified),
    ]
    .into_iter()
    .find_map(|(prefix, kind)| line.strip_prefix(prefix).map(|path| (kind, path)))
}

fn patch(root: &Path, cwd: &Path, text: &str) -> Option<Vec<EditDiff>> {
    if text.len() > MAX_FRAGMENT_BYTES {
        return None;
    }
    if text.starts_with("diff --git ") {
        return git_patch(root, cwd, text);
    }
    let mut lines = text.lines().peekable();
    if lines.next()? != "*** Begin Patch" {
        return None;
    }
    let mut edits: Vec<EditDiff> = Vec::new();
    while let Some(line) = lines.next() {
        if line == "*** End Patch" {
            return lines.next().is_none().then_some(edits);
        }
        if edits.len() == MAX_FILES_PER_EDIT {
            return None;
        }
        let (mut kind, path) = header(line)?;
        let mut path = relative(root, cwd, path)?;
        let mut previous = None;
        if kind == ChangeKind::Modified
            && let Some(destination) = lines
                .peek()
                .and_then(|line| line.strip_prefix("*** Move to: "))
        {
            let destination = relative(root, cwd, destination)?;
            if path == destination {
                return None;
            }
            previous = Some(std::mem::replace(&mut path, destination));
            kind = ChangeKind::Renamed;
            lines.next();
        }
        if edits.iter().any(|edit| edit.file.changed.path == path) {
            return None;
        }

        let (mut before, mut after) = (String::new(), String::new());
        while let Some(line) = lines.peek().copied() {
            if line == "*** End Patch" || header(line).is_some() {
                break;
            }
            lines.next();
            if matches!(kind, ChangeKind::Modified | ChangeKind::Renamed)
                && (line == "@@" || line.starts_with("@@ ") || line == "*** End of File")
            {
                continue;
            }
            match line.as_bytes().first()? {
                b'+' if kind != ChangeKind::Deleted => push_line(&mut after, &line[1..]),
                b'-' if kind != ChangeKind::Added && kind != ChangeKind::Deleted => {
                    push_line(&mut before, &line[1..]);
                }
                b' ' if kind != ChangeKind::Added && kind != ChangeKind::Deleted => {
                    push_line(&mut before, &line[1..]);
                    push_line(&mut after, &line[1..]);
                }
                _ => return None,
            }
        }
        edits.push(file(path, previous, kind, fragment(&before, &after)));
    }
    None
}

fn push_line(text: &mut String, line: &str) {
    text.push_str(line);
    text.push('\n');
}

#[cfg(test)]
mod tests {
    mod legacy_changes;

    use super::*;
    use serde_json::json;

    #[test]
    fn claude_write_records_its_reported_replacement_only() {
        let root = Path::new("/work/project");
        let payload = json!({
            "hook_event_name": "PostToolUse", "tool_name": "Write", "tool_use_id": "toolu_write",
            "cwd": "/work/project",
            "tool_input": {"file_path": "/work/project/notes.txt", "content": "new\n"},
            "tool_response": {"type": "update", "filePath": "/work/project/notes.txt",
                "content": "new\n", "originalFile": "old\n"},
        });
        assert!(reports_edit(&payload));
        let report = capture(AgentProvider::ClaudeCode, root, &payload).unwrap();
        let [written] = report.files.as_slice() else {
            panic!("one Write file");
        };
        assert_eq!(written.file.changed.kind, ChangeKind::Modified);
        let fragment = written.fragment.as_ref().unwrap();
        assert_eq!(
            fragment.old,
            DiffSide::Text {
                text: "old\n".into()
            }
        );
        assert_eq!(
            fragment.new,
            DiffSide::Text {
                text: "new\n".into()
            }
        );
        for (field, value) in [
            ("filePath", json!("/work/project/other.txt")),
            ("content", json!("different\n")),
            ("originalFile", json!("new\n")),
            ("type", json!("unknown")),
        ] {
            let mut changed = payload.clone();
            changed["tool_response"][field] = value;
            assert!(capture(AgentProvider::ClaudeCode, root, &changed).is_none());
        }
        assert!(capture(AgentProvider::Codex, root, &payload).is_none());
    }

    #[test]
    fn opencode_creation_requires_native_success_and_matching_diff_evidence() {
        let root = Path::new("/work/project");
        let mut payload = json!({
            "type": "message.part.updated",
            "sessionID": "ses_review",
            "directory": "/work/project/nested",
            "part": {
                "type": "tool", "tool": "edit", "sessionID": "ses_review", "callID": "call_create",
                "state": {"status": "completed", "input": {
                    "filePath": "created.txt", "oldString": "", "newString": "first\nsecond\n",
                }, "output": "Edit applied successfully.", "metadata": {"filediff": {
                    "file": "/work/project/nested/created.txt", "additions": 2, "deletions": 0
                }}},
            },
        });
        let report = capture(AgentProvider::OpenCode, root, &payload).unwrap();
        let captured = &report.files[0];
        assert_eq!(report.tool, Some("call_create"));
        assert_eq!(
            captured.file.changed.path,
            FilePath::Utf8("nested/created.txt".into())
        );
        assert_eq!(captured.file.changed.kind, ChangeKind::Added);
        assert_eq!(captured.file.coverage, EditCoverage::Fragment);
        let fragment = captured.fragment.as_ref().unwrap();
        assert_eq!(fragment.old, DiffSide::Missing);
        assert_eq!(
            fragment.new,
            DiffSide::Text {
                text: "first\nsecond\n".into()
            }
        );

        let mut formatted = payload.clone();
        formatted["part"]["state"]["metadata"]["filediff"]["additions"] = json!(3);
        let report = capture(AgentProvider::OpenCode, root, &formatted).unwrap();
        assert_eq!(report.files[0].file.changed.kind, ChangeKind::Added);
        assert_eq!(report.files[0].file.coverage, EditCoverage::Unavailable);
        assert!(report.files[0].fragment.is_none());

        for file in [
            Value::Null,
            json!("created.txt"),
            json!("/work/project/nested/other.txt"),
        ] {
            let mut conflicting = payload.clone();
            conflicting["part"]["state"]["metadata"]["filediff"]["file"] = file;
            assert!(capture(AgentProvider::OpenCode, root, &conflicting).is_none());
        }
        let mut overwritten = payload.clone();
        overwritten["part"]["state"]["metadata"]["filediff"]["deletions"] = json!(1);
        assert!(capture(AgentProvider::OpenCode, root, &overwritten).is_none());
        for output in [Value::Null, json!("Edit failed.")] {
            payload["part"]["state"]["output"] = output;
            assert!(capture(AgentProvider::OpenCode, root, &payload).is_none());
        }
    }

    #[test]
    fn opencode_captures_only_completed_matching_session_edit_parts() {
        let root = Path::new("/work/project");
        let mut payload = json!({
            "type": "message.part.updated",
            "sessionID": "ses_review",
            "directory": "/work/project/nested",
            "part": {
                "type": "tool", "tool": "edit", "sessionID": "ses_review", "callID": "call_edit",
                "state": {"status": "completed", "input": {
                    "filePath": "/work/project/nested/café.txt",
                    "oldString": "before\n", "newString": "after\nsecond\n",
                }},
            },
        });
        assert!(reports_edit(&payload));
        let report = capture(AgentProvider::OpenCode, root, &payload).unwrap();
        assert_eq!(report.tool, Some("call_edit"));
        let captured = &report.files[0];
        assert_eq!(
            captured.file.changed.path,
            FilePath::Utf8("nested/café.txt".into())
        );
        assert_eq!(captured.file.coverage, EditCoverage::Fragment);
        assert_eq!(
            captured.fragment.as_ref().unwrap().new,
            DiffSide::Text {
                text: "after\nsecond\n".into()
            }
        );
        assert!(capture(AgentProvider::Kiro, root, &payload).is_none());

        for status in ["pending", "running", "error"] {
            payload["part"]["state"]["status"] = json!(status);
            assert!(!reports_edit(&payload));
            assert!(capture(AgentProvider::OpenCode, root, &payload).is_none());
        }
        payload["part"]["state"]["status"] = json!("completed");
        payload["part"]["sessionID"] = json!("ses_other");
        assert!(capture(AgentProvider::OpenCode, root, &payload).is_none());
        payload["part"]["sessionID"] = json!("ses_review");
        payload["part"]["callID"] = Value::Null;
        assert!(capture(AgentProvider::OpenCode, root, &payload).is_none());
        payload["part"]["callID"] = json!("call_edit");
        payload["part"]["state"]["input"]["oldString"] = json!("");
        assert!(capture(AgentProvider::OpenCode, root, &payload).is_none());
        payload["part"]["state"]["input"]["oldString"] = json!("before\n");
        payload["part"]["state"]["input"]["filePath"] = json!("/work/foreign.txt");
        assert!(capture(AgentProvider::OpenCode, root, &payload).is_none());
    }

    #[test]
    fn kiro_str_replace_requires_success_and_retains_the_reported_fragment() {
        let root = Path::new("/work/project");
        let mut payload = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "str_replace",
            "tool_use_id": "kiro-edit-1",
            "cwd": "/work/project/nested",
            "tool_input": {"path": "café.txt", "oldStr": "first\n\nlast\n", "newStr": ""},
            "tool_response": "Replaced text in /work/project/nested/café.txt\n",
        });
        let report = capture(AgentProvider::Kiro, root, &payload).unwrap();
        assert_eq!(report.tool, Some("kiro-edit-1"));
        let captured = &report.files[0];
        assert_eq!(
            captured.file.changed.path,
            FilePath::Utf8("nested/café.txt".into())
        );
        assert_eq!(captured.file.changed.kind, ChangeKind::Modified);
        assert_eq!(captured.file.coverage, EditCoverage::Fragment);
        let diff = captured.fragment.as_ref().unwrap();
        assert_eq!(
            diff.old,
            DiffSide::Text {
                text: "first\n\nlast\n".into()
            }
        );
        assert_eq!(
            diff.new,
            DiffSide::Text {
                text: String::new()
            }
        );
        let [hunk] = diff.hunks.as_deref().unwrap() else {
            panic!("the multiline fragment should have one hunk");
        };
        assert_eq!((hunk.old_start, hunk.old_end), (0, 3));
        assert_eq!((hunk.new_start, hunk.new_end), (0, 0));
        assert!(capture(AgentProvider::ClaudeCode, root, &payload).is_none());

        payload["hook_event_name"] = json!("postToolUse");
        payload["tool_response"] = json!({"success":true, "result":[]});
        assert!(capture(AgentProvider::Kiro, root, &payload).is_some());
        for response in [
            Value::Null,
            json!("Replaced text in another.txt"),
            json!({"success":false}),
            json!({"success":true, "is_error":true}),
        ] {
            payload["tool_response"] = response;
            assert!(capture(AgentProvider::Kiro, root, &payload).is_none());
        }
        payload["tool_response"] = json!({"success":true});
        payload["status"] = json!("failed");
        assert!(capture(AgentProvider::Kiro, root, &payload).is_none());
        payload["status"] = Value::Null;
        payload["tool_use_id"] = Value::Null;
        assert!(capture(AgentProvider::Kiro, root, &payload).is_none());
        payload["tool_use_id"] = json!("kiro-edit-1");
        payload["tool_input"]["path"] = json!("../escape.txt");
        assert!(capture(AgentProvider::Kiro, root, &payload).is_none());

        payload["tool_input"] = json!({
            "path": "/work/project/target.txt",
            "oldStr": "before\n",
            "newStr": "after\n",
            "replace_all": false,
        });
        payload["tool_response"] = json!("Replaced text in /work/project/target.txt");
        let report = capture(AgentProvider::Kiro, root, &payload).unwrap();
        let file = &report.files[0];
        assert_eq!(file.file.changed.path, FilePath::Utf8("target.txt".into()));
        assert_eq!(file.file.coverage, EditCoverage::Fragment);
        let diff = file.fragment.as_ref().unwrap();
        assert_eq!(
            diff.old,
            DiffSide::Text {
                text: "before\n".into()
            }
        );
        assert_eq!(
            diff.new,
            DiffSide::Text {
                text: "after\n".into()
            }
        );
        let [hunk] = diff.hunks.as_deref().unwrap() else {
            panic!("the single-line replacement should have one hunk");
        };
        assert_eq!((hunk.old_start, hunk.old_end), (0, 1));
        assert_eq!((hunk.new_start, hunk.new_end), (0, 1));
    }

    #[test]
    fn claude_edit_keeps_the_reported_fragment_and_checks_path_scope() {
        let root = Path::new("/work/project");
        let mut payload = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_use_id": "edit-1",
            "cwd": "/work/project/nested",
            "tool_input": { "file_path": "a//b.txt", "old_string": "before\n", "new_string": "after\n" },
        });
        let report = capture(AgentProvider::ClaudeCode, root, &payload).unwrap();
        let captured = &report.files[0];
        assert_eq!(
            captured.file.changed.path,
            FilePath::Utf8("nested/a/b.txt".into())
        );
        assert_eq!(captured.file.coverage, EditCoverage::Fragment);
        assert_eq!(
            captured.fragment.as_ref().unwrap().old,
            DiffSide::Text {
                text: "before\n".into()
            }
        );
        for path in [
            "../outer.txt",
            "/elsewhere/outer.txt",
            ".git/config",
            "control\n.txt",
        ] {
            payload["tool_input"]["file_path"] = json!(path);
            assert!(capture(AgentProvider::ClaudeCode, root, &payload).is_none());
        }
        payload["tool_input"]["file_path"] = json!("a.txt");
        payload["cwd"] = json!("/work/project-other");
        assert!(capture(AgentProvider::ClaudeCode, root, &payload).is_none());
    }

    fn texts(report: &Report<'_>) -> (DiffSide, DiffSide) {
        let fragment = report.files[0].fragment.as_ref().unwrap();
        (fragment.old.clone(), fragment.new.clone())
    }

    fn text(text: &str) -> DiffSide {
        DiffSide::Text { text: text.into() }
    }

    #[test]
    fn claude_multi_edit_and_sub_agent_edits_keep_each_reported_fragment() {
        let root = Path::new("/work/project");
        let mut payload = json!({
            "hook_event_name": "PostToolUse", "tool_name": "MultiEdit", "tool_use_id": "toolu_multi",
            "session_id": "parent", "agent_id": "sub-agent", "cwd": "/work/project",
            "tool_input": {"file_path": "/work/project/a.txt", "edits": [
                {"old_string": "one", "new_string": "uno"},
                {"old_string": "two\n", "new_string": "dos\n", "replace_all": true},
            ]},
        });
        assert!(reports_edit(&payload));
        let report = capture(AgentProvider::ClaudeCode, root, &payload).unwrap();
        assert_eq!(report.tool, Some("toolu_multi"));
        assert_eq!(
            report.files[0].file.changed.path,
            FilePath::Utf8("a.txt".into())
        );
        assert_eq!(report.files[0].file.changed.kind, ChangeKind::Modified);
        assert_eq!(texts(&report), (text("one\ntwo\n"), text("uno\ndos\n")));
        for edits in [json!([]), json!([{"old_string": "one"}]), json!("one")] {
            payload["tool_input"]["edits"] = edits;
            assert!(capture(AgentProvider::ClaudeCode, root, &payload).is_none());
        }
    }

    #[test]
    fn cursor_records_each_after_file_edit_without_an_operation_id() {
        let root = Path::new("/work/project");
        let mut payload = json!({
            "hook_event_name": "afterFileEdit", "conversation_id": "cursor-session",
            "workspace_roots": ["/work/project"], "file_path": "/work/project/target.txt",
            "edits": [{"old_string": "before", "new_string": "after"}],
        });
        assert!(reports_edit(&payload));
        let report = capture(AgentProvider::Cursor, root, &payload).unwrap();
        assert_eq!(report.tool, None);
        assert_eq!(report.files[0].file.coverage, EditCoverage::Fragment);
        assert_eq!(texts(&report), (text("before\n"), text("after\n")));
        // The generic Write completion repeats the same edit.
        let write = json!({
            "hook_event_name": "postToolUse", "tool_name": "Write", "tool_use_id": "call",
            "conversation_id": "cursor-session", "workspace_roots": ["/work/project"],
            "tool_input": {"file_path": "/work/project/target.txt", "content": "after\n"},
        });
        assert!(capture(AgentProvider::Cursor, root, &write).is_none());
        // A different generic tool's successful patch is its own edit.
        let mut generic = json!({
            "hook_event_name": "postToolUse", "tool_name": "apply_patch", "tool_use_id": "patch",
            "conversation_id": "cursor-session", "workspace_roots": ["/work/project"],
            "tool_input": {"patch": "*** Begin Patch\n*** Add File: other.txt\n+added\n*** End Patch\n"},
            "tool_output": "{\"success\":true}",
        });
        assert!(reports_edit(&generic));
        let report = capture(AgentProvider::Cursor, root, &generic).unwrap();
        assert_eq!(report.tool, Some("patch"));
        assert_eq!(report.files.len(), 1);
        generic["tool_output"] = json!("{\"success\":false}");
        assert!(capture(AgentProvider::Cursor, root, &generic).is_none());
        payload["workspace_roots"] = json!(["/work/elsewhere"]);
        assert!(capture(AgentProvider::Cursor, root, &payload).is_none());
        payload["workspace_roots"] = json!(["/work/project"]);
        payload["file_path"] = json!("/work/elsewhere/target.txt");
        assert!(capture(AgentProvider::Cursor, root, &payload).is_none());
    }

    #[test]
    fn pi_records_successful_edits_and_writes_from_its_extension_arguments() {
        let root = Path::new("/work/project");
        let mut payload = json!({
            "type": "tool_execution_end", "sessionId": "pi-session", "toolName": "edit",
            "toolCallId": "call_edit", "cwd": "/work/project/nested", "isError": false,
            "edit": {"path": "a.txt", "edits": [
                {"oldText": "first", "newText": "1st"},
                {"oldText": "last", "newText": "final"},
            ]},
        });
        assert!(reports_edit(&payload));
        let report = capture(AgentProvider::Pi, root, &payload).unwrap();
        assert_eq!(report.tool, Some("call_edit"));
        assert_eq!(
            report.files[0].file.changed.path,
            FilePath::Utf8("nested/a.txt".into())
        );
        assert_eq!(
            texts(&report),
            (text("first\nlast\n"), text("1st\nfinal\n"))
        );

        payload["edit"] = json!({"path": "a.txt"});
        let report = capture(AgentProvider::Pi, root, &payload).unwrap();
        assert_eq!(report.files[0].file.coverage, EditCoverage::Unavailable);

        payload["toolName"] = json!("write");
        payload["edit"] = json!({"path": "new.txt", "existed": false, "content": "made\n"});
        let report = capture(AgentProvider::Pi, root, &payload).unwrap();
        assert_eq!(report.files[0].file.changed.kind, ChangeKind::Added);
        assert_eq!(texts(&report), (DiffSide::Missing, text("made\n")));
        payload["edit"]["existed"] = json!(true);
        let report = capture(AgentProvider::Pi, root, &payload).unwrap();
        assert_eq!(report.files[0].file.changed.kind, ChangeKind::Modified);
        assert_eq!(report.files[0].file.coverage, EditCoverage::Unavailable);
        payload["edit"]["existed"] = Value::Null;
        assert!(capture(AgentProvider::Pi, root, &payload).is_none());

        payload["edit"]["existed"] = json!(false);
        for (field, value) in [
            ("isError", json!(true)),
            ("isError", Value::Null),
            ("executed", json!(false)),
            ("toolName", json!("bash")),
            ("toolCallId", Value::Null),
            ("cwd", json!("/work/elsewhere")),
        ] {
            let mut changed = payload.clone();
            changed[field] = value;
            assert!(
                capture(AgentProvider::Pi, root, &changed).is_none(),
                "{field}"
            );
        }
    }

    #[test]
    fn codex_delete_does_not_invent_the_deleted_file_contents() {
        let root = Path::new("/work/project");
        let payload = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "apply_patch",
            "tool_use_id": "delete-1",
            "cwd": "/work/project",
            "tool_input": { "command": "*** Begin Patch\n*** Delete File: file.txt\n*** End Patch\n" },
            "tool_response": "Success. Updated the following files:\nD file.txt",
        });
        let report = capture(AgentProvider::Codex, root, &payload).unwrap();
        assert_eq!(report.files[0].file.changed.kind, ChangeKind::Deleted);
        assert_eq!(report.files[0].file.coverage, EditCoverage::Unavailable);
        assert!(report.files[0].fragment.is_none());
    }
}
