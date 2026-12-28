use super::{
    WorkspaceCanvas,
    detached::update_in_window,
    surface_picker::panel_opening,
    terminal_links::{FileLink, LinkDestination, OpenLink, RESOLVE_TIMEOUT},
};
use crate::native_ui::{
    files::file_title, terminal_session::TerminalPanes, terminal_settings, worker::Request,
};
use cate_desktop::LinkOpenTarget;
use cate_model::{Document, PanelId, PanelKind, PanelOpen, WorktreeId};
use cate_protocol::{external_api::TerminalResource, terminal_rpc::TerminalLinkRequest};
use gpui_kit::{Context, PromptLevel, Task, Window};
use std::rc::Rc;
use url::Url;

pub(super) struct PendingLink {
    target: TerminalResource,
    attempt: Rc<()>,
    _task: Task<()>,
}

pub(super) fn current_target(
    terminals: &TerminalPanes,
    panel: &PanelId,
) -> Option<TerminalResource> {
    let pane = terminals.get(panel).filter(|pane| !pane.failed)?;
    let target = pane.resource()?;
    let frame = pane.frame.as_ref()?;
    (!frame.metadata.blocked
        && frame.cursor.epoch == target.session.epoch
        && frame.cursor.terminal == target.terminal)
        .then_some(target)
}

impl WorkspaceCanvas {
    /// Opens a Command-clicked link: a web page, or a file path the runtime
    /// resolves against the terminal's working directory, opened in a new
    /// Files panel at the line it names.
    pub(super) fn open_terminal_link(
        &mut self,
        panel: &PanelId,
        link: OpenLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match link {
            OpenLink::Web { url, external } => {
                self.navigate_terminal_link(panel, url, external, window, cx)
            }
            OpenLink::File(file) => self.open_terminal_file(panel, file, window, cx),
        }
    }

    fn open_terminal_file(
        &mut self,
        panel: &PanelId,
        file: FileLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = current_target(&self.terminals, panel) else {
            return;
        };
        self.terminal_link = None;
        let request = TerminalLinkRequest {
            epoch: target.session.epoch.clone(),
            terminal: target.terminal,
            path: file.path,
        };
        if !request.valid() {
            return;
        }
        let (reply, resolved) = tokio::sync::oneshot::channel();
        if self
            .requests
            .try_send(Request::ResolveTerminalLink {
                folder: self.folder.clone(),
                request,
                reply,
            })
            .is_err()
        {
            return;
        }
        let attempt = Rc::new(());
        let captured = attempt.clone();
        let line = file.line;
        let task = cx.spawn_in(window, async move |view, cx| {
            let resolved = resolved.await.ok().flatten();
            let _ = update_in_window(&view, cx, |view, window, cx| {
                view.retire_terminal_link_if_replaced();
                if !view
                    .terminal_link
                    .as_ref()
                    .is_some_and(|pending| Rc::ptr_eq(&pending.attempt, &captured))
                {
                    return;
                }
                view.terminal_link = None;
                if let Some((path, worktree)) = resolved {
                    view.open_file_panel(path, worktree, line, window, cx);
                }
                cx.notify();
            });
        });
        self.terminal_link = Some(PendingLink {
            target,
            attempt,
            _task: task,
        });
        cx.stop_propagation();
        cx.notify();
    }

    /// The Files panel already showing `path` (of `worktree`, when the file
    /// is in one), else a new one, scrolled to `line` once it mounts (legacy
    /// `openFile` reused such a panel).
    pub(in crate::native_ui) fn open_file_panel(
        &mut self,
        path: cate_model::FilePath,
        worktree: Option<WorktreeId>,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(definition) = panel_opening(PanelOpen::File) else {
            return false;
        };
        if let Some(panel) =
            panel_showing_file(&self.document, definition.kind, &path, worktree.as_ref())
        {
            return self.reveal_open_file(panel, path, line, window, cx);
        }
        // Another editor may show the same file through a link, which only
        // the runtime can tell.
        let others = editors(&self.document, definition.kind, worktree.as_ref());
        if others.is_empty() {
            return self.create_file_panel(path, worktree, line, window, cx);
        }
        let checkout = worktree
            .as_ref()
            .and_then(|id| self.document.worktrees.get(id))
            .map(|worktree| std::path::PathBuf::from(&worktree.path));
        let asked = std::iter::once(&path)
            .chain(others.iter().map(|(_, path)| path))
            .map(|path| in_checkout(checkout.as_deref(), path))
            .collect();
        let (reply, real) = tokio::sync::oneshot::channel();
        let request = Request::RealPaths {
            folder: self.folder.clone(),
            paths: asked,
            reply,
        };
        if self.requests.try_send(request).is_err() {
            return false;
        }
        // Where it goes was said for this open, and the answer comes later.
        let dropped_at = self.dock_state.dropped_at.take();
        cx.spawn_in(window, async move |view, cx| {
            // Without the runtime's answer only the paths themselves count.
            let same = real.await.ok().and_then(|real| {
                let (new, open) = real.split_first()?;
                let at = open.iter().position(|open| open == new)?;
                others.into_iter().nth(at)
            });
            let _ = update_in_window(&view, cx, |view, window, cx| match same {
                Some((panel, recorded)) => {
                    view.reveal_open_file(panel, recorded, line, window, cx);
                }
                None => {
                    view.dock_state.dropped_at = dropped_at;
                    view.create_file_panel(path, worktree, line, window, cx);
                    view.dock_state.dropped_at = None;
                }
            });
        })
        .detach();
        true
    }

