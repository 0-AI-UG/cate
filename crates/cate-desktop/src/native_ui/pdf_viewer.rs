use super::{
    bind_button_action,
    canvas::{KEYBOARD_CONTEXT, page_key},
    design::{ActiveCateTheme, button, metrics},
    files_session::PdfFilesSnapshot,
    repository::file_path_label,
    worker::{
        BrowserCanvasDemand, BrowserFrameImport, BrowserKeyboardFocus, CanvasDemand, Request,
    },
};
use cate_desktop::{DesktopWorkspace, MacosPageFrameCopy, PdfPageAction};
use cate_model::MAX_BROWSER_VIEWPORT_SIDE;
use cate_protocol::browser_host::MAX_PAGE_SCROLL_DELTA;
use gpui_kit::{
    Bounds, Context, DevicePixels, FocusHandle, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseUpEvent, ObjectFit, Pixels, Point, Render, ScrollEvent, Subscription,
    Window, canvas,
    component::{ActiveTheme, Sizable, input::Copy, spinner::Spinner},
    div,
    prelude::*,
    px, size,
};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::{mpsc, watch};

#[cfg(test)]
mod phase2_desktop_panels_pdf;

pub(super) struct PdfViewer {
    folder: DesktopWorkspace,
    snapshot: Arc<PdfFilesSnapshot>,
    requests: mpsc::Sender<Request>,
    canvas_demand: watch::Sender<CanvasDemand>,
    visual: Rc<RefCell<Visual>>,
    copier: Option<MacosPageFrameCopy>,
    copy_pending: bool,
    pressed: Option<(u64, (u16, u16))>,
    preview_focus: Option<FocusHandle>,
    focus: Option<FocusHandle>,
    keyboard_focus_observers: Option<[Subscription; 3]>,
}

#[derive(Default)]
struct Visual {
    measuring: bool,
    /// Pixels of the page per point of the window, in thousandths.
    scale: Option<u16>,
    generation: u64,
    demand: Option<BrowserCanvasDemand>,
    frame: Option<Frame>,
    failure: Option<Failure>,
    keyboard_focus: Option<Arc<BrowserKeyboardFocus>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    Unavailable,
    Retained,
}

struct Frame {
    demand: BrowserCanvasDemand,
    buffer: CFRetained<CVPixelBuffer>,
    wheel: bool,
    click: bool,
    keyboard: bool,
}

impl Visual {
    fn measure(&mut self, snapshot: &PdfFilesSnapshot, dimensions: Option<(u16, u16)>) {
        let scale = self.scale.unwrap_or(1000);
        match dimensions {
            Some((width, height)) => {
                if self.demand.as_ref().is_some_and(|previous| {
                    (previous.width, previous.height, previous.scale) == (width, height, scale)
                }) {
                    return;
                }
                self.retire_keyboard_focus();
                self.frame = None;
                self.failure = None;
                self.demand = self.generation.checked_add(1).map(|generation| {
                    self.generation = generation;
                    BrowserCanvasDemand {
                        attachment: snapshot.attachment,
                        panel: snapshot.panel(),
                        tab: snapshot.generation,
                        navigation: snapshot.generation,
                        generation,
                        width,
                        height,
                        scale,
                    }
                });
            }
            None => {
                self.retire_keyboard_focus();
                self.demand = None;
                self.frame = None;
                self.failure = None;
            }
        }
    }

    fn retire_keyboard_focus(&mut self) {
        if let Some(focus) = self.keyboard_focus.take() {
            focus.retire();
        }
    }

    fn retry(&mut self, snapshot: &PdfFilesSnapshot, demand: &BrowserCanvasDemand) -> bool {
        if self.failure != Some(Failure::Retained) || self.demand.as_ref() != Some(demand) {
            return false;
        }
        self.measure(snapshot, None);
        true
    }
}

#[derive(Clone, Copy)]
struct Painted {
    bounds: Bounds<Pixels>,
    width: u16,
    height: u16,
    generation: u64,
    wheel: bool,
    click: bool,
    keyboard: bool,
}

