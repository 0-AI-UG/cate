use super::{MAX_PATH_BYTES, StoredFile};
use crate::repository::patch::Patch;
use cate_model::AgentProvider;
use cate_protocol::{
    agent_rpc::EditCoverage,
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, ChangedFile},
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
    pub files: Vec<StoredFile>,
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
        )
    ) || (payload["type"] == "tool_execution_end" && payload["edit"].is_object())
        || opencode_edit_part(payload).is_some()
}

fn opencode_edit_part(payload: &Value) -> Option<&Value> {
    let part = &payload["part"];
    (payload["type"] == "message.part.updated"
        && part["type"] == "tool"
        && matches!(
            part["tool"].as_str(),
            Some("edit" | "write" | "apply_patch")
        )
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
        AgentProvider::Pi => return pi(root, payload),
        AgentProvider::ClaudeCode | AgentProvider::Codex => {}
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
            vec![match structured_patch(&payload["tool_response"]) {
                Some(patch) => file(path, None, ChangeKind::Modified, EditCoverage::Patch, patch),
                None => replacement(
                    path,
                    input["old_string"].as_str()?,
                    input["new_string"].as_str()?,
                )?,
            }]
        }
        (AgentProvider::ClaudeCode, "PostToolUse", "MultiEdit") => {
            let path = relative(root, cwd, input["file_path"].as_str()?)?;
            vec![match structured_patch(&payload["tool_response"]) {
                Some(patch) => file(path, None, ChangeKind::Modified, EditCoverage::Patch, patch),
                None => replacements(path, input["edits"].as_array()?, "old_string", "new_string")?,
            }]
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
                    files: vec![unavailable(path, ChangeKind::Modified)],
                });
            }
            if relative(root, cwd, response["filePath"].as_str()?)? != path
                || response["content"].as_str()? != after
            {
                return None;
            }
            match response["type"].as_str()? {
                "create" => vec![creation(path, after)],
                "update" => vec![match response["originalFile"].as_str() {
                    Some(before) => overwrite(path, before, after)?,
                    None => match structured_patch(response) {
                        Some(patch) => {
                            file(path, None, ChangeKind::Modified, EditCoverage::Patch, patch)
                        }
                        None => unavailable(path, ChangeKind::Modified),
                    },
                }],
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
    if part["tool"] == "apply_patch" {
        let files = opencode_patch(root, cwd, state)?;
        return (!files.is_empty()).then_some(Report {
            tool: Some(tool),
            cwd,
            files,
        });
    }
    let path = relative(root, cwd, input["filePath"].as_str()?)?;
    if part["tool"] == "write" {
        // A whole-file write reports whether the file existed, but no
        // before image. OpenCode may format the written text.
        let metadata = &state["metadata"];
        let reported = metadata["filepath"]
            .as_str()
            .filter(|path| Path::new(path).is_absolute())?;
        if relative(root, cwd, reported)? != path {
            return None;
        }
        let kind = match metadata["exists"].as_bool()? {
            true => ChangeKind::Modified,
            false => ChangeKind::Added,
        };
        return Some(Report {
            tool: Some(tool),
            cwd,
            files: vec![unavailable(path, kind)],
        });
    }
    let lines = reported_lines(&state["metadata"]["filediff"]);
    let edit = match (input["oldString"].as_str(), input["newString"].as_str()) {
        (Some(""), Some(after)) => opencode_creation(root, cwd, path, after, state)?,
        (Some(before), Some(after)) => replacement(path, before, after)?.with_lines(lines),
        // The plugin leaves out text that is too long for one report.
        _ => unavailable(path, ChangeKind::Modified).with_lines(lines),
    };
    Some(Report {
        tool: Some(tool),
        cwd,
        files: vec![edit],
    })
}

/// The lines OpenCode counted. Its input can name one of many places.
fn reported_lines(file: &Value) -> Option<(u32, u32)> {
    let count = |name: &str| u32::try_from(file[name].as_u64()?).ok();
    Some((count("additions")?, count("deletions")?))
}

