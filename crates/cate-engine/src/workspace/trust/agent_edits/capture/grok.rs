//! Grok edit capture. Grok reports every executed tool through
//! `post_tool_use`, including tools that ran without changing anything. Its
//! `search_replace` and `write` tools share one result type, whose
//! `EditsApplied` variant carries the replaced and new text. A refused write
//! arrives as `post_tool_use_failure` instead and is never an edit.
//!
//! Oversized hook payloads cut long input strings and replace the result with
//! its prompt summary (`toolResultTruncated`). That summary still names the
//! file and whether it was created, so the file is retained without a
//! fragment. Nothing reads the file after the fact.

use super::{Report, creation, file, inside, relative, replacement};
use cate_protocol::repository_rpc::ChangeKind;
use serde_json::Value;
use std::path::Path;

pub(super) fn reports_edit(payload: &Value) -> bool {
    payload["hookEventName"] == "post_tool_use"
        && matches!(
            payload["toolName"].as_str(),
            Some("search_replace" | "write")
        )
        && (payload["toolResultTruncated"] == true
            || payload["toolResult"]["type"] == "SearchReplace"
                && payload["toolResult"]["EditsApplied"].is_object())
}

pub(super) fn capture<'a>(root: &Path, payload: &'a Value) -> Option<Report<'a>> {
    if !reports_edit(payload) {
        return None;
    }
    let tool = payload["toolUseId"]
        .as_str()
        .filter(|id| super::super::valid_id(id))?;
    let cwd = Path::new(payload["cwd"].as_str()?);
    if !inside(root, cwd) {
        return None;
    }
    let path = relative(root, cwd, payload["toolInput"]["file_path"].as_str()?)?;
    let names = |reported: &str| relative(root, cwd, reported).as_ref() == Some(&path);
    let edit = if payload["toolResultTruncated"] == true {
        let (kind, reported) = outcome(payload["toolResult"].as_str()?)?;
        if !names(reported) {
            return None;
        }
        file(path, None, kind, None)
    } else {
        let applied = &payload["toolResult"]["EditsApplied"];
        let (kind, reported) = outcome(applied["tool_output_for_prompt"].as_str()?)?;
        if !names(reported) || !names(applied["absolute_path"].as_str()?) {
            return None;
        }
        let before = applied["old_string"].as_str()?;
        let after = applied["new_string"].as_str()?;
        match kind {
            ChangeKind::Added if before.is_empty() => creation(path, after),
            ChangeKind::Modified => replacement(path, before, after)?,
            _ => return None,
        }
    };
    Some(Report {
        tool: Some(tool),
        cwd,
        files: vec![edit],
    })
}

