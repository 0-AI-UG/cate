use crate::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, Refineable as _, Style,
    StyleRefinement, Styled, Window,
};

/// Draws `child` as a whole larger or smaller, like a CSS `scale` transform.
///
/// The child is laid out as it is at a scale of 1, so text breaks and truncates
/// the same at every scale, and its glyphs are drawn at their final size.
/// Everything below works in the child's own pixels: bounds, content masks,
/// event positions and [`Window::mouse_position`]. To place something outside
/// the scaled content, multiply by [`Window::element_scale`].
pub fn scaled(scale: f32, child: impl IntoElement) -> Scaled {
    Scaled {
        scale,
        offset: Point::default(),
        child: child.into_any_element(),
        style: StyleRefinement::default(),
    }
}

/// An element that scales its child, created with [`scaled`].
pub struct Scaled {
    scale: f32,
    offset: Point<Pixels>,
    child: AnyElement,
    style: StyleRefinement,
}

impl Scaled {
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
        None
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bounds = bounds.map(|value| value / self.scale);
        window.draw_scaled(self.scale, |window| {
            self.child.prepaint_as_root(
                bounds.origin + self.offset,
                bounds.size.map(AvailableSpace::Definite),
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
        window.draw_scaled(self.scale, |window| self.child.paint(window, cx));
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
