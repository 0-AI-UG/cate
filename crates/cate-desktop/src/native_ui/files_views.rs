//! The views of the shown workspace's canvas Files panels: each panel's
//! tree, Editor, image or PDF, made from its own session's screen.

use super::{
    WorkspacesView,
    editor::{EditorAction, EditorPane},
    files::FilesPane,
    files_session::{FilesPanelScreen, FilesScreen},
    image_viewer::ImageViewer,
    pdf_viewer,
    worker::{EditorDraft, FilesIntent, Request, Screen},
};
use cate_desktop::DesktopWorkspace;
use cate_model::PanelId;
use gpui_kit::{AnyView, App, AppContext, Context, Entity};
use std::{collections::BTreeMap, sync::Arc};

pub(super) enum FilesBody {
    Editor(u64, Entity<EditorPane>),
    Image(Entity<ImageViewer>),
    Pdf(u64, Entity<pdf_viewer::PdfViewer>),
}

impl FilesBody {
    fn view(&self) -> AnyView {
        match self {
            Self::Editor(_, pane) => AnyView::from(pane.clone()),
            Self::Image(pane) => AnyView::from(pane.clone()),
            Self::Pdf(_, pane) => AnyView::from(pane.clone()),
        }
    }
}

/// The shown workspace's Files panel views.
#[derive(Default)]
pub(super) struct FilesViews {
    folder: Option<DesktopWorkspace>,
    bodies: BTreeMap<PanelId, FilesBody>,
    sidebars: BTreeMap<PanelId, Entity<FilesPane>>,
}

impl FilesViews {
    /// The workspace's PDF preview and the panel showing it.
    pub fn pdf(&self) -> Option<(&DesktopWorkspace, &PanelId, &Entity<pdf_viewer::PdfViewer>)> {
        let folder = self.folder.as_ref()?;
        self.bodies.iter().find_map(|(panel, body)| match body {
            FilesBody::Pdf(_, pane) => Some((folder, panel, pane)),
            _ => None,
        })
    }

    fn shows_editor(&self, folder: &DesktopWorkspace, editor: u64) -> bool {
        self.folder.as_ref() == Some(folder)
            && self
                .bodies
                .values()
                .any(|body| matches!(body, FilesBody::Editor(id, _) if *id == editor))
    }
}

impl WorkspacesView {
    pub(super) fn sync_files(&mut self, cx: &mut Context<Self>) {
        let Screen::Workspace { folder, files, .. } = &self.snapshot.screen else {
            for (_, body) in std::mem::take(&mut self.files.bodies) {
                self.retire_files_body(body, cx);
            }
            self.files.sidebars.clear();
            self.files.folder = None;
            return;
        };
        let (folder, screens) = (folder.clone(), Arc::clone(files));
        if self.files.folder.as_ref() != Some(&folder) {
            for (_, body) in std::mem::take(&mut self.files.bodies) {
                self.retire_files_body(body, cx);
            }
            self.files.sidebars.clear();
            self.files.folder = Some(folder.clone());
        }
        self.files
            .sidebars
            .retain(|panel, _| screens.contains_key(panel));
        let gone: Vec<PanelId> = self
            .files
            .bodies
            .keys()
            .filter(|panel| !screens.contains_key(*panel))
            .cloned()
            .collect();
        for panel in gone {
            if let Some(body) = self.files.bodies.remove(&panel) {
                self.retire_files_body(body, cx);
            }
        }
        for (panel, screen) in screens.iter() {
            self.sync_files_sidebar(&folder, panel, screen, cx);
            self.sync_files_panel(&folder, panel, &screen.content, cx);
        }
    }

