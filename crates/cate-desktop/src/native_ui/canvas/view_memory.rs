//! What this window showed of a workspace when it left it, for when it comes
//! back (legacy client state), and the cameras this device keeps on disk
//! (legacy `workspace-views`).

use super::{WorkspaceCanvas, node_menu::NodeOrder, window_dock::DisplayBounds};
use crate::native_ui::worker::Request;
use cate_desktop::{CanvasView, CanvasViews};
use cate_model::{CanvasId, DockId, NodeId, PanelId, WindowId};
use gpui_kit::{Context, Task};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// How long the camera rests before its place is stored.
const SETTLE: Duration = Duration::from_millis(250);

pub(in crate::native_ui) struct ViewMemory {
    tabs: BTreeMap<DockId, PanelId>,
    maximized: BTreeMap<WindowId, DockId>,
    /// Where each detached window was.
    detached: BTreeMap<WindowId, DisplayBounds>,
    canvas: Option<CanvasId>,
    selection: BTreeSet<NodeId>,
    order: NodeOrder,
    minimap: BTreeSet<CanvasId>,
    cameras: CanvasViews,
}

/// The cameras already stored, and the pending store.
#[derive(Default)]
pub(super) struct StoredCameras {
    known: CanvasViews,
    pending: Option<Task<()>>,
}

impl WorkspaceCanvas {
    /// Every camera this window used here, the shown canvas's included.
    fn cameras(&self) -> CanvasViews {
        let mut cameras: CanvasViews = self
            .dock_state
            .cameras
            .iter()
            .map(|(canvas, (origin, zoom))| {
                (
                    canvas.clone(),
                    CanvasView {
                        origin: *origin,
                        zoom: *zoom,
                    },
                )
            })
            .collect();
        // Before the first fit there is no place of the person's.
        if let Some(canvas) = self.canvas.clone().filter(|_| self.fitted) {
            cameras.insert(
                canvas,
                CanvasView {
                    origin: self.origin,
                    zoom: self.zoom,
                },
            );
        }
        cameras
    }

    /// Stores the camera's place once it rests.
    pub(super) fn store_camera(&mut self, cx: &mut Context<Self>) {
        if self.dock_state.stored_cameras.pending.is_some() || self.changed_cameras().is_empty() {
            return;
        }
        self.dock_state.stored_cameras.pending = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = view.update(cx, |view, _| {
                view.dock_state.stored_cameras.pending = None;
                view.send_cameras();
            });
        }));
    }

    fn changed_cameras(&self) -> CanvasViews {
        let mut cameras = self.cameras();
        cameras
            .retain(|canvas, view| self.dock_state.stored_cameras.known.get(canvas) != Some(view));
        cameras
    }

    fn send_cameras(&mut self) {
        let changed = self.changed_cameras();
        if !changed.is_empty()
            && self
                .requests
                .try_send(Request::RememberCanvasViews {
                    workspace: self.folder.clone(),
                    views: changed.clone(),
                })
                .is_ok()
        {
            self.dock_state.stored_cameras.known.extend(changed);
        }
    }

    /// Leaves this view of the workspace.
    pub(in crate::native_ui) fn leave_view(&mut self) -> ViewMemory {
        self.send_cameras();
        ViewMemory {
            tabs: std::mem::take(&mut self.active_tabs),
            maximized: std::mem::take(&mut self.dock_state.maximized),
            detached: std::mem::take(&mut self.dock_state.detached_frames),
            canvas: self.canvas.clone(),
            selection: self.selection.clone(),
            order: std::mem::take(&mut self.dock_state.node_order),
            minimap: std::mem::take(&mut self.dock_state.minimap),
            cameras: self.cameras(),
        }
    }

    /// Comes back to what this window showed before.
    pub(in crate::native_ui) fn restore_view(&mut self, memory: ViewMemory) {
        self.active_tabs = memory.tabs;
        self.dock_state.maximized = memory.maximized;
        self.dock_state.detach_bounds = memory.detached;
        self.dock_state.minimap = memory.minimap;
        self.restore_cameras(memory.cameras, memory.canvas);
        // After the canvas, which clears both.
        self.dock_state.node_order = memory.order;
        self.selection = memory.selection;
        self.dock_state.only_selected = true;
        self.reconcile_selection();
    }

    /// Starts each canvas at the place this device last looked at.
    pub(in crate::native_ui) fn restore_cameras(
        &mut self,
        cameras: CanvasViews,
        canvas: Option<CanvasId>,
    ) {
        self.dock_state.cameras = cameras
            .iter()
            .map(|(canvas, view)| (canvas.clone(), (view.origin, view.zoom)))
            .collect();
        self.dock_state.stored_cameras.known = cameras;
        let canvas = canvas
            .filter(|canvas| self.document.canvases.contains_key(canvas))
            .or_else(|| self.canvas.clone());
        self.canvas = None;
        self.select_canvas(canvas);
    }
}
