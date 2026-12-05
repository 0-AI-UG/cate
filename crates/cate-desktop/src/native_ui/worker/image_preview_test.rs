use super::{lifecycle_test::fixture_device, *};
use crate::native_ui::files_session::FilesScreen;
use crate::native_ui::{browser_tabs::web_url, files::FilesAction};
use cate_model::{BrowserPanelState, DockId, Operation, Panel, PlacementTarget, WindowId};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};

#[path = "phase2_editor_image_session.rs"]
mod phase2_editor_image_session;

#[tokio::test]
async fn workspace_webp_preview_and_markdown_links_use_admitted_files() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let raster = "plot.WeBp";
        let note = "notes.md";
        let mut encoded = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut encoded)
            .encode(&[157, 209, 48, 255].repeat(48), 8, 6, image::ExtendedColorType::Rgba8)
            .unwrap();
        fs::write(project.join(raster), encoded).unwrap();
        let target = "guide é.txt";
        let target_text = "Exact admitted Markdown link destination\n";
        let web = "http://127.1:43177/preview?q=1#details";
        let markdown = format!(
            "# Fixture\n\n![Plot]({raster})\n\n[Guide](guide%20%C3%A9.txt#setup)\n\n[Preview]({web})\n"
        );
        fs::write(project.join(note), &markdown).unwrap();
        fs::write(project.join(target), target_text).unwrap();

        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input: watch::channel(None).1,
            drafts,
            editor_generation: 0,
            ssh_launcher: PathBuf::from("/usr/bin/ssh"),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            let folder = DesktopWorkspace::Local(project.clone());
            let image_path = FilePath::UnixBytes(raster.as_bytes().to_vec());
            let note_path = FilePath::UnixBytes(note.as_bytes().to_vec());
            let original_pixels = [48, 209, 157, 255].repeat(48);
            let listed = |snapshot: &Snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Browse(files))
                    if files.page.as_ref().is_some_and(|page| !files.listing_pending
                        && [&image_path, &note_path].into_iter().all(|path|
                            page.entries.iter().any(|entry| path == &entry.name)))
            );
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = snapshots.wait_for(|snapshot| {
                matches!(snapshot.screen, Screen::Trust { .. })
            }).await.unwrap().screen.clone() else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                Screen::Workspace { folder: opened, document: Some(_), .. } if opened == &folder
            )).await.unwrap();

            let files_panel = files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
        let files = |intent| Request::CanvasFiles { folder: folder.clone(), panel: files_panel.clone(), intent };
            tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(listed))
                .await.expect("Files lists the WebP and Markdown entries").unwrap();
            requests.send(files(FilesIntent::Action(FilesAction::OpenFile(image_path.clone())))).await.unwrap();
            let original_image = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Image(image))
                    if image.path == image_path && image.raster().is_some_and(|image|
                        image.frame_count() == 1 && image.as_bytes(0) == Some(original_pixels.as_slice()))
            ))).await.expect("Files shows the exact admitted WebP pixels").unwrap().screen.clone();

            let mut replacement = Vec::new();
            image::codecs::webp::WebPEncoder::new_lossless(&mut replacement)
                .encode(&[240, 32, 96, 255].repeat(48), 8, 6, image::ExtendedColorType::Rgba8)
                .unwrap();
            fs::write(project.join("replacement.webp"), &replacement).unwrap();
            fs::rename(project.join("replacement.webp"), project.join(raster)).unwrap();
            let expected = [96, 32, 240, 255].repeat(48);
            tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Image(image))
                    if image.path == image_path && image.raster().is_some_and(|image|
                        image.frame_count() == 1 && image.as_bytes(0) == Some(expected.as_slice()))
            ))).await.expect("replacing the file refreshes the open image with exact new pixels").unwrap();
            let Some(FilesScreen::Image(original_image)) = files_panel_test::shown_files(&original_image)
                else { unreachable!() };
            assert_eq!(original_image.raster().unwrap().as_bytes(0), Some(original_pixels.as_slice()));

            requests.send(files(FilesIntent::Browse)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(listed))
                .await.expect("Files relists the entries after leaving WebP preview").unwrap();
            requests.send(files(FilesIntent::Action(FilesAction::OpenFile(note_path.clone())))).await.unwrap();
            let generation = {
                let shown = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(_, editor))
                        if editor.text.as_deref() == Some(markdown.as_str())
                ))).await.expect("editor opens the admitted saved Markdown").unwrap();
                let Some(FilesScreen::Editor(generation, _)) = files_panel_test::shown_files(&shown.screen) else { unreachable!() };
                *generation
            };
            let observed = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(current, editor))
                    if *current == generation && editor.preview_visible
                        && editor.preview_scope.is_some()
                        && editor.markdown_images.get(raster).is_some_and(|image|
                            image.frame_count() == 1 && image.as_bytes(0) == Some(expected.as_slice()))
            ))).await.expect("the default Markdown preview resolves the same admitted WebP pixels").unwrap().screen.clone();
            let Some(FilesScreen::Editor(_, observed)) = files_panel_test::shown_files(&observed)
                else { unreachable!() };
            let scope = observed.preview_scope.as_ref().unwrap();
            let text = observed.text.as_ref().unwrap();
            for (clicked_text, href) in [
                (Arc::from(text.as_ref()), raster),
                (Arc::clone(text), "guide%20%C3%A9.txt#setup"),
            ] {
                requests.send(files(FilesIntent::Editor(generation, EditorAction::OpenMarkdownLink {
                    scope: Arc::clone(scope),
                    text: clicked_text,
                    href: href.into(),
                }))).await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(current, editor))
                    if *current != generation && editor.text.as_deref() == Some(target_text)
            ))).await.expect("the stale click leaves the preview available for its current link").unwrap();

            requests.send(files(FilesIntent::Browse)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(listed))
                .await.expect("Files returns to the Markdown source listing").unwrap();
            requests.send(files(FilesIntent::Action(FilesAction::OpenFile(note_path)))).await.unwrap();
            let editor = {
                let shown = snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(current, state))
                        if *current != generation && state.text.as_deref() == Some(markdown.as_str())
                )).await.unwrap();
                let Some(FilesScreen::Editor(id, _)) = files_panel_test::shown_files(&shown.screen) else { unreachable!() };
                *id
            };
            let (epoch, scope, text, target) = {
                let shown = snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                    Screen::Workspace { document: Some(document), .. } if document.layout.is_some()
                ) && matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(current, state))
                        if *current == editor && state.preview_visible && state.preview_scope.is_some()
                )).await.unwrap();
                let Screen::Workspace { document: Some(document), .. } = &shown.screen else { unreachable!() };
                let Some(FilesScreen::Editor(_, state)) = files_panel_test::shown_files(&shown.screen)
                    else { unreachable!() };
                (
                    document.layout.as_ref().unwrap().epoch.clone(),
                    state.preview_scope.as_ref().unwrap().clone(),
                    state.text.as_ref().unwrap().clone(),
                    files_panel_test::main_window_target(&document.document, "markdown-browser-stack"),
                )
            };
            let address = web_url(web).unwrap();
            assert_eq!(address.as_str(), "http://127.0.0.1:43177/preview?q=1#details");
            let panel = PanelId::new("markdown-browser").unwrap();
            let create_browser = |id: PanelId, url: &str| Operation::CreatePanel {
                id,
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("url".into(), serde_json::Value::String(url.into()))].into(),
                },
                target: target.clone(),
            };
            for (source_text, id, target) in [
                (Arc::from(text.as_ref()), PanelId::new("stale-markdown-browser").unwrap(), address.as_str()),
                (Arc::clone(&text), PanelId::new("mismatched-markdown-browser").unwrap(), "https://wrong.example/"),
                (Arc::clone(&text), panel.clone(), address.as_str()),
            ] {
                requests.send(Request::BrowserPanel {
                    folder: folder.clone(),
                    epoch: epoch.clone(),
                    operation: Box::new(create_browser(id, target)),
                    source: Some(BrowserPageSource::Markdown {
                        editor,
                        link: MarkdownWebLink { scope: Arc::clone(&scope), text: source_text, address: address.clone() },
                    }),
                    focus: None,
                }).await.unwrap();
            }
            let opened = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), .. } if doc.document.panels.contains_key(&panel)
            ) && matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(current, _)) if *current == editor
            ))).await.expect("the current loopback link opens a Browser beside the Files panel").unwrap().screen.clone();
            let Screen::Workspace { document: Some(document), .. } = opened else { unreachable!() };
            assert_eq!(document.document.panels.len(), 2);
            let browser = BrowserPanelState::from_panel(&document.document.panels[&panel]).unwrap();
            assert_eq!(browser.tabs[0].url, address.as_str());
            assert_eq!(fs::read(project.join(raster)).unwrap(), replacement);
            assert_eq!(fs::read_to_string(project.join(note)).unwrap(), markdown);
            shutdown.send_replace(true);
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        actions.await.unwrap();
        drop(device.finish_exit().await.unwrap());
    })).await.expect("the admitted WebP preview fixture deadline");
}

