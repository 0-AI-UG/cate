use super::{Search, Workspace, advance, file};
use crate::native_ui::{
    files::{FilesAction, search_snippet_text},
    files_session::FilesScreen,
};
use cate_client::WorkspaceSearchFailure;
use cate_protocol::file_rpc::{
    FileEntryKind, FilePath,
    search::{ContentMatch, SearchMode},
};

fn search(query: &str, mode: SearchMode) -> FilesAction {
    FilesAction::Search(Search {
        query: query.into(),
        mode,
        case_sensitive: true,
        max_matches: 8,
        scope: None,
        excludes: Vec::new(),
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    })
}

async fn displayed_match(line: &str, query: &str) -> ContentMatch {
    let workspace = Workspace::start(&[("match.txt", line.as_bytes())]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        search(query, SearchMode::Content),
        &mut generation,
    );
    let shown = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    workspace.stop(client).await;
    let results = shown.search.as_ref().unwrap();
    assert_eq!(results.error, None);
    assert_eq!(results.matches.len(), 1);
    let content = results.matches[0].content.clone().unwrap();
    assert_eq!(content.line, 1);
    content
}

#[tokio::test]
async fn indented_content_snippet_uses_text_without_leading_whitespace() {
    let content = displayed_match("    const x = 1", "x").await;
    assert_eq!(content.match_start..content.match_end, 10..11);
    let shown = search_snippet_text(&content);
    assert_eq!(
        &*shown, "const x = 1",
        "the Files search row still renders the runtime's leading spaces"
    );
    assert_eq!(shown.get(6..7), Some("x"));
}

#[tokio::test]
async fn content_snippet_with_no_leading_whitespace_keeps_its_text_and_match() {
    let content = displayed_match("foo", "foo").await;
    let shown = search_snippet_text(&content);
    assert_eq!(&*shown, "foo");
    assert_eq!(content.match_start..content.match_end, 0..3);
    assert_eq!(shown.get(0..3), Some("foo"));
}

#[tokio::test]
async fn content_snippet_keeps_a_far_right_match_before_layout_clipping() {
    let text = format!("{}MATCH{}", "x".repeat(40), "y".repeat(10));
    let content = displayed_match(&text, "MATCH").await;
    let shown = search_snippet_text(&content);
    assert_eq!(&*shown, text);
    assert_eq!(content.match_start..content.match_end, 40..45);
    assert_eq!(shown.get(40..45), Some("MATCH"));
}

#[tokio::test]
async fn reopening_the_same_files_session_keeps_search_until_the_folder_changes() {
    let workspace =
        Workspace::start(&[("match.txt", b"match"), ("other/file.txt", b"other")]).await;
    let (mut client, mut files) = workspace.open(false).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        search("other", SearchMode::Path),
        &mut generation,
    );
    let shown = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let captured = shown.search.as_ref().unwrap();
    let other = FilePath::UnixBytes(b"other".to_vec());
    let row = captured
        .matches
        .iter()
        .position(|row| row.kind == FileEntryKind::Directory && row.path == other)
        .expect("the search must find the destination folder");

    files.open(&mut client);
    assert!(matches!(files.screen(), FilesScreen::Browse(view)
        if view.search.as_ref() == Some(captured)));
    let (mut second_client, second_files) = workspace.open_as("other-files-surface", false).await;
    assert!(matches!(second_files.screen(), FilesScreen::Browse(view)
        if view.directory == file(".") && view.search.is_none()));
    second_client.stop();
    files.browse_action(
        &mut client,
        FilesAction::OpenSearchMatch {
            search: captured.id.unwrap(),
            index: row,
        },
        &mut generation,
    );
    let folder = advance(&mut files, &mut client, |view| {
        view.directory == other && view.page.is_some() && !view.listing_pending
    })
    .await;
    workspace.stop(client).await;
    assert!(
        folder.search.is_none(),
        "a folder change must retire the previous query"
    );
}

