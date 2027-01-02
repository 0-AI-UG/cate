//! Where this device looked at each canvas, through switching workspaces and
//! restarting.

use std::time::Duration;

use gpui_kit::{Context, Entity};

use super::{WorkspacesView, canvas::WorkspaceCanvas, worker::Request};
use cate_desktop::DesktopWorkspace;

/// A camera is saved once it rested this long.
const SETTLE: Duration = Duration::from_millis(300);

impl WorkspacesView {
    /// Gives a new canvas view the places of its workspace and follows it.
    pub(super) fn follow_cameras(
        &mut self,
        folder: &DesktopWorkspace,
        canvas: &Entity<WorkspaceCanvas>,
        cx: &mut Context<Self>,
    ) {
        // What this run saw is newer than what the launch read.
        let mut places = self.snapshot.canvas_cameras.of(folder);
        places.extend(self.cameras.of(folder));
        canvas.update(cx, |canvas, _| canvas.restore_cameras(places));
        let folder = folder.clone();
        let (moved, moving) = (folder.clone(), canvas.downgrade());
        let redraw = canvas.read(cx).redraw();
        self.camera_watch = Some(gpui_kit::Subscription::join(
            cx.observe(canvas, move |app, canvas, cx| {
                app.camera_moved(&folder, &canvas, cx);
            }),
            cx.observe(&redraw, move |app, _, cx| {
                if let Some(canvas) = moving.upgrade() {
                    app.camera_moved(&moved, &canvas, cx);
                }
            }),
        ));
    }

    fn camera_moved(
        &mut self,
        folder: &DesktopWorkspace,
        canvas: &Entity<WorkspaceCanvas>,
        cx: &mut Context<Self>,
    ) {
        if self.note_cameras(folder, canvas, cx) {
            self.camera_save = Some(cx.spawn(async move |app, cx| {
                cx.background_executor().timer(SETTLE).await;
                let _ = app.update(cx, |app, cx| app.save_cameras(cx));
            }));
        }
    }

    pub(super) fn note_cameras(
        &mut self,
        folder: &DesktopWorkspace,
        canvas: &Entity<WorkspaceCanvas>,
        cx: &Context<Self>,
    ) -> bool {
        let places = canvas.read(cx).camera_places();
        if self.cameras.of(folder) == places {
            return false;
        }
        let mut all = self.snapshot.canvas_cameras.of(folder);
        all.extend(self.cameras.of(folder));
        all.extend(places);
        self.cameras.keep(folder, all)
    }

    /// Writes what changed, over what the device already keeps.
    pub(super) fn save_cameras(&mut self, cx: &mut Context<Self>) {
        self.camera_save = None;
        let mut saved = self.snapshot.canvas_cameras.clone();
        self.cameras.merge_into(&mut saved);
        if saved != self.saved_cameras {
            self.saved_cameras = saved.clone();
            self.request(Request::SaveCanvasCameras(saved), cx);
        }
    }
}
