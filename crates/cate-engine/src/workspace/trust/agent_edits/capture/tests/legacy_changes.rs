use super::*;

#[test]
fn legacy_fragment_lines_preserve_empty_rows_without_a_trailing_sentinel() {
    for (old, new, deleted, added) in [
        ("before\n", "after\n", 1, 1),
        ("before", "after", 1, 1),
        ("before\r\n", "after\r\n", 1, 1),
        ("\n", "", 1, 0),
    ] {
        let patch = Patch::fragment(old, new);
        assert_eq!(patch.counts(), (added, deleted), "{old:?} -> {new:?}");
    }
}

// Legacy counted unchanged blank rows around the edit. The rewrite counts
// only changed rows (integration decision 2026-12-03).
#[test]
fn fragment_totals_count_only_changed_rows() {
    for (old, new) in [("before\n\n", "after\n\n"), ("\nbefore\n", "\nafter\n")] {
        assert_eq!(
            Patch::fragment(old, new).counts(),
            (1, 1),
            "{old:?} -> {new:?}"
        );
    }
}

#[test]
fn legacy_codex_command_wrapped_patch_binds_renames_and_rejects_escape() {
    let root = Path::new("/work/project");
    let patch = "*** Begin Patch\n*** Update File: nested/é.txt\n@@\n before context\n-old\n+new\n*** Add File: created.txt\n+created\n*** Delete File: obsolete.txt\n*** Update File: old name.txt\n*** Move to: new name.txt\n@@\n-old name\n+new name\n*** End Patch\n";
    let mut payload = json!({
        "hook_event_name": "PostToolUse", "tool_name": "apply_patch", "tool_use_id": "native-patch",
        "cwd": "/work/project",
        "tool_input": {"command": patch},
        "tool_response": "Exit code: 0\nWall time: 0 seconds\nOutput:\nSuccess. Updated the following files:\n",
    });
    let report = capture(AgentProvider::Codex, root, &payload).unwrap();
    let [updated, created, deleted, renamed] = report.files.as_slice() else {
        panic!("expected every reported file");
    };
    assert_eq!(updated.changed.path, FilePath::Utf8("nested/é.txt".into()));
    assert_eq!(
        shown(updated).old,
        DiffSide::Text {
            text: "before context\nold\n".into()
        }
    );
    assert_eq!(
        shown(updated).new,
        DiffSide::Text {
            text: "before context\nnew\n".into()
        }
    );
    assert_eq!(created.changed.kind, ChangeKind::Added);
    assert_eq!(created.changed.path, FilePath::Utf8("created.txt".into()));
    let created_diff = shown(created);
    assert_eq!(
        created_diff.new,
        DiffSide::Text {
            text: "created\n".into()
        }
    );
    assert_eq!(deleted.changed.kind, ChangeKind::Deleted);
    assert_eq!(deleted.coverage, EditCoverage::Unavailable);
    assert!(deleted.patch.is_none());
    assert_eq!(renamed.changed.kind, ChangeKind::Renamed);
    assert_eq!(renamed.changed.path, FilePath::Utf8("new name.txt".into()));
    assert_eq!(
        renamed.changed.previous_path,
        Some(FilePath::Utf8("old name.txt".into()))
    );
    let renamed_diff = shown(renamed);
    let [hunk] = renamed_diff.hunks.as_deref().unwrap() else {
        panic!("expected one changed line on each side");
    };
    assert_eq!(
        (hunk.old_end - hunk.old_start, hunk.new_end - hunk.new_start),
        (1, 1)
    );

    payload["tool_name"] = json!("Bash");
    assert!(capture(AgentProvider::Codex, root, &payload).is_none());
    payload["tool_name"] = json!("apply_patch");
    payload["tool_input"]["command"] = json!(patch.replace("new name.txt", "../outside.txt"));
    assert!(capture(AgentProvider::Codex, root, &payload).is_none());
}

