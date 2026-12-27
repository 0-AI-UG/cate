//! Where the app puts something new (`MobilePlacement`): at a spot the person
//! picked, centred near a point or where there is room. The spots are the ones
//! the desktop offers; the app only draws them.

use super::map::AppRect;
use cate_model::{
    CanvasArea, CanvasId, CanvasNote, CanvasSkill, Document, PanelId, PanelKind, PanelSize,
    PlacementSubject, Point, Rect, RelationEnd, canvas, canvas::RegionGrowth,
};
use serde::{Deserialize, Serialize};

/// `MobilePlacement`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Placement {
    pub(super) canvas_panel_id: String,
    pub(super) point: Option<Point>,
    pub(super) spot: Option<Spot>,
    #[serde(default)]
    pub(super) take_area: bool,
}

/// `MobileSpot`, which the app hands back as it got it.
#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Spot {
    pub(super) rect: AppRect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) grows: Option<Growth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) area: Option<AppRect>,
}

/// The areas that grow for a spot, from the inside out: the first, and those
/// around it.
#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Growth {
    region: Region,
    to: Region,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    around: Vec<Grown>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Grown {
    region: Region,
    to: Region,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
struct Region {
    origin: Point,
    size: Size,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}

impl From<Rect> for Region {
    fn from(rect: Rect) -> Self {
        Self {
            origin: Point {
                x: rect.x,
                y: rect.y,
            },
            size: Size {
                width: rect.width,
                height: rect.height,
            },
        }
    }
}

impl From<Region> for Rect {
    fn from(Region { origin, size }: Region) -> Self {
        Rect {
            x: origin.x,
            y: origin.y,
            width: size.width,
            height: size.height,
        }
    }
}

impl Growth {
    fn of(grows: &[RegionGrowth]) -> Option<Self> {
        let (first, around) = grows.split_first()?;
        Some(Self {
            region: first.region.into(),
            to: first.to.into(),
            around: around
                .iter()
                .map(|grown| Grown {
                    region: grown.region.into(),
                    to: grown.to.into(),
                })
                .collect(),
        })
    }

    pub(super) fn regions(&self) -> Vec<RegionGrowth> {
        let first = RegionGrowth {
            region: self.region.into(),
            to: self.to.into(),
        };
        let around = self.around.iter().map(|grown| RegionGrowth {
            region: grown.region.into(),
            to: grown.to.into(),
        });
        std::iter::once(first).chain(around).collect()
    }
}

/// `PlacementSubject` as the app names it.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum Subject {
    Panel {
        #[serde(rename = "type")]
        kind: PanelKind,
    },
    Note,
    Skill,
    Area,
}

impl Subject {
    fn placed(&self) -> PlacementSubject {
        match *self {
            Self::Panel { kind } => PlacementSubject::Panel(kind),
            Self::Note | Self::Skill => PlacementSubject::Brief,
            Self::Area => PlacementSubject::Area,
        }
    }

    /// The size something new has until the person or its area says otherwise.
    fn size(&self) -> PanelSize {
        let origin = Point { x: 0.0, y: 0.0 };
        let rect = match *self {
            Self::Panel { kind } => return kind.definition().default_size,
            Self::Note => CanvasNote::new_rect(origin),
            Self::Skill => CanvasSkill::new_rect(origin),
            Self::Area => CanvasArea::new_rect(origin, []),
        };
        PanelSize {
            width: rect.width,
            height: rect.height,
        }
    }
}

/// The canvas a canvas panel shows.
pub(super) fn canvas_of<'a>(document: &'a Document, panel: &str) -> Option<&'a CanvasId> {
    let panel = PanelId::new(panel).ok()?;
    let canvas = document.panels.get(&panel)?.canvas.as_ref()?;
    document.canvases.contains_key(canvas).then_some(canvas)
}

/// What is new belongs to the panel that opens it, else to nothing: the phone
/// has no selection.
fn origins(source: Option<&str>) -> Vec<RelationEnd> {
    let source = source.and_then(|source| PanelId::new(source).ok());
    source
        .map(|id| RelationEnd::Panel { id })
        .into_iter()
        .collect()
}

fn spot(
    document: &Document,
    canvas: &CanvasId,
    subject: &Subject,
    rect: Rect,
    grows: &[RegionGrowth],
    source: Option<&str>,
) -> Spot {
    // Only what the person adds gets an area suggested, not what a panel opens.
    let area = (source.is_none() && !matches!(subject, Subject::Area))
        .then(|| document.suggest_area(canvas, rect, &[]))
        .flatten();
    Spot {
        rect: rect.into(),
        grows: Growth::of(grows),
        area: area.map(Into::into),
    }
}

/// `MobilePlacementPlan`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Plan {
    Place(Spot),
    Pick(Vec<Spot>),
}

/// How a new `subject` gets its spot on the canvas `panel` shows, for the part
/// of it on screen; none without that canvas.
pub(super) fn plan(
    document: &Document,
    panel: &str,
    subject: &Subject,
    visible: Rect,
    source: Option<&str>,
) -> Option<Plan> {
    let id = canvas_of(document, panel)?;
    let placing = document.placing(id, subject.placed(), &origins(source));
    let context = canvas::PlacementContext {
        view: Some(visible),
        hints: placing.hints,
        fixed_size: !matches!(subject, Subject::Panel { .. }),
        ..Default::default()
    };
    let offered = canvas::plan_placement(
        &placing.space,
        subject.size(),
        &context,
        canvas::MAX_PLACEMENTS,
    );
    let spot = |found: canvas::Spot| spot(document, id, subject, found.rect, &found.grows, source);
    Some(match offered {
        canvas::PlacementPlan::Place(found) => Plan::Place(spot(found)),
        canvas::PlacementPlan::Pick(found) => Plan::Pick(found.into_iter().map(spot).collect()),
    })
}

/// The spot at `point`, when the person points anywhere instead.
pub(super) fn free_spot(
    document: &Document,
    panel: &str,
    subject: &Subject,
    point: Point,
    source: Option<&str>,
) -> Option<Spot> {
    let id = canvas_of(document, panel)?;
    let placing = document.placing(id, subject.placed(), &origins(source));
    let size = subject.size();
    let desired = Point {
        x: point.x - size.width / 2.0,
        y: point.y - size.height / 2.0,
    };
    let at = match subject {
        // A region goes on the grid, over what is there.
        Subject::Area => {
            let grid = |value: f64| {
                (value / canvas::CANVAS_GRID_SIZE + 0.5).floor() * canvas::CANVAS_GRID_SIZE
            };
            Point {
                x: grid(desired.x),
                y: grid(desired.y),
            }
        }
        _ => canvas::nudge_to_free(&placing.space, size, desired),
    };
    let rect = Rect {
        x: at.x,
        y: at.y,
        width: size.width,
        height: size.height,
    };
    Some(spot(document, id, subject, rect, &[], source))
}
