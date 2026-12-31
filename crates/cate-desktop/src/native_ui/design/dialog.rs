//! The keyboard of every dialog drawn over a window (Electron `Modal`): it
//! takes the keyboard when it opens, Tab and Shift-Tab stay inside, and it
//! gives the keyboard back when it goes away.

use gpui_kit::{
    A11ySubtreeBuilder, App, Bounds, Context, Div, Element, ElementId, FocusHandle, Global,
    GlobalElementId, InspectorElementId, LayoutId, Pixels, Role, SharedString, Stateful,
    WeakEntity, WeakFocusHandle, Window, WindowId, base::FocusTrapElement, prelude::*, px,
};
use std::time::{Duration, Instant};

const ENTRANCE: Duration = Duration::from_millis(160);

#[derive(IntoElement)]
pub(in crate::native_ui) struct Dialog {
    id: SharedString,
    card: Stateful<Div>,
}

/// Holds the keyboard in `card`, the dialog `id`, for as long as it is drawn.
pub(in crate::native_ui) fn dialog(id: impl Into<SharedString>, card: Stateful<Div>) -> Dialog {
    Dialog {
        id: id.into(),
        card,
    }
}

impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let held = window.use_keyed_state(self.id.clone(), cx, |window, cx| {
            cx.on_release_in(window, Held::give_back).detach();
            let focus = cx.focus_handle();
            let open = &mut cx.default_global::<Open>().0;
            open.retain(|dialog| dialog.upgrade().is_some());
            open.push(focus.downgrade());
            Held {
                focus,
                opened: false,
                before: None,
                inside: None,
                since: Instant::now(),
            }
        });
        // After this frame, which is the first to know what the dialog holds.
        let drawn = held.downgrade();
        window.defer(cx, move |window, cx| {
            let _ = drawn.update(cx, |held, cx| held.drawn(window, cx));
        });
        // Legacy `modal-card-in`: it fades in and rises 8px over 160ms.
        let mut card = self.card;
        let passed = held.read(cx).since.elapsed().as_secs_f32() / ENTRANCE.as_secs_f32();
        if passed < 1.0 && !cx.reduce_motion() {
            window.request_animation_frame();
            let shown = 1.0 - (1.0 - passed).powi(3);
            card = card.opacity(shown).mt(px(8.0 * (1.0 - shown)));
        }
        modal(card.focus_trap(self.id, &held.read(cx).focus))
    }
}

/// Tells an assistive tool that nothing behind `card` answers (Electron
/// `aria-modal`). GPUI has no method for that on an element.
pub(in crate::native_ui) fn modal<E: Element>(card: E) -> Modal<E> {
    Modal(card)
}

pub(in crate::native_ui) struct Modal<E>(E);

impl<E: Element> IntoElement for Modal<E> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<E: Element> Element for Modal<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.0.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.0.source_location()
    }

    fn a11y_role(&self) -> Option<Role> {
        self.0.a11y_role()
    }

    fn a11y_synthetic_children(
        &mut self,
        prepaint: &mut Self::PrepaintState,
        builder: &mut A11ySubtreeBuilder,
    ) {
        let node = builder.parent_node();
        self.0.write_a11y_info(node);
        node.set_modal();
        self.0.a11y_synthetic_children(prepaint, builder);
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.0.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.0.prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

/// The dialogs on screen, oldest first, and what had the keyboard before each.
#[derive(Default)]
struct Shown(Vec<(WindowId, WeakEntity<Held>, FocusHandle)>);

impl Global for Shown {}

#[derive(Default)]
struct Open(Vec<WeakFocusHandle>);

impl Global for Open {}

/// Whether a dialog of this window has the keyboard.
pub(in crate::native_ui) fn dialog_has_keyboard(window: &Window, cx: &App) -> bool {
    cx.try_global::<Open>().is_some_and(|open| {
        let mut dialogs = open.0.iter().filter_map(WeakFocusHandle::upgrade);
        dialogs.any(|dialog| dialog.contains_focused(window, cx))
    })
}

/// For a window that lost its keyboard place in the frame it just drew: gives
/// it back if a dialog went away with it, else returns false.
pub(in crate::native_ui) fn dialog_gave_back(window: &mut Window, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    let before = cx.try_global::<Shown>().and_then(|shown| {
        let mut gone = shown.0.iter();
        gone.find(|(window, held, _)| *window == id && held.upgrade().is_none())
            .map(|(_, _, before)| before.clone())
    });
    if let Some(before) = &before {
        before.focus(window, cx);
        // GPUI draws no frame for a focus moved while it reports the loss.
        window.defer(cx, |window, _| window.refresh());
    }
    before.is_some()
}

struct Held {
    focus: FocusHandle,
    opened: bool,
    /// What had the keyboard before the dialog took it.
    before: Option<FocusHandle>,
    /// What has it in the dialog, as last drawn. `None` while something
    /// outside has it.
    inside: Option<FocusHandle>,
    since: Instant,
}

impl Held {
    fn drawn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opens = !std::mem::replace(&mut self.opened, true);
        // A field of its own may have the keyboard already.
        if opens && !self.focus.contains_focused(window, cx) {
            self.before = window.focused(cx);
            self.focus.focus(window, cx);
            if let Some(before) = self.before.clone() {
                let shown = (window.window_handle().window_id(), cx.weak_entity(), before);
                cx.default_global::<Shown>().0.push(shown);
            }
        }
        let inside = self.focus.contains_focused(window, cx);
        self.inside = window.focused(cx).filter(|_| inside);
    }

    /// Unless the keyboard went elsewhere meanwhile.
    fn give_back(&mut self, window: &mut Window, cx: &mut App) {
        let shown = &mut cx.default_global::<Shown>().0;
        shown.retain(|(_, held, _)| held.upgrade().is_some());
        let focused = window.focused(cx);
        if focused.is_some() && focused != self.inside {
            return;
        }
        match &self.before {
            Some(before) => before.focus(window, cx),
            // The canvas takes the keyboard when nothing has it.
            None => window.blur(cx),
        }
    }
}
