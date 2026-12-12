use super::{
    WorkspaceCanvas,
    surface_picker::panel_opening,
    terminal_links::{FileLink, LinkDestination, OpenLink, RESOLVE_TIMEOUT},
};
use crate::native_ui::{terminal_session::TerminalPanes, terminal_settings, worker::Request};
use cate_desktop::LinkOpenTarget;
use cate_model::{Document, PanelId, PanelKind, PanelOpen, Placement, WorktreeId};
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
            let _ = view.update_in(cx, |view, window, cx| {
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
            self.show_panel(&panel, window, cx);
            return self
                .requests
                .try_send(Request::RevealCanvasFile {
                    folder: self.folder.clone(),
                    panel,
                    path,
                    line,
                })
                .is_ok();
        }
        let Some(epoch) = self.editable_epoch().cloned() else {
            return false;
        };
        let Ok(value) = serde_json::to_value(&path) else {
            return false;
        };
        let title = file_title(&path);
        self.create_panel(
            definition,
            [("filePath".to_owned(), value)].into(),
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
        let stack = match self
            .document
            .placements()
            .ok()
            .and_then(|mut all| all.remove(panel))
        {
            Some(Placement::Canvas { stack, .. } | Placement::Window { stack, .. }) => stack,
            None => return,
        };
        self.show_tab(&stack, panel);
        self.reveal_panel(panel, window, cx);
        cx.notify();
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
            let _ = view.update_in(cx, |view, window, cx| {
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
                    let _ = view.update_in(cx, |view, window, cx| {
                        terminal_settings::remember_link_open_target(choice, &view.requests, cx);
                        view.open_web_link(url, choice == LinkOpenTarget::External, window, cx);
                    });
                })
                .detach();
            }
        }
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

/// A file panel's title: its file name, like legacy `pathDisplayName`.
/// None (the default title) for a name that is not a valid title.
fn file_title(path: &cate_model::FilePath) -> Option<String> {
    let path = match path {
        cate_model::FilePath::Utf8(path) => path.clone(),
        cate_model::FilePath::UnixBytes(path) => String::from_utf8_lossy(path).into_owned(),
        cate_model::FilePath::WindowsUtf16(path) => String::from_utf16_lossy(path),
    };
    let name = path.rsplit(['/', '\\']).next()?;
    (!name.is_empty() && name.len() <= 1024 && !name.chars().any(char::is_control))
        .then(|| name.to_owned())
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