    fn sync_files_sidebar(
        &mut self,
        folder: &DesktopWorkspace,
        panel: &PanelId,
        screen: &FilesPanelScreen,
        cx: &mut Context<Self>,
    ) {
        let snapshot = match &screen.content {
            FilesScreen::Browse(snapshot) => Some(snapshot),
            _ => screen.sidebar.as_ref(),
        };
        let Some(snapshot) = snapshot else {
            self.files.sidebars.remove(panel);
            return;
        };
        let has_file = !matches!(screen.content, FilesScreen::Browse(_));
        let empty_draft = matches!(&screen.content, FilesScreen::Editor(_, editor)
            if empty_draft(editor));
        if let Some(pane) = self.files.sidebars.get(panel) {
            pane.update(cx, |pane, cx| {
                pane.show_beside_file(has_file, cx);
                pane.show_beside_empty_draft(empty_draft);
                pane.update_snapshot(Arc::clone(snapshot), cx);
            });
        } else {
            let pane = self.files_pane(folder, panel, snapshot, cx);
            pane.update(cx, |pane, cx| {
                pane.show_beside_file(has_file, cx);
                pane.show_beside_empty_draft(empty_draft);
            });
            self.files.sidebars.insert(panel.clone(), pane);
        }
    }

    fn sync_files_panel(
        &mut self,
        folder: &DesktopWorkspace,
        panel: &PanelId,
        screen: &FilesScreen,
        cx: &mut Context<Self>,
    ) {
        let body = match (screen, self.files.bodies.get(panel)) {
            (FilesScreen::Editor(id, snapshot), Some(FilesBody::Editor(shown, pane)))
                if shown == id =>
            {
                pane.update(cx, |pane, cx| {
                    pane.update_snapshot(Arc::clone(snapshot), cx)
                });
                return;
            }
            (FilesScreen::Image(snapshot), Some(FilesBody::Image(pane))) => {
                pane.update(cx, |pane, cx| {
                    pane.update_snapshot(Arc::clone(snapshot), cx)
                });
                return;
            }
            (FilesScreen::Pdf(snapshot), Some(FilesBody::Pdf(generation, _)))
                if *generation == snapshot.generation =>
            {
                return;
            }
            (FilesScreen::Editor(id, snapshot), shown) => {
                // A draft was no file: the new Editor takes the keyboard.
                let replaces_file = match shown {
                    Some(FilesBody::Editor(_, pane)) => !pane.read(cx).is_draft(),
                    shown => shown.is_some(),
                };
                let pane = self.editor_pane(folder, panel, *id, snapshot, cx);
                if replaces_file {
                    pane.update(cx, |pane, _| pane.replaces_file());
                }
                Some(FilesBody::Editor(*id, pane))
            }
            (FilesScreen::Image(snapshot), _) => Some(FilesBody::Image(
                cx.new(|_| ImageViewer::new(Arc::clone(snapshot))),
            )),
            (FilesScreen::Pdf(snapshot), _) => {
                let pane = cx.new(|_| {
                    pdf_viewer::PdfViewer::new(
                        folder.clone(),
                        Arc::clone(snapshot),
                        self.requests.clone(),
                        self.canvas_demand.clone(),
                    )
                });
                Some(FilesBody::Pdf(snapshot.generation, pane))
            }
            (FilesScreen::Unavailable | FilesScreen::Closed | FilesScreen::Browse(_), _) => None,
        };
        let replaced = match body {
            Some(body) => self.files.bodies.insert(panel.clone(), body),
            None => self.files.bodies.remove(panel),
        };
        if let Some(replaced) = replaced {
            self.retire_files_body(replaced, cx);
        }
    }

    fn retire_files_body(&self, body: FilesBody, cx: &mut App) {
        match body {
            FilesBody::Editor(id, _) => {
                self.editor_drafts
                    .send_if_modified(|drafts| drafts.remove(&id).is_some());
            }
            FilesBody::Pdf(_, pane) => pane.update(cx, |pane, _| pane.retire_demand()),
            FilesBody::Image(_) => {}
        }
    }

