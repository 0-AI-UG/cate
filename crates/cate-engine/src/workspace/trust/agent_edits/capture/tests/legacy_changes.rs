use super::*;

#[test]
fn legacy_fragment_lines_preserve_empty_rows_without_a_trailing_sentinel() {
    for (old, new, deleted, added) in [
        ("before\n", "after\n", 1, 1),
        ("before", "after", 1, 1),
        ("before\r\n", "after\r\n", 1, 1),
        ("\n", "", 1, 0),
    ] {
        let diff = fragment(old, new).unwrap();
        assert_eq!(diff.old, DiffSide::Text { text: old.into() });
        assert_eq!(diff.new, DiffSide::Text { text: new.into() });
        let hunks = diff.hunks.unwrap();
        let old_count: u32 = hunks.iter().map(|hunk| hunk.old_end - hunk.old_start).sum();
        let new_count: u32 = hunks.iter().map(|hunk| hunk.new_end - hunk.new_start).sum();
        assert_eq!(
            (old_count, new_count),
            (deleted, added),
            "{old:?} -> {new:?}"
        );
    }
}

#[test]
#[ignore = "gap: Review diffs omit unchanged blank rows from reported fragment totals"]
fn legacy_fragment_totals_include_surrounding_blank_rows() {
    for (old, new) in [("before\n\n", "after\n\n"), ("\nbefore\n", "\nafter\n")] {
        let hunks = fragment(old, new).unwrap().hunks.unwrap();
        let deleted: u32 = hunks.iter().map(|hunk| hunk.old_end - hunk.old_start).sum();
        let added: u32 = hunks.iter().map(|hunk| hunk.new_end - hunk.new_start).sum();
        assert_eq!((deleted, added), (2, 2), "{old:?} -> {new:?}");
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
    assert_eq!(
        updated.file.changed.path,
        FilePath::Utf8("nested/é.txt".into())
    );
    assert_eq!(
        updated.fragment.as_ref().unwrap().old,
        DiffSide::Text {
            text: "before context\nold\n".into()
        }
    );
    assert_eq!(
        updated.fragment.as_ref().unwrap().new,
        DiffSide::Text {
            text: "before context\nnew\n".into()
        }
    );
    assert_eq!(created.file.changed.kind, ChangeKind::Added);
    assert_eq!(
        created.file.changed.path,
        FilePath::Utf8("created.txt".into())
    );
    let created_diff = created.fragment.as_ref().unwrap();
    assert_eq!(
        created_diff.new,
        DiffSide::Text {
            text: "created\n".into()
        }
    );
    assert_eq!(deleted.file.changed.kind, ChangeKind::Deleted);
    assert_eq!(deleted.file.coverage, EditCoverage::Unavailable);
    assert!(deleted.fragment.is_none());
    assert_eq!(renamed.file.changed.kind, ChangeKind::Renamed);
    assert_eq!(
        renamed.file.changed.path,
        FilePath::Utf8("new name.txt".into())
    );
    assert_eq!(
        renamed.file.changed.previous_path,
        Some(FilePath::Utf8("old name.txt".into()))
    );
    let renamed_diff = renamed.fragment.as_ref().unwrap();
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
#[ignore = "gap: OpenCode omits unavailable whole-file writes from Review"]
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
        report.files[0].file.changed.path,
        FilePath::Utf8("target.txt".into())
    );
    assert_eq!(report.files[0].file.coverage, EditCoverage::Unavailable);
    assert!(report.files[0].fragment.is_none());
}