#[tokio::test]
async fn closing_one_files_session_cancels_only_its_search_and_forgets_its_results() {
    let workspace = Workspace::start(&[("first.txt", b"first"), ("second.txt", b"second")]).await;
    let (mut first_client, mut first) = workspace.open(false).await;
    let (mut second_client, mut second) = workspace.open_as("other-files-surface", false).await;
    let mut generation = 0;
    first.browse_action(
        &mut first_client,
        search("first", SearchMode::Path),
        &mut generation,
    );
    second.browse_action(
        &mut second_client,
        search("second", SearchMode::Path),
        &mut generation,
    );
    let FilesScreen::Browse(first_before) = first.screen() else {
        panic!("the first Files session should be browsing");
    };
    let first_search = first_before
        .search
        .as_ref()
        .expect("first search should start");
    assert!(first_search.pending);
    let first_id = first_search.id.unwrap();
    let FilesScreen::Browse(before) = second.screen() else {
        panic!("the second Files session should be browsing");
    };
    let second_search = before.search.as_ref().expect("second search should start");
    assert!(second_search.pending);
    let second_id = second_search.id.unwrap();

    assert!(first.close(&mut first_client));
    assert!(matches!(first.screen(), FilesScreen::Closed));
    let cancelled = first_client
        .take_workspace_search_update(first.view())
        .expect("closing Files should cancel its pending request");
    assert_eq!(cancelled.search, first_id);
    assert!(matches!(
        cancelled.result,
        Err(WorkspaceSearchFailure::Cancelled)
    ));
    first.open(&mut first_client);
    assert!(matches!(first.screen(), FilesScreen::Browse(view) if view.search.is_none()));

    let completed = advance(&mut second, &mut second_client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    first_client.stop();
    workspace.stop(second_client).await;
    let current = completed.search.as_ref().unwrap();
    assert_eq!(current.id, Some(second_id));
    assert_eq!(current.error, None);
    assert_eq!(current.matches.len(), 1);
    assert_eq!(
        current.matches[0].path,
        FilePath::UnixBytes(b"second.txt".to_vec())
    );
}

#[tokio::test]
async fn closing_then_reopening_files_restores_its_search_at_the_same_workspace_root() {
    use cate_desktop::DesktopWorkspace;

    let workspace = Workspace::start(&[
        (".match.txt", b"Needle7"),
        ("lowercase.txt", b"needle7"),
        ("embedded.txt", b"Needle7Suffix"),
        ("excluded.txt", b"Needle7"),
        ("wrong-extension.md", b"Needle7"),
    ])
    .await;
    let (mut client, mut files) = workspace.open(true).await;
    let folder = DesktopWorkspace::Local(workspace.paths.workspace().to_owned());
    files.show_root(&folder);
    let request = Search {
        query: "Needle[0-9]".into(),
        mode: SearchMode::Content,
        case_sensitive: true,
        max_matches: 8,
        scope: None,
        excludes: vec!["excluded.txt".into()],
        respect_ignore: false,
        is_regex: true,
        whole_word: true,
        includes: vec!["*.txt".into()],
    };
    files.browse_action(&mut client, FilesAction::Search(request.clone()), &mut 0);
    let completed = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let original = completed.search.as_ref().unwrap();
    assert_eq!(original.error, None);
    assert_eq!(original.mode, SearchMode::Content);
    assert_eq!(original.matches.len(), 1);
    assert_eq!(
        original.matches[0].path,
        FilePath::UnixBytes(b".match.txt".to_vec())
    );
    let saved = (completed.root_path.clone().unwrap(), request);
    assert_eq!(files.saved_search.as_ref(), Some(&saved));

    assert!(files.close(&mut client));
    assert!(matches!(files.screen(), FilesScreen::Closed));
    files.open(&mut client);
    files.show_root(&folder);
    let reopened = advance(&mut files, &mut client, |view| {
        view.page.is_some()
            && !view.listing_pending
            && view.search.as_ref().is_none_or(|search| !search.pending)
    })
    .await;
    let restored = reopened.search.as_ref().expect("restore the root search");
    assert_eq!(restored.query, original.query);
    assert_eq!(restored.mode, original.mode);
    assert_eq!(restored.error, None);
    assert_eq!(restored.matches, original.matches);
    assert_eq!(files.saved_search.as_ref(), Some(&saved));
    assert_eq!(completed.root_path, reopened.root_path);
    assert_eq!(reopened.directory, file("."));
    assert!(files.close(&mut client));
    workspace.stop(client).await;

    let another = Workspace::start(&[("other.txt", b"Needle7")]).await;
    let (mut another_client, _) = another.open(true).await;
    files.reconcile(&mut another_client);
    files.open(&mut another_client);
    files.show_root(&DesktopWorkspace::Local(
        another.paths.workspace().to_owned(),
    ));
    let other = advance(&mut files, &mut another_client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;
    assert_ne!(other.root_path, reopened.root_path);
    assert!(other.search.is_none());
    another.stop(another_client).await;
}

#[tokio::test]
async fn files_search_replaces_its_case_option_without_changing_directory_state() {
    let workspace =
        Workspace::start(&[("Needle.txt", b"first"), ("needle-other.txt", b"second")]).await;
    let (mut client, mut files) = workspace.open(false).await;
    files.show_root(&cate_desktop::DesktopWorkspace::Local(
        workspace.paths.workspace().to_owned(),
    ));
    let original = advance(&mut files, &mut client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;
    let mut generation = 0;
    let mut observed_id = None;
    for (case_sensitive, count) in [(false, 2), (true, 1)] {
        let request = Search {
            query: "Needle".into(),
            mode: SearchMode::Path,
            case_sensitive,
            max_matches: 8,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        };
        files.browse_action(
            &mut client,
            FilesAction::Search(request.clone()),
            &mut generation,
        );
        let saved = (original.root_path.clone().unwrap(), request);
        assert_eq!(files.saved_search.as_ref(), Some(&saved));
        let FilesScreen::Browse(pending) = files.screen() else {
            panic!("a new query or case option must keep the Files view open");
        };
        let started = pending.search.as_ref().unwrap();
        assert!(started.pending && started.matches.is_empty());
        assert!(started.id.is_some());
        assert_ne!(started.id, observed_id);
        observed_id = started.id;

        let complete = advance(&mut files, &mut client, |view| {
            view.search.as_ref().is_some_and(|search| !search.pending)
        })
        .await;
        let result = complete.search.as_ref().unwrap();
        assert_eq!(result.id, observed_id);
        assert_eq!(result.mode, SearchMode::Path);
        assert_eq!(result.error, None);
        assert_eq!(result.matches.len(), count);
        assert!(
            result
                .matches
                .iter()
                .any(|entry| { entry.path == FilePath::UnixBytes(b"Needle.txt".to_vec()) })
        );
        assert_eq!(complete.directory, original.directory);
        assert_eq!(complete.page, original.page);
        assert_eq!(files.saved_search.as_ref(), Some(&saved));
    }
    assert_eq!(generation, 0, "search delivery does not allocate an editor");
    workspace.stop(client).await;
}

#[tokio::test]
async fn the_native_files_match_action_opens_the_workspace_file_at_line_three_column_one() {
    let source = b"\n\nx\n";
    let workspace = Workspace::start(&[("index.ts", source)]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        search("x", SearchMode::Content),
        &mut generation,
    );
    let shown = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let results = shown.search.as_ref().unwrap();
    let [matched] = results.matches.as_slice() else {
        panic!("one match must be admitted by the workspace");
    };
    assert_eq!(matched.path, FilePath::UnixBytes(b"index.ts".to_vec()));
    let content = matched.content.as_ref().unwrap();
    assert_eq!(content.line, 3);
    assert_eq!(u32::from(content.match_start) + content.snippet_start, 0);

    files.browse_action(
        &mut client,
        FilesAction::OpenSearchMatch {
            search: results.id.unwrap(),
            index: 0,
        },
        &mut generation,
    );
    let (id, editor) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            if let FilesScreen::Editor(id, editor) = files.screen()
                && editor.text.is_some()
            {
                break (id, editor);
            }
            client.step().await.unwrap();
            files.reconcile(&mut client);
        }
    })
    .await
    .expect("the native editor must load the matched workspace file");
    assert_eq!(id, 1);
    assert_eq!(editor.title, "index.ts");
    assert_eq!(editor.text.as_deref(), Some("\n\nx\n"));
    let cursor = editor
        .initial_file_cursor()
        .expect("the match has a cursor");
    assert_eq!((cursor.line, cursor.character), (2, 0));
    workspace.stop(client).await;
}