/// OpenCode names every file its patch changed and counts its lines. The text
/// comes from the patch itself: OpenCode shifts the text of its own report.
fn opencode_patch(root: &Path, cwd: &Path, state: &Value) -> Option<Vec<StoredFile>> {
    let input = state["input"]["patchText"].as_str();
    let mut written = input
        .and_then(|text| patch(root, cwd, text.trim()))
        .unwrap_or_default();
    let Some(reported) = state["metadata"]["files"].as_array() else {
        return Some(written);
    };
    let mut files: Vec<StoredFile> = Vec::new();
    for report in reported {
        // A file outside the checkout is not part of its history.
        let Some(source) = relative(root, cwd, report["filePath"].as_str()?) else {
            continue;
        };
        let (kind, path, previous) = match report["type"].as_str()? {
            "add" => (ChangeKind::Added, source, None),
            "delete" => (ChangeKind::Deleted, source, None),
            "move" => match relative(root, cwd, report["movePath"].as_str()?) {
                Some(path) => (ChangeKind::Renamed, path, Some(source)),
                None => continue,
            },
            _ => (ChangeKind::Modified, source, None),
        };
        if files.iter().any(|seen| seen.changed.path == path) {
            return None;
        }
        if kind == ChangeKind::Deleted {
            // The patch text does not repeat what a deleted file contained.
            let patch = report["patch"].as_str().and_then(Patch::parse);
            let patch = patch.unwrap_or_default();
            files.push(file(path, None, kind, EditCoverage::Patch, patch));
            continue;
        }
        let known = written
            .iter()
            .position(|file| file.changed.path == path && file.changed.kind == kind);
        let edit = match known {
            Some(index) => written.swap_remove(index),
            None => {
                let mut edit = unavailable(path, kind);
                edit.changed.previous_path = previous;
                edit
            }
        };
        files.push(edit.with_lines(reported_lines(report)));
    }
    Some(files)
}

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
            None => unavailable(path, ChangeKind::Modified),
        },
        ("write", Some(false)) => match edit["content"].as_str() {
            Some(content) => creation(path, content),
            None => unavailable(path, ChangeKind::Added),
        },
        // Pi reports no replaced text for a write over an existing file.
        ("write", Some(true)) => unavailable(path, ChangeKind::Modified),
        _ => return None,
    };
    Some(Report {
        tool: Some(tool),
        cwd,
        files: vec![file],
    })
}

/// Claude's hunks of what it wrote, with their places in the file.
fn structured_patch(response: &Value) -> Option<Patch> {
    let mut patch = Patch::default();
    for hunk in response["structuredPatch"].as_array()? {
        let range = |start: &str, lines: &str| -> Option<String> {
            Some(format!(
                "{},{}",
                hunk[start].as_u64()?,
                hunk[lines].as_u64()?
            ))
        };
        let mut text = format!(
            "@@ -{} +{} @@\n",
            range("oldStart", "oldLines")?,
            range("newStart", "newLines")?
        );
        for line in hunk["lines"].as_array()? {
            text.push_str(line.as_str()?);
            text.push('\n');
        }
        patch.join(Patch::parse(&text)?);
    }
    patch.changes_lines().then_some(patch)
}

/// Several exact replacements in one file. Each pair is a separate fragment;
/// together they show what changed, not where in the file.
fn replacements(path: FilePath, edits: &[Value], old: &str, new: &str) -> Option<StoredFile> {
    let mut patch = Patch::default();
    for edit in edits {
        patch.join(Patch::fragment(edit[old].as_str()?, edit[new].as_str()?));
    }
    patch.changes_lines().then(|| {
        file(
            path,
            None,
            ChangeKind::Modified,
            EditCoverage::Fragment,
            patch,
        )
    })
}

fn structured_diffs(root: &Path, cwd: &Path, content: &[Value]) -> Option<Vec<StoredFile>> {
    let mut edits: Vec<StoredFile> = Vec::new();
    for item in content.iter().filter(|item| item["type"] == "diff") {
        let path = relative(root, cwd, item["path"].as_str()?)?;
        let after = item["newText"].as_str()?;
        let edit = match &item["oldText"] {
            Value::Null => creation(path, after),
            before => overwrite(path, before.as_str()?, after)?,
        };
        if edits
            .iter()
            .any(|seen| seen.changed.path == edit.changed.path)
        {
            return None;
        }
        edits.push(edit);
    }
    Some(edits)
}

fn file_changes(root: &Path, cwd: &Path, changes: &[Value]) -> Option<Vec<StoredFile>> {
    if changes.is_empty() {
        return None;
    }
    let mut edits: Vec<StoredFile> = Vec::new();
    for change in changes {
        let path = relative(root, cwd, change["path"].as_str()?)?;
        if edits.iter().any(|seen| seen.changed.path == path) {
            return None;
        }
        let reported = change["kind"]["type"].as_str().map(|kind| match kind {
            "add" => ChangeKind::Added,
            "delete" => ChangeKind::Deleted,
            _ => ChangeKind::Modified,
        });
        let Some(diff) = change["diff"].as_str().filter(|diff| !diff.is_empty()) else {
            edits.push(unavailable(path, reported.unwrap_or(ChangeKind::Modified)));
            continue;
        };
        // Codex reports the whole text of a new or deleted file, not a diff.
        let whole = match reported {
            _ if diff.starts_with("@@ ") => None,
            Some(ChangeKind::Added) => Some(Patch::whole("", diff)),
            Some(ChangeKind::Deleted) => Some(Patch::whole(diff, "")),
            _ => None,
        };
        edits.push(match (whole, reported) {
            (Some(patch), Some(kind)) => file(path, None, kind, EditCoverage::Patch, patch),
            _ => match change["kind"]["move_path"].as_str() {
                Some(target) => {
                    let target = relative(root, cwd, target)?;
                    unified_change(target, Some(path), Some(ChangeKind::Renamed), diff)
                }
                None => unified_change(path, None, reported, diff),
            },
        });
    }
    Some(edits)
}

