//! What an edit tool's call changes, by file, from each CLI's way of saying it:
//! its input as it starts, and what it reports of the file once done. What a
//! shell command writes is not in its call.

use super::steps::{plain, relative, tool_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What the edits of one step hold together, for a chat to show.
const MAX_DIFF_CHARS: usize = 4000;
const MAX_LINE_CHARS: usize = 400;
const MAX_FILES: usize = 64;
const MAX_PATH_BYTES: usize = 4096;
/// Lines shown around what a replaced text changed.
const CONTEXT: usize = 3;

/// What an edit tool's call changed in one file, as the call says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentFileEdit {
    /// Relative to the checkout when it is in it.
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
    /// Its lines, each after `+`, `-` or a space; `@@` begins another place.
    pub diff: String,
    /// `diff` is only its start; the counts are of all of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

fn valid_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= MAX_PATH_BYTES && !path.chars().any(char::is_control)
}

pub(super) fn valid(edits: &[AgentFileEdit]) -> bool {
    edits.len() <= MAX_FILES
        && edits.iter().all(|edit| {
            valid_path(&edit.path)
                && !(edit.diff.chars()).any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        })
        && (edits.iter().map(|edit| edit.diff.chars().count())).sum::<usize>() <= MAX_DIFF_CHARS
}