/// The pinned CLI's success summaries, and the path each one names. An empty
/// `search_replace` on an existing empty file also reports a creation.
fn outcome(message: &str) -> Option<(ChangeKind, &str)> {
    if let Some(path) = message
        .strip_prefix("Wrote file successfully to ")
        .and_then(|rest| rest.strip_suffix('.'))
    {
        return Some((ChangeKind::Modified, path));
    }
    let rest = message.strip_prefix("The file ")?;
    [
        (" has been created.", ChangeKind::Added),
        (" has been created successfully.", ChangeKind::Added),
        (" has been updated successfully.", ChangeKind::Modified),
        (
            " has been updated. All occurrences were successfully replaced.",
            ChangeKind::Modified,
        ),
    ]
    .into_iter()
    .find_map(|(suffix, kind)| rest.strip_suffix(suffix).map(|path| (kind, path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{agent_rpc::EditCoverage, file_rpc::FilePath, repository_rpc::DiffSide};
    use serde_json::json;

    const ROOT: &str = "/work/project";

    /// Trimmed from the pinned 1.0.83 CLI's `post_tool_use` hook. The
    /// snake_case aliases Grok also sends are omitted.
    fn applied(tool: &str, path: &str, old: &str, new: &str, summary: &str) -> Value {
        json!({
            "hookEventName": "post_tool_use",
            "sessionId": "01a23d05-cbee-7bb2-9234-b8956d1583f9",
            "cwd": ROOT,
            "toolName": tool,
            "toolUseId": "call_0",
            "toolInput": {"file_path": path},
            "toolInputTruncated": false,
            "toolResultTruncated": false,
            "toolResult": {"type": "SearchReplace", "EditsApplied": {
                "old_string": old,
                "new_string": new,
                "tool_output_for_prompt": summary,
                "absolute_path": format!("{ROOT}/{}", path.trim_start_matches(&format!("{ROOT}/"))),
                "edits": {"details": [{"old_string": old, "old_line": 2, "new_string": new,
                    "new_line": 2, "context_before": "", "context_after": "", "line_prefix": ""}]},
            }},
        })
    }

    fn text(value: &str) -> DiffSide {
        DiffSide::Text { text: value.into() }
    }

    #[test]
    fn search_replace_keeps_its_reported_fragment() {
        let payload = applied(
            "search_replace",
            "fixture-edit.txt",
            "original Grok fixture line",
            "updated Grok fixture line",
            "The file fixture-edit.txt has been updated successfully.",
        );
        assert!(super::super::reports_edit(&payload));
        let report = capture(Path::new(ROOT), &payload).unwrap();
        assert_eq!(report.tool, Some("call_0"));
        let [edited] = report.files.as_slice() else {
            panic!("one search_replace file");
        };
        assert_eq!(
            edited.file.changed.path,
            FilePath::Utf8("fixture-edit.txt".into())
        );
        assert_eq!(edited.file.changed.kind, ChangeKind::Modified);
        assert_eq!(edited.file.coverage, EditCoverage::Fragment);
        let fragment = edited.fragment.as_ref().unwrap();
        assert_eq!(fragment.old, text("original Grok fixture line"));
        assert_eq!(fragment.new, text("updated Grok fixture line"));

        let all = applied(
            "search_replace",
            "rep.txt",
            "a",
            "c",
            "The file rep.txt has been updated. All occurrences were successfully replaced.",
        );
        assert!(capture(Path::new(ROOT), &all).is_some());
    }

    #[test]
    fn write_distinguishes_creation_from_replacement() {
        let path = "/work/project/fixture-written.txt";
        let created = applied(
            "write",
            path,
            "",
            "created\n",
            "The file /work/project/fixture-written.txt has been created.",
        );
        let report = capture(Path::new(ROOT), &created).unwrap();
        let written = &report.files[0];
        assert_eq!(written.file.changed.kind, ChangeKind::Added);
        let fragment = written.fragment.as_ref().unwrap();
        assert_eq!(fragment.old, DiffSide::Missing);
        assert_eq!(fragment.new, text("created\n"));

        let replaced = applied(
            "write",
            path,
            "created\n",
            "rewritten\n",
            "Wrote file successfully to /work/project/fixture-written.txt.",
        );
        let report = capture(Path::new(ROOT), &replaced).unwrap();
        assert_eq!(report.files[0].file.changed.kind, ChangeKind::Modified);
        assert_eq!(
            report.files[0].fragment.as_ref().unwrap().old,
            text("created\n")
        );

        let mut creation_claim = replaced.clone();
        creation_claim["toolResult"]["EditsApplied"]["tool_output_for_prompt"] =
            json!("The file /work/project/fixture-written.txt has been created.");
        assert!(capture(Path::new(ROOT), &creation_claim).is_none());

        let mut unchanged = replaced;
        unchanged["toolResult"]["EditsApplied"]["new_string"] = json!("created\n");
        assert!(capture(Path::new(ROOT), &unchanged).is_none());
    }

    #[test]
    fn unapplied_failed_and_foreign_results_are_not_edits() {
        let root = Path::new(ROOT);
        let payload = applied(
            "search_replace",
            "fixture-edit.txt",
            "before",
            "after",
            "The file fixture-edit.txt has been updated successfully.",
        );
        let mut missed = payload.clone();
        missed["toolResult"] = json!({"type": "SearchReplace", "NoMatchesFound": {
            "message": "The string to replace was not found in the file.",
            "file_path": "/work/project/fixture-edit.txt",
        }});
        let mut failed = payload.clone();
        failed["hookEventName"] = json!("post_tool_use_failure");
        let mut read = payload.clone();
        read["toolName"] = json!("read_file");
        for rejected in [missed, failed, read] {
            assert!(!super::super::reports_edit(&rejected));
            assert!(capture(root, &rejected).is_none());
        }
        for (pointer, value) in [
            ("/toolUseId", Value::Null),
            ("/cwd", json!("/work/project-other")),
            ("/toolInput/file_path", json!("../outer.txt")),
            ("/toolInput/file_path", json!(".git/config")),
            (
                "/toolResult/EditsApplied/absolute_path",
                json!("/work/project/other.txt"),
            ),
            (
                "/toolResult/EditsApplied/tool_output_for_prompt",
                json!("The file other.txt has been updated successfully."),
            ),
            (
                "/toolResult/EditsApplied/tool_output_for_prompt",
                json!("Something else happened."),
            ),
        ] {
            let mut changed = payload.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(capture(root, &changed).is_none(), "{pointer}");
        }
    }

    #[test]
    fn truncated_results_keep_the_named_file_without_a_fragment() {
        let root = Path::new(ROOT);
        let mut payload = applied("write", "/work/project/big.txt", "", "", "");
        payload["toolInputTruncated"] = json!(true);
        payload["toolResultTruncated"] = json!(true);
        payload["toolInput"]["content"] = json!("yyyy #ac1697f4852a4b6f [truncated]");
        for (summary, kind) in [
            (
                "The file /work/project/big.txt has been created.",
                ChangeKind::Added,
            ),
            (
                "Wrote file successfully to /work/project/big.txt.",
                ChangeKind::Modified,
            ),
        ] {
            payload["toolResult"] = json!(summary);
            assert!(super::super::reports_edit(&payload));
            let report = capture(root, &payload).unwrap();
            let file = &report.files[0];
            assert_eq!(file.file.changed.path, FilePath::Utf8("big.txt".into()));
            assert_eq!(file.file.changed.kind, kind);
            assert_eq!(file.file.coverage, EditCoverage::Unavailable);
            assert!(file.fragment.is_none());
        }
        payload["toolResult"] = json!("Wrote file successfully to /work/project/other.txt.");
        assert!(capture(root, &payload).is_none());
        payload["toolResult"] = json!({"type": "SearchReplace"});
        assert!(capture(root, &payload).is_none());
    }
}