/// One file's unified diff hunks, which say where the change is.
fn unified_change(
    path: FilePath,
    previous_path: Option<FilePath>,
    reported: Option<ChangeKind>,
    diff: &str,
) -> StoredFile {
    let patch = Patch::parse(diff).unwrap_or_default();
    let kind = reported.unwrap_or_else(|| {
        let ranges: Vec<_> = diff
            .lines()
            .filter_map(|line| line.strip_prefix("@@ "))
            .collect();
        if !ranges.is_empty() && ranges.iter().all(|range| range.starts_with("-0,0 ")) {
            ChangeKind::Added
        } else if !ranges.is_empty() && ranges.iter().all(|range| range.contains(" +0,0 ")) {
            ChangeKind::Deleted
        } else {
            ChangeKind::Modified
        }
    });
    file(path, previous_path, kind, EditCoverage::Patch, patch)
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
fn git_patch(root: &Path, cwd: &Path, text: &str) -> Option<Vec<StoredFile>> {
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
    let mut edits: Vec<StoredFile> = Vec::new();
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
        if edits.iter().any(|seen| seen.changed.path == path) {
            return None;
        }
        edits.push(unified_change(path, previous, Some(kind), section));
    }
    Some(edits)
}

/// A new file, whose whole text is known.
fn creation(path: FilePath, after: &str) -> StoredFile {
    let patch = Patch::whole("", after);
    file(path, None, ChangeKind::Added, EditCoverage::Patch, patch)
}

/// A file replaced as a whole.
fn overwrite(path: FilePath, before: &str, after: &str) -> Option<StoredFile> {
    (before != after).then(|| {
        let patch = Patch::whole(before, after);
        file(path, None, ChangeKind::Modified, EditCoverage::Patch, patch)
    })
}

/// Which file a tool changed, without its text.
fn unavailable(path: FilePath, kind: ChangeKind) -> StoredFile {
    file(
        path,
        None,
        kind,
        EditCoverage::Unavailable,
        Patch::default(),
    )
}

fn opencode_creation(
    root: &Path,
    cwd: &Path,
    path: FilePath,
    after: &str,
    state: &Value,
) -> Option<StoredFile> {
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
        unavailable(path, ChangeKind::Added)
    })
}