#[tokio::test]
async fn a_copied_workspace_search_match_opens_the_new_file_at_its_original_line() {
    use crate::native_ui::files_session::OpenSource;
    use cate_protocol::file_rpc::CreateEntryRequest;
    use std::{fs, time::Duration};

    let bytes = b"x\ny\n";
    let source = Workspace::start(&[("a.ts", bytes)]).await;
    let destination = Workspace::start(&[]).await;
    let (mut original, mut matches) = source.open(true).await;
    let (mut copied, mut destination_files) = destination.open(true).await;
    let mut generation = 0;
    matches.browse_action(
        &mut original,
        search("y", SearchMode::Content),
        &mut generation,
    );
    let shown = advance(&mut matches, &mut original, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let results = &shown.search.as_ref().unwrap().matches;
    let [matched] = results.as_slice() else {
        panic!("one match must be admitted by the source workspace");
    };
    let position = matched.content.as_ref().unwrap();
    assert_eq!(position.line, 2);
    assert_eq!(u32::from(position.match_start) + position.snippet_start, 0);
    let captured = original
        .capture_workspace_file(matched.path.clone())
        .await
        .unwrap();
    let localized = copied
        .import_workspace_file(
            CreateEntryRequest {
                parent: file(".cate/tmp"),
                name: file("a.ts"),
            },
            captured,
            None,
        )
        .await
        .unwrap();
    assert_eq!(localized, file(".cate/tmp/a.ts"));
    destination_files.open_file(
        &mut copied,
        localized,
        Some(position.line),
        OpenSource::Workspace(None),
        &mut generation,
    );
    let editor = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let FilesScreen::Editor(_, editor) = destination_files.screen()
                && editor.text.is_some()
            {
                return editor;
            }
            copied.step().await.unwrap();
            destination_files.reconcile(&mut copied);
        }
    })
    .await
    .expect("destination editor must open the localized copy");
    assert_eq!(editor.text.as_deref(), Some("x\ny\n"));
    let cursor = editor.initial_file_cursor().expect("localized search line");
    assert_eq!((cursor.line, cursor.character), (1, 0));
    assert_eq!(
        fs::read(source.paths.workspace().join("a.ts")).unwrap(),
        bytes
    );
    assert_eq!(
        fs::read(destination.paths.workspace().join(".cate/tmp/a.ts")).unwrap(),
        bytes
    );
    source.stop(original).await;
    destination.stop(copied).await;
}