#[test]
fn legacy_opencode_whole_file_write_preserves_unavailable_evidence() {
    let root = Path::new("/work/project");
    let payload = json!({
        "type": "message.part.updated", "sessionID": "ses_review", "directory": root,
        "part": {
            "type": "tool", "tool": "write", "sessionID": "ses_review", "callID": "call_write",
            "state": {
                "status": "completed", "input": {"filePath": "target.txt", "content": "after\n"},
                "metadata": {"diagnostics": {}, "filepath": "/work/project/target.txt", "exists": true, "truncated": false}
            }
        },
    });
    let report =
        capture(AgentProvider::OpenCode, root, &payload).expect("retain the file identity");
    assert_eq!(
        report.files[0].changed.path,
        FilePath::Utf8("target.txt".into())
    );
    assert_eq!(report.files[0].coverage, EditCoverage::Unavailable);
    assert!(report.files[0].patch.is_none());
}

#[test]
fn legacy_unified_patch_keeps_safe_files_deletions_and_quoted_paths() {
    let root = Path::new("/repo");
    let hunk = |path| {
        format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-old\n+new\n"
        )
    };
    let multi = hunk("a.ts") + &hunk("b.ts") + &hunk("../secret");
    let captured = patch(root, root, &multi)
        .expect("the native parser rejected the safe files in the legacy unified patch");
    let paths: Vec<_> = captured
        .iter()
        .map(|edit| edit.changed.path.clone())
        .collect();
    assert_eq!(
        paths,
        [FilePath::Utf8("a.ts".into()), FilePath::Utf8("b.ts".into())]
    );
    let deleted = patch(
        root,
        root,
        &hunk("a.ts").replace("+++ b/a.ts", "+++ /dev/null"),
    )
    .unwrap();
    assert_eq!(deleted[0].changed.kind, ChangeKind::Deleted);
    let quoted = patch(root, root, "diff --git \"a/a b.ts\" \"b/a b.ts\"\n--- \"a/a b.ts\"\n+++ \"b/a b.ts\"\n@@ -1 +1 @@\n-a\n+b\n").unwrap();
    assert_eq!(quoted[0].changed.path, FilePath::Utf8("a b.ts".into()));
}

#[test]
fn legacy_claude_write_without_a_before_image_still_records_the_file() {
    let root = Path::new("/repo");
    let mut payload = json!({
        "hook_event_name":"PostToolUse", "tool_name":"Edit", "tool_use_id":"edit-scope", "cwd":root,
        "tool_input":{"file_path":"/repo/a.ts", "old_string":"a", "new_string":"b"},
    });
    let edit = capture(AgentProvider::ClaudeCode, root, &payload).unwrap();
    let fragment = shown(&edit.files[0]);
    assert_eq!(fragment.old, DiffSide::Text { text: "a\n".into() });
    let [hunk] = fragment.hunks.as_deref().unwrap() else {
        panic!("expected one fragment hunk");
    };
    assert_eq!((hunk.old_start, hunk.new_start), (0, 0));
    payload["tool_input"]["file_path"] = "/another/a.ts".into();
    assert!(capture(AgentProvider::ClaudeCode, root, &payload).is_none());
    payload["tool_name"] = "Read".into();
    payload["tool_input"]["file_path"] = "a.ts".into();
    assert!(capture(AgentProvider::ClaudeCode, root, &payload).is_none());
    payload["tool_name"] = "Write".into();
    payload["tool_input"] = json!({"file_path":"/repo/a.ts", "content":"hello"});
    let written = capture(AgentProvider::ClaudeCode, root, &payload)
        .expect("native Claude capture dropped the file identity when Write lacked a before image");
    assert_eq!(written.files[0].changed.path, FilePath::Utf8("a.ts".into()));
    assert_eq!(written.files[0].coverage, EditCoverage::Unavailable);
    assert!(written.files[0].patch.is_none());
}

