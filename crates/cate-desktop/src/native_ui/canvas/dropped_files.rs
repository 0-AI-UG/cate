//! Files dropped from the OS onto the canvas or the window dock open in
//! Files panels, like legacy `useDockFileDrop`: on the canvas as new nodes at
//! the drop point (each nudged free of the others), in the dock as tabs. The
//! workspace's own files open as they are; others are copied into
//! `.cate/tmp` first, and the copies open. Files' "Open N Files on Canvas"
//! uses the same side-by-side placement from the centre of the view.

use super::{CanvasDocument, WorkspaceCanvas, detached::update_in_window};
use crate::native_ui::{file_drop::MAX_DROP_FILES, worker::Request};
use cate_model::{
    EDITOR_DEFINITION, FilePath, PanelSize, Point, Rect, WorktreeId,
    canvas::{CanvasSpace, nudge_to_free},
};
use gpui_kit::{Context, Window};
use std::{path::PathBuf, sync::Arc};

/// Where the next created panel goes, for a file drop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DroppedAt {
    /// A new canvas node with this rectangle.
    Canvas(Rect),
    /// A tab of the main window.
    Dock,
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
            if let Some(document) = view.dock_state.drop_document.clone() {
                view.drop_files(drop.paths(), document, window, cx);
                cx.stop_propagation();
            }
        })
    }

    /// Imports `paths` dropped at the pointer and opens them there once the
    /// runtime confirms their workspace paths.
    pub(in crate::native_ui) fn drop_files(
        &mut self,
        paths: &[PathBuf],
        canvas: Arc<CanvasDocument>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let position = window.mouse_position();
        let anchor = self
            .in_scene(position)
            .then(|| {
                let at = self.scene_point(position);
                self.viewport(window)?.screen_to_canvas(at)
            })
            .flatten();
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
            return;
        }
        cx.spawn_in(window, async move |view, cx| {
            let Ok(files) = confirmed.await else {
                return;
            };
            let _ = update_in_window(&view, cx, |view, window, cx| {
                view.open_files_at(files, None, anchor, window, cx);
            });
        })
        .detach();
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
        let anchor = self
            .canvas()
            .and(self.viewport(window))
            .map(|viewport| centered_corner(viewport.canvas_bounds(), size));
        self.open_files_at(files, worktree, anchor, window, cx);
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
            self.dock_state.dropped_at = Some(DroppedAt::Dock);
            self.open_file_panel(path, worktree.clone(), line, window, cx);
            // An existing editor is revealed without consuming a placement.
            self.dock_state.dropped_at = None;
        }
    }

    fn open_files_at(
        &mut self,
        files: Vec<FilePath>,
        worktree: Option<WorktreeId>,
        anchor: Option<Point>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canvas = self.canvas.as_ref();
        let mut taken = canvas.map_or_else(CanvasSpace::default, |canvas| {
            self.document.canvas_space(canvas)
        });
        let spots = drop_spots(
            &mut taken,
            anchor,
            EDITOR_DEFINITION.default_size,
            files.len(),
        );
        for (path, spot) in files.into_iter().zip(spots) {
            self.dock_state.dropped_at = Some(spot);
            self.open_file_panel(path, worktree.clone(), None, window, cx);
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
/// each nudged free of `taken` and of the files before it; in the dock
/// without an anchor.
fn drop_spots(
    taken: &mut CanvasSpace,
    anchor: Option<Point>,
    size: PanelSize,
    count: usize,
) -> Vec<DroppedAt> {
    (0..count)
        .map(|_| {
            let Some(anchor) = anchor else {
                return DroppedAt::Dock;
            };
            let corner = nudge_to_free(taken, size, anchor);
            let rect = Rect {
                x: corner.x,
                y: corner.y,
                width: size.width,
                height: size.height,
            };
            taken.nodes.push(rect);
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
        let mut taken = CanvasSpace::default();
        let spots = drop_spots(&mut taken, Some(at), size, 3);
        let rects: Vec<Rect> = spots
            .iter()
            .map(|spot| match spot {
                DroppedAt::Canvas(rect) => *rect,
                DroppedAt::Dock => panic!("a canvas drop opens on the canvas"),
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
        let mut taken = CanvasSpace::of([node]);
        let [DroppedAt::Canvas(rect)] =
            drop_spots(&mut taken, Some(Point { x: 100.0, y: 100.0 }), size, 1)[..]
        else {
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
        let corner = nudge_to_free(&CanvasSpace::default(), size, start);
        let spots = drop_spots(&mut CanvasSpace::default(), Some(start), size, 2);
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
        let spots = drop_spots(
            &mut CanvasSpace::default(),
            None,
            EDITOR_DEFINITION.default_size,
            2,
        );
        assert_eq!(spots, [DroppedAt::Dock, DroppedAt::Dock]);
    }
}