    fn files_pane(
        &self,
        folder: &DesktopWorkspace,
        panel: &PanelId,
        snapshot: &Arc<super::files::FilesSnapshot>,
        cx: &mut Context<Self>,
    ) -> Entity<FilesPane> {
        let requests = self.requests.clone();
        let (workspace, files_panel) = (folder.clone(), panel.clone());
        let owner = cx.entity().downgrade();
        let canvas_owner = owner.clone();
        let (terminal_workspace, terminal_source) = (folder.clone(), panel.clone());
        let (canvas_workspace, canvas_panel) = (folder.clone(), panel.clone());
        cx.new(|_| {
            let mut pane = FilesPane::new(Arc::clone(snapshot), move |action| {
                let _ = requests.try_send(Request::CanvasFiles {
                    folder: workspace.clone(),
                    panel: files_panel.clone(),
                    intent: FilesIntent::Action(action),
                });
            });
            pane.on_open_terminal(move |window, cx| {
                let (owner, folder, panel) = (
                    owner.clone(),
                    terminal_workspace.clone(),
                    terminal_source.clone(),
                );
                window.defer(cx, move |window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        if let Some((_, canvas)) =
                            view.canvas.as_ref().filter(|(shown, _)| shown == &folder)
                        {
                            canvas.update(cx, |canvas, cx| {
                                canvas.open_terminal_for_files(&panel, window, cx);
                            });
                        }
                    });
                });
            });
            pane.on_open_files(move |files, placement, window, cx| {
                let (owner, folder, panel) = (
                    canvas_owner.clone(),
                    canvas_workspace.clone(),
                    canvas_panel.clone(),
                );
                window.defer(cx, move |window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        view.open_listed_files(&folder, &panel, files, placement, window, cx);
                    });
                });
            });
            pane
        })
    }

    fn editor_pane(
        &self,
        folder: &DesktopWorkspace,
        panel: &PanelId,
        id: u64,
        snapshot: &Arc<super::editor::EditorSnapshot>,
        cx: &mut Context<Self>,
    ) -> Entity<EditorPane> {
        let drafts = self.editor_drafts.clone();
        let requests = self.requests.clone();
        let (workspace, files_panel) = (folder.clone(), panel.clone());
        let editor_workspace = folder.clone();
        let owner = cx.weak_entity();
        let pages = (cx.weak_entity(), folder.clone(), panel.clone());
        cx.new(|_| {
            EditorPane::new(
                Arc::clone(snapshot),
                move |action| match action {
                    EditorAction::Draft(input) => {
                        drafts.send_modify(|drafts| {
                            drafts.insert(
                                id,
                                EditorDraft {
                                    folder: workspace.clone(),
                                    editor: id,
                                    input,
                                },
                            );
                        });
                    }
                    _ => {
                        let _ = requests.try_send(Request::CanvasFiles {
                            folder: workspace.clone(),
                            panel: files_panel.clone(),
                            intent: FilesIntent::Editor(id, action),
                        });
                    }
                },
                move |link, window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        if !view.update_restart_requested
                            && view.files.shows_editor(&editor_workspace, id)
                            && let Some((_, canvas)) = view
                                .canvas
                                .as_ref()
                                .filter(|(folder, _)| *folder == editor_workspace)
                        {
                            canvas.update(cx, |canvas, cx| {
                                canvas.open_markdown_web_link(id, link, window, cx);
                            });
                        }
                    });
                },
            )
            .opening_pages(move |url, window, cx| {
                let (owner, folder, editor) = &pages;
                let _ = owner.update(cx, |view, cx| {
                    if let Some((_, canvas)) = view.canvas.as_ref().filter(|(at, _)| at == folder) {
                        canvas.update(cx, |canvas, cx| {
                            canvas.open_served_page(editor, url, window, cx);
                        });
                    }
                });
            })
        })
    }

    /// Hands each Files panel its view.
    pub(super) fn sync_files_views(&mut self, cx: &mut Context<Self>) {
        let Some((_, canvas)) = &self.canvas else {
            return;
        };
        let mut views: BTreeMap<_, _> = self
            .files
            .bodies
            .iter()
            .map(|(panel, body)| (panel.clone(), (body.view(), false)))
            .collect();
        let sidebars = self.files.sidebars.clone();
        for (panel, sidebar) in &sidebars {
            views
                .entry(panel.clone())
                .or_insert_with(|| (AnyView::from(sidebar.clone()), true));
        }
        canvas.update(cx, |canvas, cx| {
            canvas.show_files_views(views, sidebars, cx)
        });
    }
}

/// A draft nothing was typed in, which anything may take the place of.
fn empty_draft(editor: &super::editor::EditorSnapshot) -> bool {
    editor
        .path
        .as_ref()
        .is_some_and(cate_model::is_editor_draft)
        && !editor.dirty
        && !editor.unsent
        && editor.text.as_ref().is_none_or(|text| text.is_empty())
}
