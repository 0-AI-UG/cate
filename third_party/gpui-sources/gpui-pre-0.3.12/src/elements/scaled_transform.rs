use crate::{Bounds, Pixels, Point, ScaledPixels, point, px};
use std::{cell::Cell, rc::Rc};

/// How the content being drawn lies in the window, see [`crate::scaled`]: a
/// place in it times the scale, plus an origin, is the place in the window.
///
/// The origin and the scale are shared with everything drawn with it, so that
/// content which only moves or grows keeps its elements, listeners and hitboxes.
#[derive(Clone, Debug)]
pub struct ElementTransform {
    origin: Option<Rc<ElementOrigin>>,
    /// Whether the content ends where the element that scales it does.
    clipped: bool,
}

/// Where scaled content starts in the content around it.
#[derive(Debug)]
pub(crate) struct ElementOrigin {
    around: ElementTransform,
    /// How much larger than the content around it this is drawn.
    scale: Cell<f32>,
    /// In the pixels of the content around it.
    at: Cell<Point<Pixels>>,
    /// The part of the window the content shows in.
    clip: Cell<Bounds<Pixels>>,
}

impl Default for ElementTransform {
    fn default() -> Self {
        Self::WINDOW
    }
}

impl ElementTransform {
    /// Content drawn straight in the window.
    pub const WINDOW: Self = Self {
        origin: None,
        clipped: false,
    };

    /// How much larger the content is drawn.
    pub fn scale(&self) -> f32 {
        self.origin
            .as_ref()
            .map_or(1., |origin| origin.around.scale() * origin.scale.get())
    }

    /// The window place of a place in the content.
    pub fn to_window(&self, place: Point<Pixels>) -> Point<Pixels> {
        place * self.scale() + self.window_origin()
    }

    /// The place in the content of a window place.
    pub fn from_window(&self, place: Point<Pixels>) -> Point<Pixels> {
        (place - self.window_origin()) / self.scale()
    }

    /// The window area of an area in the content.
    pub fn area_to_window(&self, area: Bounds<Pixels>) -> Bounds<Pixels> {
        Bounds {
            origin: self.to_window(area.origin),
            size: area.size.map(|value| value * self.scale()),
        }
    }

    /// The area in the content of a window area.
    pub fn area_from_window(&self, area: Bounds<Pixels>) -> Bounds<Pixels> {
        Bounds {
            origin: self.from_window(area.origin),
            size: area.size.map(|value| value / self.scale()),
        }
    }

    pub(crate) fn is_window(&self) -> bool {
        self.origin.is_none()
    }

    /// The content that starts at `origin`.
    pub(crate) fn within(origin: Rc<ElementOrigin>) -> Self {
        Self {
            origin: Some(origin),
            clipped: true,
        }
    }

    /// The same place for content that lies over everything, such as a popup.
    pub(crate) fn unclipped(&self) -> Self {
        Self {
            clipped: false,
            ..self.clone()
        }
    }

    /// The part of the window the content shows in. It is no part of the
    /// content's own masks, which stay as they are while the content moves.
    pub(crate) fn clip(&self) -> Option<Bounds<Pixels>> {
        let origin = self.origin.as_ref().filter(|_| self.clipped)?;
        let clip = origin.clip.get();
        Some(match origin.around.clip() {
            Some(around) => clip.intersect(&around),
            None => clip,
        })
    }

    /// Whether the content shows at a window place at all.
    pub(crate) fn shows(&self, place: Point<Pixels>) -> bool {
        self.clip().is_none_or(|clip| clip.contains(&place))
    }

    pub(crate) fn origin_in(&self, kept: Option<Rc<ElementOrigin>>) -> Rc<ElementOrigin> {
        kept.filter(|origin| origin.around.is_same(self))
            .unwrap_or_else(|| {
                Rc::new(ElementOrigin {
                    around: self.clone(),
                    scale: Cell::new(1.),
                    at: Cell::default(),
                    clip: Cell::default(),
                })
            })
    }

    fn is_same(&self, other: &Self) -> bool {
        match (&self.origin, &other.origin) {
            (None, None) => true,
            (Some(one), Some(other)) => Rc::ptr_eq(one, other),
            _ => false,
        }
    }

    fn window_origin(&self) -> Point<Pixels> {
        self.origin.as_ref().map_or_else(Point::default, |origin| {
            origin.around.to_window(origin.at.get())
        })
    }

    pub(crate) fn device_clip(&self, scale_factor: f32) -> Option<Bounds<ScaledPixels>> {
        let clip = self.clip()?;
        let snap = |value: Pixels| ScaledPixels((value.0 * scale_factor).round());
        Some(Bounds::from_corners(
            clip.origin.map(snap),
            clip.bottom_right().map(snap),
        ))
    }

    /// The origin on the device's pixels, which it always lies on.
    pub(crate) fn device_origin(&self, scale_factor: f32) -> Point<ScaledPixels> {
        self.window_origin()
            .map(|value| ScaledPixels((value.0 * scale_factor).round()))
    }
}

impl ElementOrigin {
    pub(crate) fn scale_to(&self, scale: f32) {
        self.scale.set(scale);
    }

    /// Shows the content in `clip`, a part of the window.
    pub(crate) fn clip_to(&self, clip: Bounds<Pixels>) {
        self.clip.set(clip);
    }

    /// Moves the content to `at`, on the nearest whole pixels of the device.
    pub(crate) fn move_to(&self, at: Point<Pixels>, scale_factor: f32) {
        let place = self.around.to_window(at);
        let snapped = point(
            px((place.x.0 * scale_factor).round() / scale_factor),
            px((place.y.0 * scale_factor).round() / scale_factor),
        );
        self.at.set(self.around.from_window(snapped));
    }
}