#[tokio::test]
async fn a_live_workspace_search_match_opens_the_exact_source_and_reveals_its_line() {
    run_live_search_result(None).await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchDropTarget {
    Canvas,
    Dock,
}

#[tokio::test]
#[ignore = "gap: search-drop-editor-with-source-open"]
async fn a_live_search_file_dropped_on_canvas_mounts_a_floating_editor() {
    run_live_search_result(Some(SearchDropTarget::Canvas)).await;
}

#[tokio::test]
#[ignore = "gap: search-drop-editor-with-source-open"]
async fn a_live_search_file_dropped_on_dock_mounts_an_editor_tab() {
    run_live_search_result(Some(SearchDropTarget::Dock)).await;
}

async fn run_live_search_result(drop_target: Option<SearchDropTarget>) {
    use cate_protocol::file_rpc::search::{Search, SearchMode};

    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("search-project");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let filename = "search-registration.ts";
        let expected_line = 42;
        let text = format!("{}export function registerSearchHandlers() {{}}\n", "// filler\n".repeat(41));
        fs::write(project.join(filename), &text).unwrap();
        fs::write(project.join("unrelated.ts"), "export const key = 0;\n").unwrap();

        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input: watch::channel(None).1,
            drafts,
            editor_generation: 0,
            ssh_launcher: "/usr/bin/ssh".into(),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = async {
            let folder = DesktopWorkspace::Local(project.clone());
            requests.send(Request::Open(project)).await.unwrap();
            let state = snapshots
                .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                .await
                .unwrap()
                .screen
                .clone();
            let Screen::Trust { request, .. } = state else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace {
                folder: opened, document: Some(_), ..
            } if opened == &folder)).await.unwrap();

            let files_panel = files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
        let files = |intent| Request::CanvasFiles { folder: folder.clone(), panel: files_panel.clone(), intent };
            snapshots.wait_for(|state| matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(browse)) if browse.content_search_allowed && !browse.listing_pending)).await.unwrap();
            requests.send(files(FilesIntent::Action(FilesAction::Search(Search {
                query: "registerSearchHandlers".into(),
                mode: SearchMode::Content,
                case_sensitive: true,
                max_matches: 10,
                scope: None,
                excludes: Vec::new(),
                respect_ignore: true,
                is_regex: false,
                whole_word: false,
                includes: Vec::new(),
            })))).await.unwrap();
            let search = {
                let found = snapshots.wait_for(|state| matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(browse)) if browse.search.as_ref().is_some_and(|search| !search.pending && search.id.is_some())))
                    .await.unwrap();
                let Some(FilesScreen::Browse(browse)) = files_panel_test::shown_files(&found.screen) else { unreachable!() };
                let result = browse.search.as_ref().unwrap();
                assert!(result.error.is_none());
                let [only] = result.matches.as_slice() else { panic!("expected exactly one search match") };
                assert_eq!(only.path, FilePath::UnixBytes(filename.as_bytes().to_vec()));
                assert_eq!(only.content.as_ref().unwrap().line, expected_line);
                (result.id.unwrap(), only.path.clone())
            };

            let mounted = if let Some(target) = drop_target {
                drop_search_file_into_layout(&requests, &mut snapshots, &folder, &files_panel, search, target, &text).await
            } else {
                requests.send(files(FilesIntent::Action(FilesAction::OpenSearchMatch { search: search.0, index: 0 }))).await.unwrap();
                let opened = snapshots.wait_for(|state| matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(_, editor)) if editor.text.is_some())).await.unwrap();
                let Some(FilesScreen::Editor(_, editor)) = files_panel_test::shown_files(&opened.screen) else { unreachable!() };
                assert_eq!(editor.title, filename);
                assert_eq!(editor.text.as_deref(), Some(text.as_str()));
                assert_eq!(editor.line, Some(expected_line));
                println!("The live search opened {filename} with exact bytes and revealed line {expected_line}");
                true
            };

            requests.send(Request::AskRuntimeStop(folder.clone())).await.unwrap();
            let request = {
                let shown = snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace {
                    runtime_stop: Some(control), ..
                } if matches!(**control, RuntimeStopControl::Confirm { .. }))).await.unwrap();
                let Screen::Workspace { runtime_stop: Some(control), .. } = &shown.screen else { unreachable!() };
                let RuntimeStopControl::Confirm { request, .. } = **control else { unreachable!() };
                request
            };
            requests.send(Request::AnswerRuntimeStop {
                folder: folder.clone(),
                request,
                approved: true,
            }).await.unwrap();
            snapshots.wait_for(|state| matches!(&state.screen, Screen::RuntimeStopped {
                folder: stopped, ..
            } if stopped == &folder)).await.unwrap();
            shutdown.send_replace(true);
            mounted
        };

        let (result, mounted) = tokio::join!(Box::pin(owner.drive(device.workspaces())), Box::pin(actions));
        result.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            let status = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        return status;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("confirmed fixture runtime did not exit");
            assert!(status.success());
        }
        assert!(mounted, "the new Editor panel did not show its file while the live Search stayed open");
    })).await.expect("isolated Search result activation exceeded its fixture deadline");
}

