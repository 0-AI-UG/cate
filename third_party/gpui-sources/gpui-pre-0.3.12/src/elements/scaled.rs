use crate::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, Refineable as _, Style,
    StyleRefinement, Styled, Window, elements::scaled_transform::ElementOrigin,
};
use std::rc::Rc;

/// Draws `child` as a whole larger or smaller, like a CSS `scale` transform.
///
/// The child is laid out as it is at a scale of 1, so text breaks and truncates
/// the same at every scale, and its glyphs are drawn at their final size.
/// Everything below works in the child's own pixels: bounds, content masks,
/// event positions and [`Window::mouse_position`]. To place something outside
/// the scaled content, use [`Window::element_transform`].
///
/// Its content starts at its own origin: views cached in it stay as they are
/// while it only moves.
pub fn scaled(scale: f32, child: impl IntoElement) -> Scaled {
    Scaled {
        scale,
        offset: Point::default(),
        origin: None,
        resizing: false,
        child: child.into_any_element(),
        style: StyleRefinement::default(),
    }
}

/// An element that scales its child, created with [`scaled`].
pub struct Scaled {
    scale: f32,
    offset: Point<Pixels>,
    origin: Option<Rc<ElementOrigin>>,
    resizing: bool,
    child: AnyElement,
    style: StyleRefinement,
}

impl Scaled {
    /// Says that the scale is changing: until it rests, views cached in the
    /// content show what they drew last, larger or smaller.
    pub fn resizing(mut self, resizing: bool) -> Self {
        self.resizing = resizing;
        self
    }

    /// Moves the child by `offset`, in the child's own pixels.
    pub fn offset(mut self, offset: Point<Pixels>) -> Self {
        self.offset = offset;
        self
    }
}

impl Element for Scaled {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("scaled".into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let around = window.element_transform().clone();
        let origin = window.with_element_state(id.unwrap(), |kept, _| {
            let origin = around.origin_in(kept);
            (Rc::clone(&origin), origin)
        });
        origin.scale_to(self.scale);
        origin.move_to(
            bounds.origin + self.offset * self.scale,
            window.layout_scale_factor(),
        );
        self.origin = Some(Rc::clone(&origin));
        window.draw_scaled(origin, self.resizing, |window| {
            self.child.prepaint_as_root(
                Point::default(),
                bounds
                    .size
                    .map(|value| AvailableSpace::Definite(value / self.scale)),
                window,
                cx,
            );
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin = self.origin.clone().expect("prepainted");
        window.draw_scaled(origin, self.resizing, |window| {
            window.paint_in_element_transform(|window| self.child.paint(window, cx));
        });
    }
}

impl IntoElement for Scaled {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for Scaled {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