    fn reveal_open_file(
        &mut self,
        panel: PanelId,
        path: cate_model::FilePath,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.show_panel(&panel, window, cx);
        self.requests
            .try_send(Request::RevealCanvasFile {
                folder: self.folder.clone(),
                panel,
                path,
                line,
            })
            .is_ok()
    }

    fn create_file_panel(
        &mut self,
        path: cate_model::FilePath,
        worktree: Option<WorktreeId>,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(definition) = panel_opening(PanelOpen::File) else {
            return false;
        };
        let Some(epoch) = self.editable_epoch().cloned() else {
            return false;
        };
        let Ok(value) = serde_json::to_value(&path) else {
            return false;
        };
        let title = file_title(&path);
        self.create_panel(
            definition,
            [
                ("filePath".to_owned(), value),
                ("hideTree".to_owned(), true.into()),
            ]
            .into(),
            move |view, mut operation| {
                if let cate_model::Operation::CreatePanel { panel, .. } = &mut operation {
                    panel.worktree = worktree;
                    if let Some(title) = title {
                        panel.title = title;
                    }
                }
                view.requests
                    .try_send(Request::OpenCanvasFile {
                        folder: view.folder.clone(),
                        epoch,
                        operation: Box::new(operation),
                        line,
                    })
                    .is_ok()
            },
            window,
            cx,
        )
    }

    /// Shows `panel`'s tab and, on a canvas, fits its node.
    pub(super) fn show_panel(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_panel(panel, window, cx);
    }

    pub(super) fn retire_terminal_link_if_replaced(&mut self) {
        if self.terminal_link.as_ref().is_some_and(|pending| {
            current_target(&self.terminals, &pending.target.session.panel).as_ref()
                != Some(&pending.target)
        }) {
            self.terminal_link = None;
        }
    }