#[test]
fn legacy_claude_structured_patch_keeps_the_exact_fragment() {
    let root = Path::new("/repo");
    let payload = json!({
        "hook_event_name":"PostToolUse", "tool_name":"Edit", "tool_use_id":"structured", "cwd":root,
        "tool_input":{"file_path":"b.ts"},
        "tool_response":{"structuredPatch":[{"oldStart":20,"oldLines":1,"newStart":20,"newLines":1,"lines":["-a","+b"]}]},
    });
    let captured = capture(AgentProvider::ClaudeCode, root, &payload)
        .expect("native Claude capture discarded provider-supplied structured patch evidence");
    let [file] = captured.files.as_slice() else {
        panic!("expected one reported file");
    };
    assert_eq!(file.changed.path, FilePath::Utf8("b.ts".into()));
    let fragment = shown(file);
    assert_eq!(fragment.old, DiffSide::Text { text: "a\n".into() });
    assert_eq!(fragment.new, DiffSide::Text { text: "b\n".into() });
    let [hunk] = fragment.hunks.as_deref().unwrap() else {
        panic!("expected the one reported hunk");
    };
    assert_eq!((hunk.old_start, hunk.old_end), (0, 1));
    assert_eq!((hunk.new_start, hunk.new_end), (0, 1));
    // Claude says where the lines are, and its hunks win over the input.
    assert_eq!(file.coverage, EditCoverage::Patch);
    let place = &file.patch().unwrap().page(0, true).unwrap().1[0];
    assert_eq!((place.old_start, place.new_start), (20, 20));
    assert_eq!((file.additions, file.deletions), (Some(1), Some(1)));
}

#[test]
fn claude_overwrite_without_the_old_text_uses_the_reported_hunks() {
    let root = Path::new("/repo");
    let mut payload = json!({
        "hook_event_name":"PostToolUse", "tool_name":"Write", "tool_use_id":"large", "cwd":root,
        "tool_input":{"file_path":"b.ts","content":"one\ntwo\n"},
        "tool_response":{"type":"update","filePath":"/repo/b.ts","content":"one\ntwo\n",
            "structuredPatch":[{"oldStart":2,"oldLines":0,"newStart":2,"newLines":1,"lines":["+two"]}]},
    });
    let lines = |payload: &serde_json::Value| {
        let report = capture(AgentProvider::ClaudeCode, root, payload).unwrap();
        let file = &report.files[0];
        (file.coverage, file.additions, file.deletions)
    };
    assert_eq!(lines(&payload), (EditCoverage::Patch, Some(1), Some(0)));
    payload["tool_response"]["structuredPatch"] = json!([]);
    assert_eq!(lines(&payload), (EditCoverage::Unavailable, None, None));
}

/// OpenCode 1.19's `apply_patch` result, as its plugin reports it.
#[test]
fn opencode_patches_record_every_file_with_the_counted_lines() {
    let root = Path::new("/repo");
    let text = "*** Begin Patch\n*** Update File: a.ts\n@@\n   if (x) {\n-    old()\n+    new()\n*** Update File: old.ts\n*** Move to: new.ts\n@@\n-one\n+two\n*** Add File: made.ts\n+first\n+second\n*** Delete File: gone.ts\n*** End Patch";
    let report = |name: &str, kind: &str, additions: u32, deletions: u32| {
        json!({
            "filePath": format!("/repo/{name}"), "type": kind,
            "additions": additions, "deletions": deletions,
        })
    };
    let mut moved = report("old.ts", "move", 1, 1);
    moved["movePath"] = json!("/repo/new.ts");
    let mut gone = report("gone.ts", "delete", 0, 3);
    // OpenCode counts one line too many; its patch has the real ones.
    gone["patch"] = json!(
        "Index: /repo/gone.ts\n===\n--- /repo/gone.ts\n+++ /repo/gone.ts\n@@ -1,2 +0,0 @@\n-a\n-b\n"
    );
    let mut payload = json!({
        "type": "message.part.updated", "sessionID": "session", "directory": root,
        "part": {"type": "tool", "tool": "apply_patch", "sessionID": "session", "callID": "call",
            "state": {"status": "completed", "input": {"patchText": text}, "metadata": {"files": [
                report("a.ts", "update", 2, 2), moved, report("made.ts", "add", 2, 0), gone,
                {"filePath": "/elsewhere/b.ts", "type": "update", "additions": 1, "deletions": 1},
            ]}}},
    });
    assert!(reports_edit(&payload));
    let rows = |payload: &serde_json::Value| -> Vec<_> {
        let report = capture(AgentProvider::OpenCode, root, payload).unwrap();
        let files = report.files.iter();
        files
            .map(|file| {
                let FilePath::Utf8(path) = &file.changed.path else {
                    panic!("a UTF-8 path");
                };
                let counts = (file.additions, file.deletions);
                (path.clone(), file.changed.kind, file.coverage, counts)
            })
            .collect()
    };
    let row = |path: &str, kind, coverage, additions, deletions| {
        (
            path.to_owned(),
            kind,
            coverage,
            (Some(additions), Some(deletions)),
        )
    };
    use ChangeKind::{Added, Deleted, Modified, Renamed};
    assert_eq!(
        rows(&payload),
        [
            row("a.ts", Modified, EditCoverage::Fragment, 2, 2),
            row("new.ts", Renamed, EditCoverage::Fragment, 1, 1),
            row("made.ts", Added, EditCoverage::Patch, 2, 0),
            row("gone.ts", Deleted, EditCoverage::Patch, 0, 2),
        ]
    );
    let report = capture(AgentProvider::OpenCode, root, &payload).unwrap();
    assert_eq!(
        shown(&report.files[0]).new,
        DiffSide::Text {
            text: "  if (x) {\n    new()\n".into()
        }
    );
    // Without the text, the files and their counted lines remain.
    payload["part"]["state"]["input"] = json!({});
    assert_eq!(
        rows(&payload)[..3],
        [
            row("a.ts", Modified, EditCoverage::Unavailable, 2, 2),
            row("new.ts", Renamed, EditCoverage::Unavailable, 1, 1),
            row("made.ts", Added, EditCoverage::Unavailable, 2, 0),
        ]
    );
}