fn replacement(path: FilePath, before: &str, after: &str) -> Option<StoredFile> {
    (before != after).then(|| {
        let patch = Patch::fragment(before, after);
        file(
            path,
            None,
            ChangeKind::Modified,
            EditCoverage::Fragment,
            patch,
        )
    })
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
pub(super) fn confined(root: &Path, identity: (u64, u64), edits: &[StoredFile]) -> bool {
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
        let change = &file.changed;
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

fn file(
    path: FilePath,
    previous_path: Option<FilePath>,
    kind: ChangeKind,
    coverage: EditCoverage,
    patch: Patch,
) -> StoredFile {
    let changed = ChangedFile {
        path,
        previous_path,
        kind,
    };
    let patch = Some(patch).filter(|patch| patch.changes_lines() && !patch.text().contains('\0'));
    StoredFile::new(changed, coverage, patch, None)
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

fn patch(root: &Path, cwd: &Path, text: &str) -> Option<Vec<StoredFile>> {
    if text.starts_with("diff --git ") {
        return git_patch(root, cwd, text);
    }
    let mut lines = text.lines().peekable();
    if lines.next()? != "*** Begin Patch" {
        return None;
    }
    let mut edits: Vec<StoredFile> = Vec::new();
    while let Some(line) = lines.next() {
        if line == "*** End Patch" {
            return lines.next().is_none().then_some(edits);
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
        if edits.iter().any(|edit| edit.changed.path == path) {
            return None;
        }

        // Each `@@` starts another piece of the file.
        let mut pieces: Vec<Vec<&str>> = vec![Vec::new()];
        while let Some(line) = lines.peek().copied() {
            if line == "*** End Patch" || header(line).is_some() {
                break;
            }
            lines.next();
            let updates = matches!(kind, ChangeKind::Modified | ChangeKind::Renamed);
            if updates && (line == "@@" || line.starts_with("@@ ")) {
                pieces.push(Vec::new());
                continue;
            }
            if updates && line == "*** End of File" {
                continue;
            }
            match line.as_bytes().first()? {
                b'+' if kind != ChangeKind::Deleted => {}
                b'-' | b' ' if updates => {}
                _ => return None,
            }
            pieces.last_mut()?.push(line);
        }
        let mut patch = Patch::default();
        for piece in pieces.into_iter().filter(|piece| !piece.is_empty()) {
            patch.join(Patch::section(piece)?);
        }
        // Only a new file is reported as a whole.
        let coverage = if kind == ChangeKind::Added {
            EditCoverage::Patch
        } else {
            EditCoverage::Fragment
        };
        edits.push(file(path, previous, kind, coverage, patch));
    }
    None
}

#[cfg(test)]
mod tests {
    mod legacy_changes;

    use super::*;
    use cate_protocol::repository_rpc::{DiffSide, FileDiff};
    use serde_json::json;

    /// The first page of a captured change.
    fn shown(file: &StoredFile) -> FileDiff {
        file.patch().unwrap().page(0, false).unwrap().0
    }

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
        assert_eq!(written.changed.kind, ChangeKind::Modified);
        let fragment = shown(written);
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
            captured.changed.path,
            FilePath::Utf8("nested/created.txt".into())
        );
        assert_eq!(captured.changed.kind, ChangeKind::Added);
        assert_eq!(captured.coverage, EditCoverage::Patch);
        let fragment = shown(captured);
        assert_eq!(fragment.old, text(""));
        assert_eq!(
            fragment.new,
            DiffSide::Text {
                text: "first\nsecond\n".into()
            }
        );

        let mut formatted = payload.clone();
        formatted["part"]["state"]["metadata"]["filediff"]["additions"] = json!(3);
        let report = capture(AgentProvider::OpenCode, root, &formatted).unwrap();
        assert_eq!(report.files[0].changed.kind, ChangeKind::Added);
        assert_eq!(report.files[0].coverage, EditCoverage::Unavailable);
        assert!(report.files[0].patch.is_none());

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
            captured.changed.path,
            FilePath::Utf8("nested/café.txt".into())
        );
        assert_eq!(captured.coverage, EditCoverage::Fragment);
        assert_eq!(
            shown(captured).new,
            DiffSide::Text {
                text: "after\nsecond\n".into()
            }
        );
        assert!(capture(AgentProvider::Pi, root, &payload).is_none());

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
            captured.changed.path,
            FilePath::Utf8("nested/a/b.txt".into())
        );
        assert_eq!(captured.coverage, EditCoverage::Fragment);
        assert_eq!(
            shown(captured).old,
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
        let fragment = shown(&report.files[0]);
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
        assert_eq!(report.files[0].changed.path, FilePath::Utf8("a.txt".into()));
        assert_eq!(report.files[0].changed.kind, ChangeKind::Modified);
        assert_eq!(texts(&report), (text("one\ntwo\n"), text("uno\ndos\n")));
        for edits in [json!([]), json!([{"old_string": "one"}]), json!("one")] {
            payload["tool_input"]["edits"] = edits;
            assert!(capture(AgentProvider::ClaudeCode, root, &payload).is_none());
        }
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
            report.files[0].changed.path,
            FilePath::Utf8("nested/a.txt".into())
        );
        assert_eq!(
            texts(&report),
            (text("first\nlast\n"), text("1st\nfinal\n"))
        );

        payload["edit"] = json!({"path": "a.txt"});
        let report = capture(AgentProvider::Pi, root, &payload).unwrap();
        assert_eq!(report.files[0].coverage, EditCoverage::Unavailable);

        payload["toolName"] = json!("write");
        payload["edit"] = json!({"path": "new.txt", "existed": false, "content": "made\n"});
        let report = capture(AgentProvider::Pi, root, &payload).unwrap();
        assert_eq!(report.files[0].changed.kind, ChangeKind::Added);
        assert_eq!(texts(&report), (text(""), text("made\n")));
        payload["edit"]["existed"] = json!(true);
        let report = capture(AgentProvider::Pi, root, &payload).unwrap();
        assert_eq!(report.files[0].changed.kind, ChangeKind::Modified);
        assert_eq!(report.files[0].coverage, EditCoverage::Unavailable);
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
        assert_eq!(report.files[0].changed.kind, ChangeKind::Deleted);
        assert_eq!(report.files[0].coverage, EditCoverage::Unavailable);
        assert!(report.files[0].patch.is_none());
    }
}