async fn drop_search_file_into_layout(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    search_panel: &PanelId,
    (search, path): (cate_client::WorkspaceSearchId, FilePath),
    location: SearchDropTarget,
    contents: &str,
) -> bool {
    use cate_model::{CanvasId, Dock, NodeId, Placement, Rect};

    let main = WindowId::main();
    let (epoch, root_stack, tab_index, dock_target) = {
        let state = snapshots.borrow();
        let Screen::Workspace {
            document: Some(document),
            ..
        } = &state.screen
        else {
            unreachable!()
        };
        let epoch = document.layout.as_ref().unwrap().epoch.clone();
        let (stack, index, target) = match &document.document.windows[&main].dock {
            None => {
                let stack = DockId::new("search-fixture-main").unwrap();
                (
                    stack.clone(),
                    0,
                    PlacementTarget::Window {
                        window: main.clone(),
                        stack,
                    },
                )
            }
            Some(Dock::Stack { id, panels }) => (
                id.clone(),
                panels.len(),
                PlacementTarget::Tab {
                    stack: id.clone(),
                    index: panels.len(),
                },
            ),
            Some(Dock::Split { .. }) => {
                panic!("the private Search fixture should start with an unsplit dock")
            }
        };
        (epoch, stack, index, target)
    };
    let canvas = CanvasId::new("search-fixture-canvas").unwrap();
    let editor_stack = DockId::new("search-fixture-editor-stack").unwrap();
    let node = NodeId::new("search-fixture-editor-node").unwrap();
    let rect = Rect {
        x: 80.0,
        y: 120.0,
        width: 640.0,
        height: 480.0,
    };
    requests
        .send(Request::DockLayout {
            folder: folder.clone(),
            epoch: epoch.clone(),
            operation: Box::new(Operation::CreatePanel {
                id: PanelId::new("search-fixture-canvas-owner").unwrap(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Search Canvas fixture".into(),
                    canvas: Some(canvas.clone()),
                    worktree: None,
                    fields: Default::default(),
                },
                target: dock_target,
            }),
        })
        .await
        .unwrap();
    snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace { document: Some(doc), .. }
        if doc.document.canvases.contains_key(&canvas) && doc.layout.as_ref().is_some_and(|layout| !layout.settling)))
        .await.unwrap();
    let (target, placement) = match location {
        SearchDropTarget::Canvas => (
            PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: node.clone(),
                stack: editor_stack.clone(),
                rect,
            },
            Placement::Canvas {
                canvas: canvas.clone(),
                node: node.clone(),
                stack: editor_stack,
                index: 0,
            },
        ),
        SearchDropTarget::Dock => (
            PlacementTarget::Tab {
                stack: root_stack.clone(),
                index: tab_index + 1,
            },
            Placement::Window {
                window: main,
                stack: root_stack,
                index: tab_index + 1,
            },
        ),
    };

    // The Search button currently dispatches only OpenSearchMatch. Send its
    // exact result to the production drop destination at the worker boundary.
    let panel = PanelId::new("search-fixture-editor").unwrap();
    requests
        .send(Request::OpenCanvasFile {
            folder: folder.clone(),
            epoch,
            line: None,
            operation: Box::new(Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Editor,
                    title: "Search file".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("filePath".into(), serde_json::to_value(&path).unwrap())].into(),
                },
                target,
            }),
        })
        .await
        .unwrap();
    {
        let observed = snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace { document: Some(doc), .. }
            if doc.document.panels.get(&panel).and_then(Panel::editor_file_path).as_ref() == Some(&path)))
            .await.unwrap();
        let Screen::Workspace {
            document: Some(doc),
            ..
        } = &observed.screen
        else {
            unreachable!()
        };
        assert_eq!(doc.document.placements().unwrap()[&panel], placement);
        match location {
            SearchDropTarget::Canvas => {
                assert_eq!(doc.document.canvases[&canvas].nodes[&node].rect, rect)
            }
            SearchDropTarget::Dock => assert!(
                doc.document
                    .canvases
                    .values()
                    .all(|canvas| !canvas.nodes.contains_key(&node))
            ),
        }
        assert!(
            matches!(files_panel_test::panel_files(&observed.screen, search_panel), Some(FilesScreen::Browse(browse))
            if browse.search.as_ref().and_then(|current| current.id) == Some(search))
        );
    }
    // The new panel opens its own Editor while the Search stays in its panel.
    let mounted = tokio::time::timeout(Duration::from_secs(2), async {
        snapshots.wait_for(|state| matches!(files_panel_test::panel_files(&state.screen, &panel),
            Some(FilesScreen::Editor(_, editor)) if editor.text.as_deref() == Some(contents)
        ) && matches!(files_panel_test::panel_files(&state.screen, search_panel), Some(FilesScreen::Browse(browse))
            if browse.search.as_ref().and_then(|current| current.id) == Some(search)
        )).await.unwrap();
    }).await;
    match mounted {
        Ok(()) => true,
        Err(_) => {
            let state = snapshots.borrow();
            let Screen::Workspace {
                document: Some(doc),
                ..
            } = &state.screen
            else {
                panic!("workspace left during placement")
            };
            assert_eq!(doc.document.placements().unwrap()[&panel], placement);
            println!(
                "{location:?}: native Editor record {placement:?} retained the exact search path, but its panel did not show the file beside the Search"
            );
            false
        }
    }
}
