//! Selecting and copying the text of a diff. One side of a diff is one
//! selection, so a drag through it takes its lines with their breaks, and not
//! the numbers, signs or the other side.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, HitboxBehavior,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, SharedString, TextLayout, Window,
    base::{
        TextSelectionHandle, TextSelectionRegistration, TextSelectionRun, TextSelectionScopeId,
        Theme,
    },
    fill, point, size,
};

/// The text of one line of a diff and where it is laid out.
pub(super) struct Line {
    /// 0 for the only or the old side, 1 for the new side of a split diff.
    pub side: usize,
    pub text: SharedString,
    pub layout: TextLayout,
}

#[derive(Clone)]
pub(super) struct Side {
    handle: TextSelectionHandle,
    scope: TextSelectionScopeId,
    /// What copying gives: the selected pieces, a line each.
    copy: Rc<RefCell<String>>,
}

/// `lines` as they show, with their text made selectable.
pub(super) struct SelectableDiff {
    pub id: ElementId,
    pub split: bool,
    pub lines: Vec<Line>,
    pub content: AnyElement,
}

impl IntoElement for SelectableDiff {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for SelectableDiff {
    type RequestLayoutState = Vec<Side>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Vec<Side>) {
        let count = if self.split { 2 } else { 1 };
        let sides = window.with_element_state(
            id.expect("a selectable diff has an id"),
            |kept: Option<Vec<Side>>, window| {
                let sides = kept
                    .filter(|sides| sides.len() == count)
                    .unwrap_or_else(|| {
                        (0..count)
                            .map(|_| {
                                let handle = TextSelectionHandle::new(String::new(), cx);
                                let copy = Rc::new(RefCell::new(String::new()));
                                let copied = Rc::clone(&copy);
                                handle.copy_with(move |_| copied.borrow().clone(), cx);
                                // A drag changes the selection without a frame of
                                // its own.
                                handle.refresh_window_on_change(window, cx).detach();
                                Side {
                                    handle,
                                    scope: TextSelectionScopeId::new(),
                                    copy,
                                }
                            })
                            .collect()
                    });
                (sides.clone(), sides)
            },
        );
        (self.content.request_layout(window, cx), sides)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        sides: &mut Vec<Side>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.content.prepaint(window, cx);
        let width = bounds.size.width / sides.len() as f32;
        for (index, side) in sides.iter().enumerate() {
            let area = Bounds::new(
                point(bounds.origin.x + width * index as f32, bounds.origin.y),
                size(width, bounds.size.height),
            );
            let hitbox = window.insert_hitbox(area, HitboxBehavior::Normal);
            let registration = TextSelectionRegistration::new(hitbox, area)
                .with_scope(side.scope)
                .with_document_order(index as u64)
                .with_text_bounds(vec![area])
                .with_rendered_element(&side.handle, window, cx);
            side.handle.register(registration, window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        sides: &mut Vec<Side>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // The lines know where their text is only once they are painted.
        self.content.paint(window, cx);
        let color = Theme::global(cx).tokens.colors.selection.opacity(0.4);
        for (index, side) in sides.iter().enumerate() {
            let lines: Vec<_> = self
                .lines
                .iter()
                .filter(|line| line.side == index)
                .collect();
            let runs: Vec<_> = lines
                .iter()
                .enumerate()
                .map(|(order, line)| {
                    let bounds = line.layout.bounds();
                    TextSelectionRun::new(line.text.clone(), line.layout.clone(), bounds)
                        .with_document_order(order as u64)
                })
                .collect();
            let projection = side.handle.update_runs(&runs, cx);
            let ranges = projection.ranges();
            let first = ranges.iter().position(Option::is_some);
            let last = ranges.iter().rposition(Option::is_some);
            *side.copy.borrow_mut() = match (first, last) {
                (Some(first), Some(last)) => (first..=last)
                    .map(|line| match &ranges[line] {
                        Some(range) => &lines[line].text[range.clone()],
                        None => "",
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            for (line, range) in lines.iter().zip(ranges) {
                let Some(range) = range else { continue };
                let (Some(start), Some(end)) = (
                    line.layout.position_for_index(range.start),
                    line.layout.position_for_index(range.end),
                ) else {
                    continue;
                };
                let area = line.layout.bounds();
                let height = line.layout.line_height();
                let mut quad = |from: Point<Pixels>, to: Point<Pixels>| {
                    window.paint_quad(fill(Bounds::from_corners(from, to), color));
                };
                if start.y == end.y {
                    quad(start, point(end.x, end.y + height));
                } else {
                    // A wrapped line: to the end, the rows between, from the start.
                    quad(start, point(area.right(), start.y + height));
                    quad(
                        point(area.left(), start.y + height),
                        point(area.right(), end.y),
                    );
                    quad(point(area.left(), end.y), point(end.x, end.y + height));
                }
            }
        }
    }
}