#[test]
fn opencode_edits_take_the_counted_lines_of_every_replaced_place() {
    let root = Path::new("/repo");
    let payload = |input: serde_json::Value| {
        json!({
            "type": "message.part.updated", "sessionID": "session", "directory": root,
            "part": {"type": "tool", "tool": "edit", "sessionID": "session", "callID": "call",
                "state": {"status": "completed", "input": input, "metadata": {"filediff":
                    {"file": "/repo/a.ts", "additions": 3, "deletions": 3}}}},
        })
    };
    for (input, coverage) in [
        (
            json!({"filePath": "a.ts", "oldString": "a", "newString": "b"}),
            EditCoverage::Fragment,
        ),
        (json!({"filePath": "a.ts"}), EditCoverage::Unavailable),
    ] {
        let payload = payload(input);
        let report = capture(AgentProvider::OpenCode, root, &payload).unwrap();
        let file = &report.files[0];
        assert_eq!(file.coverage, coverage);
        assert_eq!((file.additions, file.deletions), (Some(3), Some(3)));
    }
}

#[test]
fn codex_file_changes_read_the_whole_text_of_new_and_deleted_files() {
    let root = Path::new("/repo");
    let payload = json!({
        "hook_event_name": "PostToolUse", "tool_name": "fileChange", "tool_use_id": "changes",
        "cwd": root, "tool_input": {"changes": [
            {"path": "/repo/made.ts", "kind": {"type": "add"}, "diff": "one\n+two\n"},
            {"path": "/repo/gone.ts", "kind": {"type": "delete"}, "diff": "one\n"},
            {"path": "/repo/old.ts", "kind": {"type": "update", "move_path": "/repo/new.ts"},
                "diff": "@@ -4 +4 @@\n-a\n+b\n"},
        ]},
    });
    let report = capture(AgentProvider::Codex, root, &payload).unwrap();
    let rows: Vec<_> = report
        .files
        .iter()
        .map(|file| {
            (
                file.changed.kind,
                file.coverage,
                file.additions,
                file.deletions,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (ChangeKind::Added, EditCoverage::Patch, Some(2), Some(0)),
            (ChangeKind::Deleted, EditCoverage::Patch, Some(0), Some(1)),
            (ChangeKind::Renamed, EditCoverage::Patch, Some(1), Some(1)),
        ]
    );
    assert_eq!(
        report.files[2].changed.previous_path,
        Some(FilePath::Utf8("old.ts".into()))
    );
}

#[test]
fn unified_agent_patch_decodes_an_octal_utf8_file_name() {
    let root = Path::new("/repo");
    let native = "*** Begin Patch\n*** Update File: é.ts\n@@\n-a\n+b\n*** End Patch\n";
    let quoted = concat!(
        r#"diff --git "a/\303\251.ts" "b/\303\251.ts""#,
        "\n",
        r#"--- "a/\303\251.ts""#,
        "\n",
        r#"+++ "b/\303\251.ts""#,
        "\n",
        "@@ -1 +1 @@\n-a\n+b\n"
    );
    let verify = |edits: Vec<StoredFile>| {
        let [edit] = edits.as_slice() else {
            panic!("the patch must report exactly one changed file");
        };
        assert_eq!(edit.changed.path, FilePath::Utf8("é.ts".into()));
        let fragment = shown(edit);
        assert_eq!(fragment.old, DiffSide::Text { text: "a\n".into() });
        assert_eq!(fragment.new, DiffSide::Text { text: "b\n".into() });
        let [hunk] = fragment.hunks.as_deref().unwrap() else {
            panic!("the edit must report one hunk");
        };
        assert_eq!(
            (hunk.old_end - hunk.old_start, hunk.new_end - hunk.new_start),
            (1, 1)
        );
    };
    verify(patch(root, root, native).expect("native patch is a Unicode positive control"));
    verify(patch(root, root, quoted).expect("the octal UTF-8 Git patch must report its file"));
}

#[test]
fn native_multiline_edits_and_creations_keep_exact_changed_line_counts() {
    let root = Path::new("/repo");
    let cases = [
        (
            AgentProvider::ClaudeCode,
            json!({
                "hook_event_name": "PostToolUse", "tool_name": "MultiEdit",
                "tool_use_id": "multi", "cwd": root,
                "tool_input": {"file_path": "a.ts", "edits": [
                    {"old_string": "a\nb", "new_string": "c"},
                    {"old_string": "d", "new_string": "e\nf"}
                ]}
            }),
            &[("a.ts", ChangeKind::Modified, 3, 3)][..],
        ),
        (
            AgentProvider::ClaudeCode,
            json!({
                "hook_event_name": "PostToolUse", "tool_name": "Write",
                "tool_use_id": "write", "cwd": root,
                "tool_input": {"file_path": "new.ts", "content": "a\nb\n"},
                "tool_response": {"type": "create", "filePath": "new.ts", "content": "a\nb\n"}
            }),
            &[("new.ts", ChangeKind::Added, 0, 2)][..],
        ),
        (
            AgentProvider::Codex,
            json!({
                "hook_event_name": "PostToolUse", "tool_name": "apply_patch",
                "tool_use_id": "patch", "cwd": root,
                "tool_input": {"command": concat!(
                    "*** Begin Patch\n*** Update File: a.ts\n@@\n-old\n+new\n",
                    "*** Add File: b.ts\n+created\n*** End Patch"
                )},
                "tool_response": "Success. Updated the following files:"
            }),
            &[
                ("a.ts", ChangeKind::Modified, 1, 1),
                ("b.ts", ChangeKind::Added, 0, 1),
            ][..],
        ),
    ];
    for (provider, payload, expected) in cases {
        let captured = capture(provider, root, &payload).unwrap();
        assert_eq!(captured.files.len(), expected.len());
        for (edit, (path, kind, deleted, added)) in captured.files.iter().zip(expected) {
            assert_eq!(edit.changed.path, FilePath::Utf8((*path).into()));
            assert_eq!(edit.changed.kind, *kind);
            // A new file is reported as a whole, an edit as a piece.
            let coverage = match kind {
                ChangeKind::Added => EditCoverage::Patch,
                _ => EditCoverage::Fragment,
            };
            assert_eq!(edit.coverage, coverage);
            let hunks = shown(edit).hunks.unwrap();
            assert_eq!(
                hunks
                    .iter()
                    .map(|hunk| hunk.old_end - hunk.old_start)
                    .sum::<u32>(),
                *deleted
            );
            assert_eq!(
                hunks
                    .iter()
                    .map(|hunk| hunk.new_end - hunk.new_start)
                    .sum::<u32>(),
                *added
            );
        }
    }
}

#[test]
fn codex_app_server_file_change_keeps_the_deleted_rows() {
    let root = Path::new("/repo");
    let payload = json!({
        "hook_event_name": "PostToolUse", "tool_name": "fileChange",
        "tool_use_id": "file-change", "cwd": root,
        "tool_input": {"changes": [{"path": "deleted.ts", "diff": "@@ -1,2 +0,0 @@\n-a\n-b\n"}]}
    });
    let captured = capture(AgentProvider::Codex, root, &payload)
        .expect("Codex fileChange should supply its deleted file");
    let [edit] = captured.files.as_slice() else {
        panic!("one file should have been deleted");
    };
    assert_eq!(edit.changed.path, FilePath::Utf8("deleted.ts".into()));
    assert_eq!(edit.changed.kind, ChangeKind::Deleted);
    let fragment = shown(edit);
    assert_eq!(
        fragment.old,
        DiffSide::Text {
            text: "a\nb\n".into()
        }
    );
    let [hunk] = fragment.hunks.as_deref().unwrap() else {
        panic!("expected one deletion hunk");
    };
    assert_eq!(
        (hunk.old_end - hunk.old_start, hunk.new_end - hunk.new_start),
        (2, 0)
    );
}

#[test]
fn edit_fragments_keep_unchanged_context_and_writes_keep_unavailable_file_identity() {
    let root = Path::new("/repo");
    let write = json!({
        "type": "message.part.updated", "sessionID": "session", "directory": root,
        "part": {
            "type": "tool", "tool": "write", "sessionID": "session", "callID": "write",
            "state": {
                "status": "completed", "input": {"filePath": "unknown.ts", "content": "new contents"},
                "metadata": {"filepath": "/repo/unknown.ts", "exists": true}
            }
        },
    });
    let missing = capture(AgentProvider::OpenCode, root, &write).unwrap();
    let [old] = missing.files.as_slice() else {
        panic!("one missing-before-image file was reported");
    };
    assert_eq!(old.changed.path, FilePath::Utf8("unknown.ts".into()));
    assert_eq!(old.coverage, EditCoverage::Unavailable);
    assert!(old.patch.is_none());

    let native_patch =
        "*** Begin Patch\n*** Update File: exact.ts\n@@\n-old\n+new\n unchanged\n*** End Patch\n";
    let native = patch(root, root, native_patch).unwrap();
    let [exact] = native.as_slice() else {
        panic!("one exact native patch file was reported");
    };
    assert_eq!(exact.changed.path, FilePath::Utf8("exact.ts".into()));
    assert_eq!(exact.coverage, EditCoverage::Fragment);
    let fragment = shown(exact);
    assert_eq!(
        fragment.old,
        DiffSide::Text {
            text: "old\nunchanged\n".into()
        }
    );
    assert_eq!(
        fragment.new,
        DiffSide::Text {
            text: "new\nunchanged\n".into()
        }
    );
    let [hunk] = fragment.hunks.as_deref().unwrap() else {
        panic!("the unchanged line must remain context");
    };
    assert_eq!(
        (hunk.old_start, hunk.old_end, hunk.new_start, hunk.new_end),
        (0, 1, 0, 1)
    );
}

#[test]
fn codex_structured_edit_response_retains_before_after_and_unchanged_context() {
    let root = Path::new("/repo");
    let structured = json!({
        "hook_event_name": "PostToolUse", "tool_name": "apply_patch",
        "tool_use_id": "exact", "cwd": root, "tool_input": {},
        "tool_response": {"content": [{
            "type": "diff", "path": "exact.ts",
            "oldText": "old\nunchanged\n", "newText": "new\nunchanged\n"
        }]}
    });
    let captured = capture(AgentProvider::Codex, root, &structured)
        .expect("structured edit response must retain the reported before and after evidence");
    let [exact] = captured.files.as_slice() else {
        panic!("one file was reported by the structured edit response");
    };
    assert_eq!(exact.changed.path, FilePath::Utf8("exact.ts".into()));
    let fragment = shown(exact);
    assert_eq!(
        fragment.old,
        DiffSide::Text {
            text: "old\nunchanged\n".into()
        }
    );
    assert_eq!(
        fragment.new,
        DiffSide::Text {
            text: "new\nunchanged\n".into()
        }
    );
    let [hunk] = fragment.hunks.as_deref().unwrap() else {
        panic!("the unchanged line must remain context");
    };
    assert_eq!(
        (hunk.old_start, hunk.old_end, hunk.new_start, hunk.new_end),
        (0, 1, 0, 1)
    );
}
