//! Files dropped from the OS onto the canvas or the window dock open in
//! Files panels, like legacy `useDockFileDrop`: on the canvas as new nodes at
//! the drop point (each nudged free of the others), in the dock as tabs. The
//! workspace's own files open as they are; others are copied into
//! `.cate/tmp` first, and the copies open. Rows dragged from a Files tree or
//! its search results open the same way, a content match at its line. Files' "Open N Files on Canvas"
//! uses the same side-by-side placement from the centre of the view.

use super::{CanvasDocument, WorkspaceCanvas, detached::update_in_window};
use crate::native_ui::{file_drop::MAX_DROP_FILES, files::FilesDrag, worker::Request};
use cate_model::{
    EDITOR_DEFINITION, FilePath, PanelId, PanelSize, Point, Rect, WindowId, WorktreeId,
    canvas::nudge_to_free,
};
use gpui_kit::{Context, EntityId, Window};
use std::{path::PathBuf, sync::Arc};

/// Where files were dropped.
pub(super) enum DropPlace {
    /// At this canvas point.
    Canvas(Point),
    Dock(WindowId),
}

/// Where the next created panel goes, for a file drop.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum DroppedAt {
    /// A new canvas node with this rectangle.
    Canvas(Rect),
    /// A tab of this window.
    Dock(WindowId),
}

impl WorkspaceCanvas {
    /// The shown workspace document, while it takes file drops (it has a
    /// file attachment); the worker checks the drop against it.
    pub(in crate::native_ui) fn set_drop_document(
        &mut self,
        document: Option<Arc<CanvasDocument>>,
    ) {
        self.dock_state.drop_document = document;
    }

    /// The listener the canvas scene and the window dock take OS file
    /// drops with.
    pub(super) fn file_drop_listener(
        cx: &Context<Self>,
    ) -> impl Fn(&gpui_kit::ExternalPaths, &mut Window, &mut gpui_kit::App) + 'static {
        cx.listener(|view, drop: &gpui_kit::ExternalPaths, window, cx| {
            let place = view.drop_place(window);
            if view.drop_files(drop.paths(), place, window, cx) {
                cx.stop_propagation();
            }
        })
    }

    /// The listener the canvas scene and the window dock take Files rows with.
    pub(super) fn files_rows_listener(
        cx: &Context<Self>,
    ) -> impl Fn(&FilesDrag, &mut Window, &mut gpui_kit::App) + 'static {
        cx.listener(|view, drag: &FilesDrag, window, cx| {
            let place = view.drop_place(window);
            if view.drop_rows(drag, place, window, cx) {
                cx.stop_propagation();
            }
        })
    }

    /// Opens the files of dragged Files rows at `place`.
    pub(super) fn drop_rows(
        &mut self,
        drag: &FilesDrag,
        place: DropPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (files, line) = drag.files();
        // Rows of another workspace's window name no file here.
        let Some(panel) = self
            .files_panel(drag.source())
            .filter(|_| !files.is_empty())
        else {
            return false;
        };
        let worktree = self
            .document
            .panels
            .get(&panel)
            .and_then(|panel| panel.worktree.clone());
        let files = files.iter().take(MAX_DROP_FILES).cloned().collect();
        self.open_files_at(files, worktree, line, place, window, cx);
        true
    }

    /// The panel whose file tree is `source`.
    fn files_panel(&self, source: EntityId) -> Option<PanelId> {
        self.files_views
            .iter()
            .map(|(panel, (view, _))| (panel, view.entity_id()))
            .chain(
                self.files_sidebars
                    .iter()
                    .map(|(panel, pane)| (panel, pane.entity_id())),
            )
            .find(|(_, entity)| *entity == source)
            .map(|(panel, _)| panel.clone())
    }

    /// The canvas point under the main window's pointer, else its dock.
    fn drop_place(&self, window: &Window) -> DropPlace {
        let position = window.mouse_position();
        self.in_scene(position)
            .then(|| {
                let at = self.scene_point(position);
                self.viewport(window)?.screen_to_canvas(at)
            })
            .flatten()
            .map_or(DropPlace::Dock(WindowId::main()), DropPlace::Canvas)
    }

    /// Imports dropped `paths` and opens them at `place` once the runtime
    /// confirms their workspace paths.
    pub(super) fn drop_files(
        &mut self,
        paths: &[PathBuf],
        place: DropPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(canvas) = self
            .dock_state
            .drop_document
            .clone()
            .filter(|_| !paths.is_empty())
        else {
            return false;
        };
        let (opened, confirmed) = tokio::sync::oneshot::channel();
        if self
            .requests
            .try_send(Request::ImportCanvasDrop {
                folder: self.folder.clone(),
                canvas,
                paths: paths.iter().take(MAX_DROP_FILES + 1).cloned().collect(),
                opened,
            })
            .is_err()
        {
            return true;
        }
        cx.spawn_in(window, async move |view, cx| {
            let Ok(files) = confirmed.await else {
                return;
            };
            let _ = update_in_window(&view, cx, |view, window, cx| {
                view.open_files_at(files, None, None, place, window, cx);
            });
        })
        .detach();
        true
    }

    /// Legacy "Open N Files on Canvas": opens `files` in Files panels in
    /// `worktree`, side by side on the shown canvas from the centre of the
    /// view, without the placement picker. A file some panel already shows
    /// is revealed instead; without a shown canvas the files open as tabs.
    pub(in crate::native_ui) fn open_files_side_by_side(
        &mut self,
        files: Vec<FilePath>,
        worktree: Option<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = EDITOR_DEFINITION.default_size;
        let place = self
            .canvas()
            .and(self.viewport(window))
            .map_or(DropPlace::Dock(WindowId::main()), |viewport| {
                DropPlace::Canvas(centered_corner(viewport.canvas_bounds(), size))
            });
        self.open_files_at(files, worktree, None, place, window, cx);
    }

    pub(in crate::native_ui) fn open_files_in_dock(
        &mut self,
        files: Vec<FilePath>,
        worktree: Option<WorktreeId>,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in files {
            self.dock_state.dropped_at = Some(DroppedAt::Dock(WindowId::main()));
            self.open_file_panel(path, worktree.clone(), line, window, cx);
            // An existing editor is revealed without consuming a placement.
            self.dock_state.dropped_at = None;
        }
    }

    fn open_files_at(
        &mut self,
        files: Vec<FilePath>,
        worktree: Option<WorktreeId>,
        line: Option<u32>,
        place: DropPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut taken: Vec<Rect> = self
            .canvas()
            .map(|canvas| {
                canvas
                    .nodes_by_creation()
                    .into_iter()
                    .map(|(_, node)| node.rect)
                    .collect()
            })
            .unwrap_or_default();
        let spots = drop_spots(
            &mut taken,
            &place,
            EDITOR_DEFINITION.default_size,
            files.len(),
        );
        for (path, spot) in files.into_iter().zip(spots) {
            self.dock_state.dropped_at = Some(spot);
            self.open_file_panel(path, worktree.clone(), line, window, cx);
            // A file some panel already shows is revealed instead.
            self.dock_state.dropped_at = None;
        }
    }
}