impl Painted {
    fn position(self, point: Point<Pixels>) -> Option<(u16, u16)> {
        let offset = point - self.bounds.origin;
        let component = |offset: Pixels, extent: Pixels, limit: u16| {
            let fraction = offset.as_f32() / extent.as_f32();
            (0.0..1.0)
                .contains(&fraction)
                .then(|| (fraction * f32::from(limit)) as u16)
        };
        Some((
            component(offset.x, self.bounds.size.width, self.width)?,
            component(offset.y, self.bounds.size.height, self.height)?,
        ))
    }

    fn wheel_delta(self, pixels: Point<Pixels>) -> (i32, i32) {
        let component = |value: Pixels, extent: Pixels, limit: u16| {
            let delta = -value.as_f32() * f32::from(limit) / extent.as_f32();
            delta.round().clamp(
                -(MAX_PAGE_SCROLL_DELTA as f32),
                MAX_PAGE_SCROLL_DELTA as f32,
            ) as i32
        };
        (
            component(pixels.x, self.bounds.size.width, self.width),
            component(pixels.y, self.bounds.size.height, self.height),
        )
    }
}

fn viewport(bounds: Bounds<Pixels>, scale: f32) -> Option<(u16, u16)> {
    let width = bounds.size.width.as_f32() * scale;
    let height = bounds.size.height.as_f32() * scale;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let limit = f32::from(MAX_BROWSER_VIEWPORT_SIDE);
    let fit = (limit / width.max(height)).min(1.0);
    Some((
        (width * fit).round().clamp(1.0, limit) as u16,
        (height * fit).round().clamp(1.0, limit) as u16,
    ))
}

impl PdfViewer {
    pub fn new(
        folder: DesktopWorkspace,
        snapshot: Arc<PdfFilesSnapshot>,
        requests: mpsc::Sender<Request>,
        canvas_demand: watch::Sender<CanvasDemand>,
    ) -> Self {
        Self {
            folder,
            snapshot,
            requests,
            canvas_demand,
            visual: Rc::new(RefCell::new(Visual::default())),
            copier: None,
            copy_pending: false,
            pressed: None,
            preview_focus: None,
            focus: None,
            keyboard_focus_observers: None,
        }
    }

    pub fn owns_demand(&self, demand: &BrowserCanvasDemand) -> bool {
        self.snapshot.matches_demand(demand)
    }