fn lines_of(text: &str) -> Vec<String> {
    let text = plain(text);
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// The changed lines of a replaced text, with a few that stayed around them.
fn replaced(before: &str, after: &str) -> Vec<String> {
    let (old, now) = (lines_of(before), lines_of(after));
    let head = old.iter().zip(&now).take_while(|(a, b)| a == b).count();
    let tail = (old[head..].iter().rev())
        .zip(now[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_end, now_end) = (old.len() - tail, now.len() - tail);
    let shown = |mark: char, lines: &[String]| -> Vec<String> {
        lines.iter().map(|line| format!("{mark}{line}")).collect()
    };
    [
        shown(' ', &old[head.saturating_sub(CONTEXT)..head]),
        shown('-', &old[head..old_end]),
        shown('+', &now[head..now_end]),
        shown(' ', &old[old_end..old.len().min(old_end + CONTEXT)]),
    ]
    .concat()
}

fn hunk_lines<'a>(lines: impl Iterator<Item = &'a String>) -> Vec<String> {
    lines
        .filter(|line| line.starts_with(['-', '+', ' ']) || line.starts_with("@@"))
        .cloned()
        .collect()
}

/// The text of an `apply_patch` envelope, in any CLI's field.
pub(super) fn patch_text(input: &Value) -> Option<&str> {
    [
        input,
        &input["command"],
        &input["patchText"],
        &input["patch"],
        &input["input"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|text| text.trim_start().starts_with("*** Begin Patch"))
}

/// The edits of a patch, by file.
fn patched(patch: &str) -> Vec<(String, Vec<String>)> {
    let lines = lines_of(patch);
    let file = |line: &String| {
        ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
            .iter()
            .find_map(|marker| line.strip_prefix(marker))
            .map(|path| path.trim().to_owned())
    };
    let starts: Vec<usize> = (0..lines.len())
        .filter(|at| file(&lines[*at]).is_some())
        .collect();
    let ends = starts.iter().skip(1).copied().chain([lines.len()]);
    starts
        .iter()
        .zip(ends)
        .filter_map(|(start, end)| {
            let section = &lines[start + 1..end];
            let moved = (section.first())
                .and_then(|line| line.strip_prefix("*** Move to: "))
                .map(|path| path.trim().to_owned());
            Some((
                moved.or_else(|| file(&lines[*start]))?,
                hunk_lines(section.iter()),
            ))
        })
        .collect()
}

/// The files Codex's server says it edits: a new or deleted file's text, else a
/// diff.
pub(super) fn reported(input: &Value) -> Option<Vec<(String, Vec<String>)>> {
    let changes = input["changes"].as_array()?.iter();
    Some(
        changes
            .filter_map(|change| {
                let moved = change["kind"]["move_path"].as_str();
                let path = moved.or_else(|| change["path"].as_str())?.trim().to_owned();
                let lines = lines_of(change["diff"].as_str().unwrap_or_default());
                let mark = match change["kind"]["type"].as_str() {
                    Some("add") => '+',
                    Some("delete") => '-',
                    _ => {
                        let first = lines.iter().position(|line| line.starts_with("@@"));
                        return Some((path, hunk_lines(lines[first.unwrap_or(0)..].iter())));
                    }
                };
                Some((
                    path,
                    lines.iter().map(|line| format!("{mark}{line}")).collect(),
                ))
            })
            .collect(),
    )
}

/// The lines of one file, as the CLI reports or asks for them.
fn file_lines(input: &Value, result: &Value) -> Option<Vec<String>> {
    if let Some(hunks) = (result["structuredPatch"].as_array()).filter(|hunks| !hunks.is_empty()) {
        let mut lines = Vec::new();
        for hunk in hunks {
            let at = |field: &str| hunk[field].as_u64().unwrap_or_default();
            lines.push(format!(
                "@@ -{},{} +{},{} @@",
                at("oldStart"),
                at("oldLines"),
                at("newStart"),
                at("newLines")
            ));
            let said = hunk["lines"].as_array().into_iter().flatten();
            lines.extend(said.filter_map(Value::as_str).map(plain));
        }
        return Some(lines);
    }
    if let Some(diff) = result["diff"].as_str() {
        let lines = lines_of(diff);
        if let Some(first) = lines.iter().position(|line| line.starts_with("@@ ")) {
            return Some(hunk_lines(lines[first..].iter()));
        }
    }
    if let Some(content) = input["content"].as_str() {
        let lines = lines_of(content);
        return Some(lines.iter().map(|line| format!("+{line}")).collect());
    }
    let said = |edit: &Value, fields: [&str; 3]| {
        let mut texts = fields.into_iter().filter_map(|field| edit[field].as_str());
        texts.next().map(str::to_owned)
    };
    let own = std::slice::from_ref(input);
    let edits: Vec<Vec<String>> = input["edits"]
        .as_array()
        .map_or(own, Vec::as_slice)
        .iter()
        .filter_map(|edit| {
            let before = said(edit, ["old_string", "oldString", "oldText"])?;
            let after = said(edit, ["new_string", "newString", "newText"])?;
            Some(replaced(&before, &after))
        })
        .collect();
    let several = edits.len() > 1;
    (!edits.is_empty()).then(|| {
        let place = |lines| several.then(|| "@@".to_owned()).into_iter().chain(lines);
        edits.into_iter().flat_map(place).collect()
    })
}

/// What a call of `name` changes; paths show relative to the first of
/// `checkouts` they are in.
pub(super) fn call_edits(
    name: &str,
    input: &Value,
    result: &Value,
    checkouts: &[&str],
) -> Vec<AgentFileEdit> {
    if !matches!(tool_name(name).as_str(), "Edit" | "Write") {
        return Vec::new();
    }
    let parsed = (input.as_str())
        .filter(|text| text.trim_start().starts_with('{'))
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let input = parsed.as_ref().unwrap_or(input);
    let files = match patch_text(input) {
        Some(patch) => patched(patch),
        None if input["changes"].is_array() => reported(input).unwrap_or_default(),
        None => ["file_path", "filePath", "path"]
            .into_iter()
            .find_map(|field| input[field].as_str())
            .and_then(|path| Some((path.trim().to_owned(), file_lines(input, result)?)))
            .into_iter()
            .collect(),
    };
    let mut left = MAX_DIFF_CHARS;
    files
        .into_iter()
        .filter(|(path, _)| valid_path(path))
        .take(MAX_FILES)
        .map(|(path, lines)| {
            let mut shown: Vec<String> = Vec::new();
            for line in &lines {
                let mut text: String = line.chars().take(MAX_LINE_CHARS).collect();
                if text.len() < line.len() {
                    text.pop();
                    text.push('…');
                }
                let size = text.chars().count() + 1;
                if size > left {
                    break;
                }
                left -= size;
                shown.push(text);
            }
            let path = path.strip_prefix("./").unwrap_or(&path);
            AgentFileEdit {
                path: relative(path, checkouts).to_owned(),
                additions: lines.iter().filter(|line| line.starts_with('+')).count(),
                deletions: lines.iter().filter(|line| line.starts_with('-')).count(),
                cut: shown.len() < lines.len(),
                diff: shown.join("\n"),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CHECKOUT: &str = "/work/repo";
    const FILE: &str = "/work/repo/src/a.ts";

    fn edits(name: &str, input: Value, result: Value) -> Value {
        json!(call_edits(name, &input, &result, &[CHECKOUT]))
    }

    #[test]
    fn a_replaced_text_and_a_written_file_are_read_from_every_clis_spelling() {
        let (old, new) = ("keep\nold", "keep\nnew\nmore");
        let replaced = json!([{"path": "src/a.ts", "additions": 2, "deletions": 1,
            "diff": " keep\n-old\n+new\n+more"}]);
        for input in [
            json!({"file_path": FILE, "old_string": old, "new_string": new}),
            json!({"filePath": FILE, "oldString": old, "newString": new}),
            json!({"path": "src/a.ts", "edits": [{"oldText": old, "newText": new}]}),
        ] {
            assert_eq!(edits("edit", input, Value::Null), replaced);
        }
        let written = json!([{"path": "src/a.ts", "additions": 3, "deletions": 0,
            "diff": "+a\n+\n+b"}]);
        for field in ["file_path", "filePath", "path"] {
            let input = json!({field: FILE, "content": "a\n\nb\n"});
            assert_eq!(edits("Write", input, Value::Null), written);
        }
        assert_eq!(
            edits("Bash", json!({"command": "x > a.ts"}), json!(null)),
            json!([])
        );
        assert_eq!(
            edits("Read", json!({"file_path": FILE}), json!(null)),
            json!([])
        );
    }

    #[test]
    fn what_the_cli_reports_of_the_file_counts_over_its_input() {
        let input = json!({"file_path": FILE, "content": "a\nc\n"});
        let changed = json!([{"path": "src/a.ts", "additions": 1, "deletions": 1,
            "diff": "@@ -1,2 +1,2 @@\n a\n-b\n+c"}]);
        let hunk = json!({"oldStart": 1, "oldLines": 2, "newStart": 1, "newLines": 2,
            "lines": [" a", "-b", "+c"]});
        let result = json!({"structuredPatch": [hunk]});
        assert_eq!(edits("Write", input.clone(), result), changed);
        let created = edits("Write", input, json!({"structuredPatch": []}));
        assert_eq!(created[0]["additions"], 2);
        let diff = "--- a\n+++ b\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n\\ No newline at end of file\n";
        let input = json!({"filePath": FILE, "oldString": "b", "newString": "c"});
        assert_eq!(edits("edit", input, json!({ "diff": diff })), changed);
    }

    #[test]
    fn a_patch_names_each_file_also_one_moved_deleted_or_outside() {
        let patch = "*** Begin Patch\n*** Update File: src/a.ts\n*** Move to: src/b.ts\n@@ fn\n keep\n-old\n+new\n*** Delete File: gone.ts\n*** Add File: /etc/x.conf\n+x\n*** End Patch";
        let changed = json!([
            {"path": "src/b.ts", "additions": 1, "deletions": 1, "diff": "@@ fn\n keep\n-old\n+new"},
            {"path": "gone.ts", "additions": 0, "deletions": 0, "diff": ""},
            {"path": "/etc/x.conf", "additions": 1, "deletions": 0, "diff": "+x"},
        ]);
        for input in [
            json!({ "command": patch }),
            json!({ "patchText": patch }),
            json!(patch),
        ] {
            assert_eq!(edits("apply_patch", input, Value::Null), changed);
        }
    }

    #[test]
    fn of_a_long_edit_the_start_is_kept_and_all_of_it_counted() {
        let input = json!({"file_path": FILE, "content": "line\n".repeat(5000)});
        let kept = call_edits("Write", &input, &Value::Null, &[CHECKOUT]);
        assert_eq!((kept[0].additions, kept[0].cut), (5000, true));
        assert!(valid(&kept));
    }
}
