//! What the person drags from one place of a page to another. It does not
//! leave the page.
use super::super::Page;
use cef::{
    BrowserHost, DragData, DragOperationsMask, ImplBrowserHost, ImplDragData, MouseEvent,
    sys::cef_drag_operations_mask_t as Operations,
};

pub(super) struct Dragged {
    data: DragData,
    allowed: DragOperationsMask,
    /// What the place under the pointer would do with it.
    offered: DragOperationsMask,
    entered: bool,
}

fn none() -> DragOperationsMask {
    Operations::DRAG_OPERATION_NONE.into()
}

impl Page {
    pub(in super::super) fn drag_started(
        &self,
        data: &DragData,
        allowed: DragOperationsMask,
    ) -> bool {
        let Some(data) = ImplDragData::clone(data) else {
            return false;
        };
        // A page gets no file it did not ask the person for.
        data.reset_file_contents();
        self.keys.borrow_mut().dragged = Some(Dragged {
            data,
            allowed,
            offered: none(),
            entered: false,
        });
        true
    }

    pub(in super::super) fn drag_offered(&self, operation: DragOperationsMask) {
        let mut keys = self.keys.borrow_mut();
        if let Some(dragged) = &mut keys.dragged {
            dragged.offered = operation;
        }
        if let Some(dropping) = &mut keys.dropping {
            dropping.offered = operation;
        }
    }

    pub(super) fn drag_to(&self, host: &BrowserHost, at: &MouseEvent) -> bool {
        let (enters, allowed) = {
            let mut keys = self.keys.borrow_mut();
            let Some(dragged) = &mut keys.dragged else {
                return false;
            };
            let enters = !std::mem::replace(&mut dragged.entered, true);
            (
                enters.then(|| ImplDragData::clone(&dragged.data)),
                dragged.allowed,
            )
        };
        if let Some(mut data) = enters.flatten() {
            host.drag_target_drag_enter(Some(&mut data), Some(at), allowed);
        }
        host.drag_target_drag_over(Some(at), allowed);
        true
    }

    pub(super) fn drop_at(&self, host: &BrowserHost, at: &MouseEvent) -> bool {
        if !self.drag_to(host, at) {
            return false;
        }
        let dragged = self.keys.borrow_mut().dragged.take();
        let offered = dragged.map_or_else(none, |dragged| dragged.offered);
        if offered == none() {
            host.drag_target_drag_leave();
        } else {
            host.drag_target_drop(Some(at));
        }
        host.drag_source_ended_at(at.x, at.y, offered);
        host.drag_source_system_drag_ended();
        true
    }
}