    pub(super) fn navigate_terminal_link(
        &mut self,
        panel: &PanelId,
        url: Url,
        external: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = current_target(&self.terminals, panel) else {
            return;
        };
        self.terminal_link = None;
        let attempt = Rc::new(());
        let captured = attempt.clone();
        let resolver = self.terminal_link_resolver.clone();
        let deadline = cx.background_executor().timer(RESOLVE_TIMEOUT);
        let task = cx.spawn_in(window, async move |view, cx| {
            let result = resolver.resolve(&url, deadline).await;
            let _ = update_in_window(&view, cx, |view, window, cx| {
                view.retire_terminal_link_if_replaced();
                if !view
                    .terminal_link
                    .as_ref()
                    .is_some_and(|pending| Rc::ptr_eq(&pending.attempt, &captured))
                {
                    return;
                }
                view.terminal_link = None;
                match result {
                    Ok(LinkDestination::Workspace) => {
                        view.open_browser(Some(url.into()), window, cx)
                    }
                    Ok(LinkDestination::SystemBrowser) => {
                        view.open_web_link(url, external, window, cx)
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        });
        self.terminal_link = Some(PendingLink {
            target,
            attempt,
            _task: task,
        });
        cx.stop_propagation();
        cx.notify();
    }

    /// A web page off the runtime's machine opens where this device's
    /// `linkOpenTarget` says, asking on the first click and remembering the
    /// answer; `external` (Shift-Command-click) always uses the system browser.
    fn open_web_link(
        &mut self,
        url: Url,
        external: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = if external {
            LinkOpenTarget::External
        } else {
            terminal_settings::current(cx).link_open_target
        };
        match target {
            LinkOpenTarget::External => cx.open_url(url.as_str()),
            LinkOpenTarget::Cate => self.open_browser(Some(url.into()), window, cx),
            LinkOpenTarget::Ask => {
                let detail = format!("{url}\n\nYou can change this later in Settings → Terminal.");
                let answer = window.prompt(
                    PromptLevel::Info,
                    "Open link",
                    Some(&detail),
                    &["In Cate", "In System Browser", "Cancel"],
                    cx,
                );
                cx.spawn_in(window, async move |view, cx| {
                    let choice = match answer.await {
                        Ok(0) => LinkOpenTarget::Cate,
                        Ok(1) => LinkOpenTarget::External,
                        _ => return,
                    };
                    let _ = update_in_window(&view, cx, |view, window, cx| {
                        terminal_settings::remember_link_open_target(choice, &view.requests, cx);
                        view.open_web_link(url, choice == LinkOpenTarget::External, window, cx);
                    });
                })
                .detach();
            }
        }
    }
}

/// The editors of `worktree` and what each shows.
fn editors(
    document: &Document,
    kind: PanelKind,
    worktree: Option<&WorktreeId>,
) -> Vec<(PanelId, cate_model::FilePath)> {
    document
        .panels
        .iter()
        .filter(|(_, panel)| panel.kind == kind && panel.worktree.as_ref() == worktree)
        .filter_map(|(id, panel)| Some((id.clone(), panel.editor_file_path()?)))
        // A draft is no file someone opens.
        .filter(|(_, file)| !cate_model::is_editor_draft(file))
        .collect()
}

/// `path` for the runtime: absolute in a worktree, else from the workspace.
fn in_checkout(
    checkout: Option<&std::path::Path>,
    path: &cate_model::FilePath,
) -> cate_model::FilePath {
    match (checkout, path) {
        (Some(checkout), cate_model::FilePath::Utf8(written)) => {
            checkout.join(written).to_str().map_or_else(
                || path.clone(),
                |full| cate_model::FilePath::Utf8(full.to_owned()),
            )
        }
        _ => path.clone(),
    }
}

fn panel_showing_file(
    document: &Document,
    kind: PanelKind,
    path: &cate_model::FilePath,
    worktree: Option<&WorktreeId>,
) -> Option<PanelId> {
    document.panels.iter().find_map(|(id, panel)| {
        (panel.kind == kind
            && panel.worktree.as_ref() == worktree
            && panel.editor_file_path().as_ref() == Some(path))
        .then(|| id.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{FilePath, Panel};

    #[test]
    fn reusing_an_open_editor_requires_the_exact_file_and_worktree() {
        let mut document = Document::default();
        let kind = panel_opening(PanelOpen::File).unwrap().kind;
        assert_eq!(kind, PanelKind::Editor);
        let path = FilePath::Utf8("src/open.ts".into());
        let target = WorktreeId::new("source-checkout").unwrap();
        let other = WorktreeId::new("other-checkout").unwrap();
        let editor = PanelId::new("expected-editor").unwrap();
        for (id, kind, worktree) in [
            (
                PanelId::new("elsewhere").unwrap(),
                PanelKind::Editor,
                Some(other.clone()),
            ),
            (editor.clone(), PanelKind::Editor, Some(target.clone())),
            (
                PanelId::new("not-editor").unwrap(),
                PanelKind::Terminal,
                Some(target.clone()),
            ),
        ] {
            document.panels.insert(
                id,
                Panel {
                    kind,
                    title: "fixture".into(),
                    canvas: None,
                    fields: [("filePath".into(), serde_json::to_value(&path).unwrap())].into(),
                    worktree,
                },
            );
        }
        assert_eq!(
            panel_showing_file(&document, kind, &path, Some(&target)),
            Some(editor)
        );
        assert_eq!(
            panel_showing_file(&document, kind, &path, Some(&other)),
            Some(PanelId::new("elsewhere").unwrap())
        );
        assert_eq!(panel_showing_file(&document, kind, &path, None), None);
        assert_eq!(
            panel_showing_file(
                &document,
                kind,
                &FilePath::Utf8("src/other.ts".into()),
                Some(&target)
            ),
            None
        );
    }

    #[test]
    fn file_panels_are_titled_with_their_file_name() {
        let utf8 = FilePath::Utf8(".cate/tmp/canvas-drop.txt".into());
        assert_eq!(file_title(&utf8).as_deref(), Some("canvas-drop.txt"));
        let top = FilePath::Utf8("README.md".into());
        assert_eq!(file_title(&top).as_deref(), Some("README.md"));
        let bytes = FilePath::UnixBytes(b"docs/caf\xe9.txt".to_vec());
        assert_eq!(file_title(&bytes).as_deref(), Some("caf\u{fffd}.txt"));
        let wide = FilePath::WindowsUtf16("src\\main.rs".encode_utf16().collect());
        assert_eq!(file_title(&wide).as_deref(), Some("main.rs"));
        let control = FilePath::Utf8("bad\u{7}name".into());
        assert_eq!(file_title(&control), None);
        let long = FilePath::Utf8("x".repeat(1025));
        assert_eq!(file_title(&long), None);
    }
}