/// The top-left corner that centres a node of `size` in `view`.
fn centered_corner(view: Rect, size: PanelSize) -> Point {
    Point {
        x: view.x + (view.width - size.width) / 2.0,
        y: view.y + (view.height - size.height) / 2.0,
    }
}

/// One spot per dropped file: at `anchor` (the nodes' top-left corner),
/// each nudged free of `taken` and of the files before it, or a tab of the
/// window.
fn drop_spots(
    taken: &mut Vec<Rect>,
    anchor: &DropPlace,
    size: PanelSize,
    count: usize,
) -> Vec<DroppedAt> {
    (0..count)
        .map(|_| {
            let anchor = match anchor {
                DropPlace::Canvas(anchor) => *anchor,
                DropPlace::Dock(window) => return DroppedAt::Dock(window.clone()),
            };
            let corner = nudge_to_free(taken, size, anchor);
            let rect = Rect {
                x: corner.x,
                y: corner.y,
                width: size.width,
                height: size.height,
            };
            taken.push(rect);
            DroppedAt::Canvas(rect)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlaps(a: &Rect, b: &Rect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    #[test]
    fn dropped_files_open_at_the_point_next_to_each_other() {
        let size = EDITOR_DEFINITION.default_size;
        let at = Point { x: 40.0, y: 60.0 };
        let mut taken = Vec::new();
        let spots = drop_spots(&mut taken, &DropPlace::Canvas(at), size, 3);
        let rects: Vec<Rect> = spots
            .iter()
            .map(|spot| match spot {
                DroppedAt::Canvas(rect) => *rect,
                DroppedAt::Dock(_) => panic!("a canvas drop opens on the canvas"),
            })
            .collect();
        // The first lands exactly at the drop point on an empty canvas.
        assert_eq!((rects[0].x, rects[0].y), (at.x, at.y));
        for (index, rect) in rects.iter().enumerate() {
            assert_eq!((rect.width, rect.height), (size.width, size.height));
            for other in &rects[index + 1..] {
                assert!(!overlaps(rect, other), "{rect:?} overlaps {other:?}");
            }
        }
    }

    #[test]
    fn a_drop_on_a_node_moves_the_new_node_free_of_it() {
        let size = EDITOR_DEFINITION.default_size;
        let node = Rect {
            x: 0.0,
            y: 0.0,
            width: 600.0,
            height: 400.0,
        };
        let mut taken = vec![node];
        let [DroppedAt::Canvas(rect)] = drop_spots(
            &mut taken,
            &DropPlace::Canvas(Point { x: 100.0, y: 100.0 }),
            size,
            1,
        )[..] else {
            panic!("a canvas drop opens on the canvas");
        };
        assert!(!overlaps(&rect, &node));
    }

    #[test]
    fn opened_files_start_centred_in_the_view() {
        let size = EDITOR_DEFINITION.default_size;
        let view = Rect {
            x: -100.0,
            y: 50.0,
            width: 1600.0,
            height: 900.0,
        };
        let start = centered_corner(view, size);
        assert_eq!(
            (start.x + size.width / 2.0, start.y + size.height / 2.0),
            (view.x + view.width / 2.0, view.y + view.height / 2.0)
        );
        // The first file opens there (on the snapping grid), the next
        // beside it.
        let corner = nudge_to_free(&[], size, start);
        let spots = drop_spots(&mut Vec::new(), &DropPlace::Canvas(start), size, 2);
        assert_eq!(
            spots[0],
            DroppedAt::Canvas(Rect {
                x: corner.x,
                y: corner.y,
                width: size.width,
                height: size.height,
            })
        );
        assert_ne!(spots[0], spots[1]);
    }

    #[test]
    fn a_drop_outside_the_canvas_opens_tabs() {
        let window = WindowId::new("detached").unwrap();
        let place = DropPlace::Dock(window.clone());
        let spots = drop_spots(&mut Vec::new(), &place, EDITOR_DEFINITION.default_size, 2);
        assert_eq!(
            spots,
            [DroppedAt::Dock(window.clone()), DroppedAt::Dock(window)]
        );
    }
}