    pub fn owns_focused_demand(&self, demand: &BrowserCanvasDemand, window: &Window) -> bool {
        self.current_demand(demand.generation).as_ref() == Some(demand)
            && window.is_window_active()
            && self
                .focus
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window))
    }

    fn current_demand(&self, generation: u64) -> Option<BrowserCanvasDemand> {
        let visual = self.visual.borrow();
        let demand = visual.demand.as_ref()?;
        let current = self.canvas_demand.borrow();
        (current.folder.as_ref() == Some(&self.folder)
            && current.pdf.as_ref() == Some(demand)
            && demand.generation == generation)
            .then(|| demand.clone())
    }

    pub fn retire_demand(&mut self) {
        {
            let mut visual = self.visual.borrow_mut();
            visual.measuring = false;
            visual.measure(&self.snapshot, None);
        }
        self.pressed = None;
        self.canvas_demand.send_if_modified(|current| {
            if current.folder.as_ref() == Some(&self.folder)
                && current
                    .pdf
                    .as_ref()
                    .is_some_and(|demand| self.owns_demand(demand))
            {
                current.pdf = None;
                true
            } else {
                false
            }
        });
    }

    pub fn copy_frame(
        &mut self,
        frame: BrowserFrameImport,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let BrowserFrameImport {
            demand,
            import,
            reply,
            ..
        } = frame;
        if self.current_demand(demand.generation).as_ref() != Some(&demand) {
            let _ = reply.send(Ok(import.discard()));
            return;
        }
        if self.copy_pending {
            let _ = reply.send(Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "a PDF frame copy is pending",
            )));
            return;
        }
        let mut copier = match self.copier.take().map_or_else(MacosPageFrameCopy::new, Ok) {
            Ok(copier) => copier,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let wheel = import.supports_wheel_input();
        let click = import.supports_primary_click();
        let keyboard = import.supports_keyboard_input();
        self.copy_pending = true;
        // Complete the GPU operation and return its release even if the pane is removed.
        cx.spawn_in(window, async move |view, cx| {
            let outcome = match copier.copy(import).await {
                Ok((buffer, release)) => {
                    let admitted = view
                        .update_in(cx, |view, window, cx| {
                            view.copy_pending = false;
                            view.copier = Some(copier);
                            if reply.is_closed()
                                || view.current_demand(demand.generation).as_ref() != Some(&demand)
                            {
                                return false;
                            }
                            let mut visual = view.visual.borrow_mut();
                            if !keyboard {
                                visual.retire_keyboard_focus();
                            }
                            visual.failure = None;
                            visual.frame = Some(Frame {
                                demand,
                                buffer,
                                wheel,
                                click,
                                keyboard,
                            });
                            window.on_next_frame(|window, _| window.refresh());
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    Ok(if admitted {
                        release
                    } else {
                        release.discard_copy()
                    })
                }
                Err(error) => {
                    let _ = view.update_in(cx, |view, _, _| view.copy_pending = false);
                    Err(error)
                }
            };
            let _ = reply.send(outcome);
        })
        .detach();
    }

    pub fn unavailable(
        &mut self,
        demand: &BrowserCanvasDemand,
        retained_pdf: bool,
        cx: &mut Context<Self>,
    ) {
        if self.current_demand(demand.generation).as_ref() == Some(demand) {
            let mut visual = self.visual.borrow_mut();
            visual.retire_keyboard_focus();
            visual.frame = None;
            visual.failure = Some(if retained_pdf {
                Failure::Retained
            } else {
                Failure::Unavailable
            });
            cx.notify();
        }
    }
}

impl Drop for PdfViewer {
    fn drop(&mut self) {
        self.retire_demand();
    }
}

impl Render for PdfViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.visual.borrow_mut().measuring = true;
        let focus = self
            .focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let preview_focus = self.preview_focus.get_or_insert_with(|| {
            let preview = cx.focus_handle().tab_stop(false);
            let active = window.is_window_active();
            let trace = super::settings::development_flag("CATE_BROWSER_FRAME_TRACE");
            if trace {
                eprintln!(
                    "[pdf-focus] mount active={active} previous={:?} preview={preview:?} document={focus:?}",
                    window.focused(cx),
                );
            }
            if active {
                // Select the preview before prepaint records the next dispatch
                // tree. The disappearing Files listing then has a successor.
                preview.focus(window, cx);
            }
            if trace {
                let preview = preview.clone();
                let document = focus.clone();
                window.on_next_frame(move |window, cx| {
                    eprintln!(
                        "[pdf-focus] mounted={} active={} current={:?} preview_focused={} document_focused={}",
                        preview.contains(&document, window),
                        window.is_window_active(),
                        window.focused(cx),
                        preview.is_focused(window),
                        document.is_focused(window),
                    );
                });
            }
            preview
        });
        if self.keyboard_focus_observers.is_none() {
            self.keyboard_focus_observers = Some([
                cx.on_focus(&focus, window, |_, window, _| {
                    if super::settings::development_flag("CATE_BROWSER_FRAME_TRACE") {
                        eprintln!(
                            "[pdf-focus] document focused active={}",
                            window.is_window_active()
                        );
                    }
                }),
                cx.on_blur(&focus, window, |view, _, _| {
                    view.pressed = None;
                    view.visual.borrow_mut().retire_keyboard_focus();
                }),
                cx.observe_window_activation(window, |view, window, _| {
                    if !window.is_window_active() {
                        view.pressed = None;
                        view.visual.borrow_mut().retire_keyboard_focus();
                    }
                }),
            ]);
        }
        let path = file_path_label(&self.snapshot.path);
        let (status, keyboard) = {
            let visual = self.visual.borrow();
            let status = if let Some(failure) = visual.failure {
                let retry = visual
                    .demand
                    .clone()
                    .filter(|_| failure == Failure::Retained);
                Some(("PDF rendering is unavailable.", false, retry))
            } else if visual.frame.is_none() {
                Some(("Opening PDF", true, None))
            } else {
                None
            };
            (
                status,
                visual.frame.as_ref().is_some_and(|frame| frame.keyboard),
            )
        };
        let visual = Rc::clone(&self.visual);
        let measuring = Rc::clone(&visual);
        let folder = self.folder.clone();
        let snapshot = Arc::clone(&self.snapshot);
        let demands = self.canvas_demand.clone();
        let painted = Rc::new(Cell::new(None::<Painted>));
        let pressed = Rc::clone(&painted);
        let clicked = Rc::clone(&painted);
        let scrolled = Rc::clone(&painted);
        let copied = Rc::clone(&painted);
        let keyed = Rc::clone(&painted);
        let click_focus = focus.clone();
        let copy_focus = focus.clone();
        let key_focus = focus.clone();
        div()
            .id("workspace-pdf-preview")
            .role(gpui_kit::Role::Group)
            .aria_label("PDF preview")
            .track_focus(preview_focus)
            .tab_group()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("workspace-pdf-path")
                    .aria_value(path.clone())
                    .role(gpui_kit::Role::Label)
                    .flex_none()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(path),
            )
            .child(
                div()
                    .id("workspace-pdf-surface")
                    .role(gpui_kit::Role::Group)
                    .aria_label("PDF document")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .track_focus(&focus)
                    .when(keyboard, |pane| pane.key_context(KEYBOARD_CONTEXT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, _| {
                            view.pressed = pressed.get().and_then(|page| {
                                let point = page.position(event.position)?;
                                ((page.click || page.keyboard)
                                    && window.is_window_active()
                                    && !event.modifiers.modified()
                                    && view.current_demand(page.generation).is_some())
                                .then_some((page.generation, point))
                            });
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseUpEvent, window, cx| {
                            let Some((generation, start)) = view.pressed.take() else {
                                return;
                            };
                            let Some(page) = clicked.get() else { return };
                            if generation != page.generation
                                || event.modifiers.modified()
                                || !window.is_window_active()
                            {
                                return;
                            }
                            let Some(end) = page.position(event.position) else {
                                return;
                            };
                            let Some(demand) = view.current_demand(page.generation) else {
                                return;
                            };
                            if page.keyboard {
                                click_focus.focus(window, cx);
                            }
                            let action =
                                if start.0.abs_diff(end.0).max(start.1.abs_diff(end.1)) >= 3 {
                                    PdfPageAction::Select { start, end }
                                } else {
                                    PdfPageAction::Click(end)
                                };
                            if page.click
                                && view
                                    .requests
                                    .try_send(Request::PdfInteraction {
                                        folder: view.folder.clone(),
                                        demand,
                                        action,
                                    })
                                    .is_ok()
                            {
                                cx.stop_propagation();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|view, _: &MouseUpEvent, _, _| view.pressed = None),
                    )
                    .on_action(cx.listener(move |view, _: &Copy, window, cx| {
                        let demand = copied
                            .get()
                            .filter(|page| {
                                page.keyboard
                                    && window.is_window_active()
                                    && copy_focus.is_focused(window)
                            })
                            .and_then(|page| view.current_demand(page.generation));
                        let Some(demand) = demand else {
                            cx.propagate();
                            return;
                        };
                        let _ = view.requests.try_send(Request::PdfInteraction {
                            folder: view.folder.clone(),
                            demand,
                            action: PdfPageAction::Copy,
                        });
                    }))
                    .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                        let Some(page) = keyed.get() else { return };
                        if !page.keyboard
                            || !window.is_window_active()
                            || !key_focus.is_focused(window)
                        {
                            return;
                        }
                        let stroke = &event.keystroke;
                        if stroke.key == "tab" && stroke.modifiers == gpui_kit::Modifiers::shift() {
                            view.visual.borrow_mut().retire_keyboard_focus();
                            window.focus_prev(cx);
                            cx.stop_propagation();
                            return;
                        }
                        let Some(demand) = view.current_demand(page.generation) else {
                            return;
                        };
                        let Some(key) = page_key(stroke) else { return };
                        let focus = Arc::clone(
                            view.visual
                                .borrow_mut()
                                .keyboard_focus
                                .get_or_insert_with(|| Arc::new(BrowserKeyboardFocus::new())),
                        );
                        if view
                            .requests
                            .try_send(Request::BrowserPageKey {
                                folder: view.folder.clone(),
                                demand,
                                key: key.into(),
                                focus,
                            })
                            .is_ok()
                        {
                            cx.stop_propagation();
                        }
                    }))
                    .on_scroll(cx.listener(move |view, event: &ScrollEvent, window, cx| {
                        let Some(page) = scrolled
                            .get()
                            .filter(|page| page.wheel && window.is_window_active())
                        else {
                            return;
                        };
                        let Some((x, y)) = page.position(event.position) else {
                            return;
                        };
                        let Some(demand) = view.current_demand(page.generation) else {
                            return;
                        };
                        let (delta_x, delta_y) =
                            page.wheel_delta(event.delta.pixel_delta(px(24.0)));
                        if (delta_x != 0 || delta_y != 0)
                            && view
                                .requests
                                .try_send(Request::BrowserPageScroll {
                                    folder: view.folder.clone(),
                                    demand,
                                    x,
                                    y,
                                    delta_x,
                                    delta_y,
                                })
                                .is_ok()
                        {
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        canvas(
                            move |bounds, window, _| {
                                let mut visual = measuring.borrow_mut();
                                if !visual.measuring {
                                    return None;
                                }
                                let page = viewport(bounds, window.layout_scale_factor());
                                visual.scale = page.map(|(width, _)| {
                                    (f32::from(width) / bounds.size.width.as_f32() * 1000.0).round()
                                        as u16
                                });
                                visual.measure(&snapshot, page);
                                demands.send_if_modified(|current| {
                                    if current
                                        .folder
                                        .as_ref()
                                        .is_some_and(|owner| owner != &folder)
                                        || (current.folder.as_ref() == Some(&folder)
                                            && current.pdf == visual.demand)
                                    {
                                        return false;
                                    }
                                    current.folder = Some(folder.clone());
                                    current.pdf.clone_from(&visual.demand);
                                    true
                                });
                                visual.demand.clone()
                            },
                            move |bounds, demand, window, _| {
                                painted.set(None);
                                let visual = visual.borrow();
                                let Some(frame) = &visual.frame else { return };
                                if demand.as_ref() != Some(&frame.demand)
                                    || visual.demand.as_ref() != Some(&frame.demand)
                                {
                                    return;
                                }
                                let frame_id = &frame.demand;
                                let bounds = ObjectFit::Contain.get_bounds(
                                    bounds,
                                    size(
                                        DevicePixels(i32::from(frame_id.width)),
                                        DevicePixels(i32::from(frame_id.height)),
                                    ),
                                );
                                window.paint_surface(bounds, frame.buffer.clone());
                                painted.set(Some(Painted {
                                    bounds,
                                    width: frame_id.width,
                                    height: frame_id.height,
                                    generation: frame_id.generation,
                                    wheel: frame.wheel,
                                    click: frame.click,
                                    keyboard: frame.keyboard,
                                }));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when_some(status, |pane, (message, opening, retry)| {
                        let palette = &cx.cate().app;
                        let muted = palette.text_muted;
                        pane.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .px_4()
                                .when(!opening, |status| {
                                    status.flex_col().bg(palette.surface[4]).text_center()
                                })
                                .when(opening, |status| {
                                    status.child(Spinner::new().with_size(px(14.0)).color(muted))
                                })
                                .child(
                                    div()
                                        .id("workspace-pdf-status")
                                        .role(gpui_kit::Role::Label)
                                        .aria_label(message)
                                        .text_size(px(metrics::TEXT_MD))
                                        .text_color(if opening {
                                            muted
                                        } else {
                                            palette.git_deleted
                                        })
                                        .child(message),
                                )
                                .when_some(retry, |status, demand| {
                                    status.child(bind_button_action(
                                        button("workspace-pdf-retry", "Try Again"),
                                        cx,
                                        move |view, window, cx| {
                                            if view.current_demand(demand.generation).as_ref()
                                                != Some(&demand)
                                                || !view
                                                    .visual
                                                    .borrow_mut()
                                                    .retry(&view.snapshot, &demand)
                                            {
                                                return;
                                            }
                                            view.pressed = None;
                                            window.refresh();
                                            cx.notify();
                                        },
                                    ))
                                }),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::file_rpc::FilePath;
    use gpui_kit::point;

    #[test]
    fn pdf_viewport_retires_its_demand_across_resize_and_hide() {
        let snapshot = PdfFilesSnapshot {
            generation: 7,
            attachment: 3,
            path: FilePath::Utf8("report.pdf".into()),
        };
        let mut visual = Visual::default();
        visual.measure(&snapshot, Some((900, 700)));
        let first = visual.demand.clone().unwrap();
        assert!(snapshot.matches_demand(&first));
        visual.measure(&snapshot, Some((900, 700)));
        assert_eq!(visual.demand.as_ref(), Some(&first));
        visual.measure(&snapshot, Some((901, 700)));
        assert_eq!(
            visual.demand.as_ref().unwrap().generation,
            first.generation + 1
        );
        visual.measure(&snapshot, None);
        assert!(visual.demand.is_none());
        visual.measure(&snapshot, Some((900, 700)));
        assert_eq!(visual.demand.unwrap().generation, first.generation + 2);
    }

    #[test]
    fn pdf_retry_renews_only_the_failed_viewport_of_a_retained_capture() {
        let snapshot = PdfFilesSnapshot {
            generation: 7,
            attachment: 3,
            path: FilePath::Utf8("report.pdf".into()),
        };
        let dimensions = Some((900, 700));
        let mut visual = Visual::default();
        visual.measure(&snapshot, dimensions);
        let failed = visual.demand.clone().unwrap();
        visual.failure = Some(Failure::Unavailable);
        assert!(!visual.retry(&snapshot, &failed));
        visual.failure = Some(Failure::Retained);
        assert!(visual.retry(&snapshot, &failed));
        assert!(visual.demand.is_none());
        assert!(visual.failure.is_none());
        visual.measure(&snapshot, dimensions);
        let retried = visual.demand.clone().unwrap();
        assert_eq!(
            retried,
            BrowserCanvasDemand {
                generation: failed.generation + 1,
                ..failed.clone()
            }
        );
        visual.failure = Some(Failure::Retained);
        assert!(!visual.retry(&snapshot, &failed));
        assert_eq!(visual.demand.as_ref(), Some(&retried));
    }

    #[test]
    fn pdf_scroll_is_scoped_to_the_painted_viewport() {
        let page = Painted {
            bounds: Bounds::new(point(px(10.0), px(20.0)), size(px(200.0), px(100.0))),
            width: 400,
            height: 200,
            generation: 1,
            wheel: true,
            click: true,
            keyboard: true,
        };
        assert_eq!(page.position(point(px(110.0), px(70.0))), Some((200, 100)));
        assert_eq!(page.position(point(px(210.0), px(70.0))), None);
        assert_eq!(page.wheel_delta(point(px(0.0), px(-24.0))), (0, 48));
    }
}
