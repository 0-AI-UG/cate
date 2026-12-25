//! Areas as geometry: which one a rectangle is in, and what lies in one.
//! It follows from position and is never stored.

use crate::{AreaId, CanvasArea, Point, Rect};
use std::{cmp::Ordering, collections::BTreeMap};

type Areas = BTreeMap<AreaId, CanvasArea>;
type Listed<'a> = (&'a AreaId, &'a CanvasArea);

fn size(rect: Rect) -> f64 {
    rect.width * rect.height
}

/// Areas in drawing order: larger ones first, so a nested area is on top, and
/// of the same size older ones first.
pub fn largest_first(areas: &Areas) -> Vec<(&AreaId, &CanvasArea)> {
    let mut all: Vec<_> = areas.iter().collect();
    all.sort_by(|a, b| below(*a, *b));
    all
}

/// How two areas lie on each other, the lower one first.
fn below(a: Listed, b: Listed) -> Ordering {
    let sizes = size(b.1.rect).total_cmp(&size(a.1.rect));
    sizes.then_with(|| (a.1.creation, a.0).cmp(&(b.1.creation, b.0)))
}

/// The smallest area that contains `point`; of two alike the newer one.
pub fn area_at(areas: &Areas, point: Point) -> Option<&AreaId> {
    smallest(areas.iter().filter(|(_, area)| area.rect.holds(point)))
}

fn smallest<'a>(areas: impl Iterator<Item = Listed<'a>>) -> Option<&'a AreaId> {
    areas.max_by(|a, b| below(*a, *b)).map(|(id, _)| id)
}

/// The area a panel, note or skill at `rect` is in: the one that holds its
/// center.
pub fn area_of_rect(areas: &Areas, rect: Rect) -> Option<&AreaId> {
    area_at(areas, rect.center())
}

/// The area an area sits in: the smallest larger one that holds its center.
pub fn parent_area<'a>(areas: &'a Areas, area: &AreaId) -> Option<&'a AreaId> {
    let own = areas.get(area)?.rect;
    smallest(
        areas
            .iter()
            .filter(|(_, other)| size(other.rect) > size(own) && other.rect.holds(own.center())),
    )
}

/// `area` and all areas around it, from the inside out. Each is larger than
/// the one before, so it ends.
pub fn area_chain<'a>(
    areas: &'a Areas,
    area: Option<&'a AreaId>,
) -> impl Iterator<Item = &'a AreaId> {
    std::iter::successors(area, |area| parent_area(areas, area))
}

/// Whether `area` is `ancestor` or lies inside it, through nested areas.
pub fn is_within_area(areas: &Areas, area: Option<&AreaId>, ancestor: &AreaId) -> bool {
    area_chain(areas, area).any(|id| id == ancestor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn areas() -> Areas {
        [
            ("outer", [0.0, 0.0, 1000.0, 1000.0]),
            ("inner", [100.0, 100.0, 300.0, 300.0]),
            ("deeper", [150.0, 150.0, 100.0, 100.0]),
            ("apart", [2000.0, 0.0, 300.0, 300.0]),
        ]
        .into_iter()
        .map(|(id, [x, y, width, height])| {
            let area = CanvasArea {
                rect: Rect {
                    x,
                    y,
                    width,
                    height,
                },
                title: id.into(),
                color: None,
                worktree: None,
                creation: 0,
            };
            (AreaId::new(id).unwrap(), area)
        })
        .collect()
    }

    #[test]
    fn a_point_is_in_the_smallest_area_around_it() {
        let areas = areas();
        let at = |x, y| area_at(&areas, Point { x, y }).map(AreaId::as_str);
        assert_eq!(at(200.0, 200.0), Some("deeper"));
        assert_eq!(at(350.0, 350.0), Some("inner"));
        assert_eq!(at(900.0, 900.0), Some("outer"));
        assert_eq!(at(1500.0, 0.0), None);
        // A thing is where its center is.
        let wide = Rect {
            x: -500.0,
            y: 300.0,
            width: 2000.0,
            height: 10.0,
        };
        assert_eq!(area_of_rect(&areas, wide).unwrap().as_str(), "outer");
    }

    #[test]
    fn areas_nest_by_size_and_position() {
        let areas = areas();
        let id = |id: &str| AreaId::new(id).unwrap();
        let parent = |of: &str| parent_area(&areas, &id(of)).map(AreaId::as_str);
        assert_eq!(parent("deeper"), Some("inner"));
        assert_eq!(parent("inner"), Some("outer"));
        assert_eq!(parent("outer"), None);
        assert!(is_within_area(&areas, Some(&id("deeper")), &id("outer")));
        assert!(!is_within_area(&areas, Some(&id("apart")), &id("outer")));
        let order: Vec<_> = largest_first(&areas)
            .into_iter()
            .map(|(id, _)| id.as_str())
            .collect();
        assert_eq!(order, ["outer", "apart", "inner", "deeper"]);
    }

    #[test]
    fn of_areas_of_one_size_the_newer_one_is_on_top() {
        let mut areas = areas();
        let id = |id: &str| AreaId::new(id).unwrap();
        // Its ID sorts before the other's.
        let newer = CanvasArea {
            creation: 7,
            ..areas[&id("inner")].clone()
        };
        areas.insert(id("a-newer"), newer);
        let at = Point { x: 350.0, y: 350.0 };
        assert_eq!(area_at(&areas, at), Some(&id("a-newer")));
        let order = largest_first(&areas).into_iter().map(|(id, _)| id.as_str());
        let order: Vec<_> = order.collect();
        assert_eq!(order, ["outer", "apart", "inner", "a-newer", "deeper"]);
    }
}
