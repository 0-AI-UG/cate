//! The first-run tour (Electron `app/onboarding`): a few cards, some anchored
//! to a piece of the shell (canvas, toolbar, palette) with the rest of the
//! window dimmed around it. It shows once the device's shell state is read,
//! `onboardingCompleted` is unset and a canvas is on screen; Help › Show
//! Tutorial and the palette replay it. Finishing or skipping persists
//! completion.
//!
//! Anchored steps read the bounds their targets recorded while painting the
//! previous frame; an anchored step whose target is not on screen falls back
//! to a centered card, so the tour never breaks.

use super::{
    Screen, WorkspacesView, bind_button_action,
    design::{self, ActiveCateTheme, Glyph, metrics::DIALOG_TOP},
    worker::Request,
};
use crate::native_ui::design::ui_px;
use gpui_kit::{
    AnyElement, App, Bounds, Context, FontWeight, HighlightStyle, IntoElement, KeyDownEvent,
    ParentElement, Pixels, Role, StyledText, Window, canvas, div, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

/// The part of the shell a step spotlights.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Target {
    Canvas,
    /// The canvas toolbar.
    Toolbar,
    Palette,
    /// The sidebar's button that shares this computer.
    Share,
}

pub(super) struct Step {
    pub id: &'static str,
    pub title: &'static str,
    /// Plain text with `**bold**` segments.
    pub body: &'static str,
    /// `None` shows a centered card.
    pub target: Option<Target>,
    /// Hug large containers exactly instead of padding around them.
    pub tight: bool,
    /// Holds the command palette open while the step shows.
    pub opens_palette: bool,
    /// The larger finale card.
    pub hero: bool,
}

/// Keys as this platform writes them.
const CANVAS_BODY: &str = if cfg!(target_os = "macos") {
    "Drag panels to arrange them. Pan with two fingers and zoom with ⌘ + scroll."
} else {
    "Drag panels to arrange them. Pan with two fingers and zoom with Ctrl + scroll."
};
const PALETTE_BODY: &str = if cfg!(target_os = "macos") {
    "Press ⌘K to find files, panels, and commands."
} else {
    "Press Ctrl+K to find files, panels, and commands."
};
const DONE_BODY: &str = if cfg!(target_os = "macos") {
    "Replay this tour with **⌘K → “Show Tutorial”**."
} else {
    "Replay this tour with **Ctrl+K → “Show Tutorial”**."
};

/// The tour's steps (Electron `ONBOARDING_STEPS`).
pub(super) const STEPS: [Step; 5] = [
    Step {
        id: "canvas",
        title: "Your infinite canvas",
        body: CANVAS_BODY,
        target: Some(Target::Canvas),
        tight: true,
        opens_palette: false,
        hero: false,
    },
    Step {
        id: "toolbar",
        title: "Add anything",
        body: "Open panels from the toolbar, or drag them onto the canvas.",
        target: Some(Target::Toolbar),
        tight: false,
        opens_palette: false,
        hero: false,
    },
    Step {
        id: "palette",
        title: "One shortcut for everything",
        body: PALETTE_BODY,
        target: Some(Target::Palette),
        tight: false,
        opens_palette: true,
        hero: false,
    },
    Step {
        id: "phone",
        title: "Take it with you",
        body: "Connect your phone or another computer to follow your agents from there.",
        target: Some(Target::Share),
        tight: false,
        opens_palette: false,
        hero: false,
    },
    Step {
        id: "done",
        title: "You’re all set",
        body: DONE_BODY,
        target: None,
        tight: false,
        opens_palette: false,
        hero: true,
    },
];

/// The card's buttons, as their accessible names (legacy aria labels).
pub(super) const NEXT: &str = "Next";
pub(super) const PREVIOUS: &str = "Previous";
pub(super) const SKIP: &str = "Skip tour";
pub(super) const FINISH: &str = "Get started";

const SPOTLIGHT_PAD: f32 = 8.0;
const CARD_WIDTH: f32 = 340.0;
const HERO_WIDTH: f32 = 420.0;
const CARD_GAP: f32 = 16.0;
const EDGE_MARGIN: f32 = 4.0;

/// Where a target was painted: the bounds the last render used and the
/// bounds measured while painting since.
#[derive(Clone, Default)]
pub(super) struct Anchor(Rc<(PaintedBounds, PaintedBounds)>);

type PaintedBounds = Cell<Option<Bounds<Pixels>>>;

impl Anchor {
    /// An invisible element filling its (positioned) parent that records
    /// the parent's bounds.
    pub(super) fn track(&self) -> impl IntoElement + use<> {
        let anchor = self.clone();
        canvas(
            move |bounds, _, _| anchor.0.1.set(Some(bounds)),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// The bounds measured in the previous frame, now the shown ones.
    fn take(&self) -> Option<Bounds<Pixels>> {
        let measured = self.0.1.take();
        self.0.0.set(measured);
        measured
    }

    fn settled(&self) -> bool {
        self.0.0.get() == self.0.1.get()
    }
}

/// The tour's place: `None` while it does not show.
#[derive(Default)]
pub(super) struct Tour {
    step: Option<usize>,
    canvas: Anchor,
    palette: Anchor,
    share: Anchor,
}

/// What a card button does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Move {
    Next,
    Back,
    Skip,
}

impl Tour {
    pub(super) fn step(&self) -> Option<&'static Step> {
        self.step.map(|index| &STEPS[index])
    }

    /// Shows the first step.
    pub(super) fn start(&mut self) {
        self.step = Some(0);
    }

    /// Automatically opens the tour once the device's shell state is loaded.
    fn start_for_device(&mut self, state: Option<&cate_desktop::DesktopUiState>) {
        if state.is_some_and(|state| !state.onboarding_completed) {
            self.start();
        }
    }

    /// Moves through the steps; `true` when the tour ends (completed or
    /// skipped), which persists completion.
    pub(super) fn apply(&mut self, change: Move) -> bool {
        let Some(step) = self.step else {
            return false;
        };
        self.step = match change {
            Move::Next if step + 1 < STEPS.len() => Some(step + 1),
            Move::Back => Some(step.saturating_sub(1)),
            Move::Next | Move::Skip => None,
        };
        self.step.is_none()
    }

    /// Records the canvas area (the shown workspace's canvas element).
    pub(super) fn track_canvas(&self) -> Option<impl IntoElement + use<>> {
        self.step.map(|_| self.canvas.track())
    }

    /// Records the share button.
    pub(super) fn track_share(&self) -> Option<impl IntoElement + use<>> {
        self.step.map(|_| self.share.track())
    }

    /// Records the command palette's card.
    pub(super) fn track_palette(&self) -> Option<impl IntoElement + use<>> {
        self.step.map(|_| self.palette.track())
    }
}

/// A spotlight or card rectangle in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Area {
    fn of(bounds: Bounds<Pixels>) -> Option<Self> {
        let area = Self {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
        };
        (area.width > 0.0 || area.height > 0.0).then_some(area)
    }
}

/// Where the card sits: left, and top or bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Placement {
    pub left: f32,
    pub top: Option<f32>,
    pub bottom: Option<f32>,
}

/// Places the card beside the spotlight on the side with the most room,
/// clamped to the window (legacy `cardPosition`).
pub(super) fn card_position(
    spot: Option<Area>,
    pad: f32,
    card_width: f32,
    (vw, vh): (f32, f32),
) -> Placement {
    let clamp_x = |x: f32| x.min(vw - card_width - 12.0).max(12.0);
    let clamp_y = |y: f32| y.min(vh - 240.0).max(12.0);
    let at = |left, top| Placement {
        left,
        top: Some(top),
        bottom: None,
    };
    let Some(rect) = spot else {
        // Where every dialog sits.
        return at((vw - card_width) / 2.0, vh * DIALOG_TOP);
    };
    let (left, top) = (rect.x - pad, rect.y - pad);
    let (right, bottom) = (rect.x + rect.width + pad, rect.y + rect.height + pad);
    if vw - right >= card_width + CARD_GAP {
        return at(clamp_x(right + CARD_GAP), clamp_y(top));
    }
    if left >= card_width + CARD_GAP {
        return at(clamp_x(left - CARD_GAP - card_width), clamp_y(top));
    }
    if vh - bottom >= 240.0 + CARD_GAP {
        let x = left + (right - left - card_width) / 2.0;
        return at(clamp_x(x), bottom + CARD_GAP);
    }
    if right - left >= card_width + 48.0 && bottom - top >= 280.0 {
        // A large spotlight with no room around it: tuck the card into its
        // bottom-right corner.
        let margin = 24.0;
        return Placement {
            left: clamp_x(right - card_width - margin),
            top: None,
            bottom: Some((vh - bottom + margin).max(12.0)),
        };
    }
    at(clamp_x(left), clamp_y(top - CARD_GAP - 220.0))
}

/// The padded spotlight, kept a few pixels inside the window so its whole
/// outline shows (legacy `clampBox`).
pub(super) fn spotlight_box(rect: Area, pad: f32, (vw, vh): (f32, f32)) -> Area {
    let left = (rect.x - pad).max(EDGE_MARGIN);
    let top = (rect.y - pad).max(EDGE_MARGIN);
    let right = (rect.x + rect.width + pad).min(vw - EDGE_MARGIN);
    let bottom = (rect.y + rect.height + pad).min(vh - EDGE_MARGIN);
    Area {
        x: left,
        y: top,
        width: (right - left).max(0.0),
        height: (bottom - top).max(0.0),
    }
}

/// The body without `**` markers, and the byte ranges that were bold.
pub(super) fn bold_spans(body: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let mut plain = String::with_capacity(body.len());
    let mut spans = Vec::new();
    for (index, segment) in body.split("**").enumerate() {
        let start = plain.len();
        plain.push_str(segment);
        if index % 2 == 1 {
            spans.push(start..plain.len());
        }
    }
    (plain, spans)
}

impl WorkspacesView {
    /// The device's shell state arrived: a device that never finished the
    /// tour starts it.
    pub(super) fn start_tour_once(&mut self) {
        self.tour.start_for_device(self.snapshot.ui_state.as_ref());
    }

    /// Help › Show Tutorial (legacy `showTutorial`): completion resets and
    /// the tour shows from its first step.
    pub(super) fn show_tutorial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.tour.step();
        self.tour.start();
        self.save_tour_completion(false, cx);
        self.sync_tour_palette(previous, window, cx);
        cx.notify();
    }

    fn move_tour(&mut self, change: Move, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.tour.step();
        if self.tour.apply(change) {
            self.save_tour_completion(true, cx);
        }
        self.sync_tour_palette(previous, window, cx);
        cx.notify();
    }

    fn save_tour_completion(&mut self, completed: bool, cx: &mut Context<Self>) {
        // Unread state stays untouched rather than replaced by defaults.
        if let Some(mut state) = self.snapshot.ui_state.clone() {
            state.onboarding_completed = completed;
            self.request(Request::SaveUiState(state), cx);
        }
    }

    /// Opens the palette for the step that spotlights it and closes it
    /// again when that step is left.
    fn sync_tour_palette(
        &mut self,
        previous: Option<&'static Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opens = self.tour.step().is_some_and(|step| step.opens_palette);
        if opens && self.palette.is_none() {
            self.toggle_palette(window, cx);
        } else if !opens && previous.is_some_and(|step| step.opens_palette) {
            self.close_palette(window, cx);
        }
    }

    /// Whether the window shows a canvas, which the tour points at.
    pub(super) fn canvas_on_screen(&self, cx: &App) -> bool {
        (self.canvas.as_ref()).is_some_and(|(_, canvas)| canvas.read(cx).canvas_on_screen())
    }

    /// Arrow keys and Return move through the tour, Escape skips it.
    pub(super) fn tour_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tour.step().is_none()
            || !matches!(self.snapshot.screen, Screen::Workspace { .. })
            || !self.canvas_on_screen(cx)
            || event.keystroke.modifiers.modified()
        {
            return;
        }
        // Return presses the button Tab went to.
        let on_button = window.focused(cx).is_some_and(|focus| focus.tab_stop);
        let change = match event.keystroke.key.as_str() {
            "enter" if on_button => return,
            "escape" => Move::Skip,
            "right" | "enter" => Move::Next,
            "left" => Move::Back,
            _ => return,
        };
        cx.stop_propagation();
        self.move_tour(change, window, cx);
    }

    /// The tour over the workspace, or `None` while it does not show.
    pub(super) fn tour_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let index = self.tour.step?;
        let step = &STEPS[index];
        // It waits for a canvas. The canvas view draws after this, so look
        // again while painting.
        if !self.canvas_on_screen(cx) {
            let view = self.canvas.as_ref()?.1.clone();
            return Some(
                canvas(
                    move |_, window, cx| {
                        if view.read(cx).canvas_on_screen() {
                            window.refresh();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_0()
                .into_any_element(),
            );
        }
        let canvas_area = self.tour.canvas.take();
        let palette = self.tour.palette.take();
        let share = self.tour.share.take();
        let toolbar_anchor = self
            .canvas
            .as_ref()
            .map(|(_, canvas)| canvas.read(cx).tour_toolbar());
        let toolbar = toolbar_anchor.as_ref().and_then(Anchor::take);
        let target = step.target.and_then(|target| match target {
            Target::Canvas => canvas_area,
            Target::Toolbar => toolbar,
            Target::Palette => palette,
            Target::Share => share,
        });
        let viewport = window.viewport_size();
        let viewport = (viewport.width.as_f32(), viewport.height.as_f32());
        let spot = target.and_then(Area::of);
        let pad = if step.tight { 0.0 } else { SPOTLIGHT_PAD };
        let card_width = if step.hero { HERO_WIDTH } else { CARD_WIDTH };
        let placement = card_position(spot, pad, card_width, viewport);
        let dim = gpui_kit::hsla(0.0, 0.0, 0.0, 0.45);
        let mut overlay = div().id("onboarding-tour").absolute().inset_0().occlude();
        match spot.map(|spot| spotlight_box(spot, pad, viewport)) {
            Some(spot) => {
                let shade = |x: f32, y: f32, width: f32, height: f32| {
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(width.max(0.0)))
                        .h(px(height.max(0.0)))
                        .bg(dim)
                };
                let (vw, vh) = viewport;
                let bottom = spot.y + spot.height;
                overlay = overlay
                    .child(shade(0.0, 0.0, vw, spot.y))
                    .child(shade(0.0, bottom, vw, vh - bottom))
                    .child(shade(0.0, spot.y, spot.x, spot.height))
                    .child(shade(
                        spot.x + spot.width,
                        spot.y,
                        vw - spot.x - spot.width,
                        spot.height,
                    ))
                    .child(
                        div()
                            .absolute()
                            .left(px(spot.x))
                            .top(px(spot.y))
                            .w(px(spot.width))
                            .h(px(spot.height))
                            .rounded(ui_px(6.0))
                            .border_2()
                            .border_color(gpui_kit::hsla(213.0 / 360.0, 0.94, 0.68, 0.95)),
                    );
            }
            None => {
                overlay = overlay.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.35)),
                )
            }
        }
        let card = self.tour_card(index, step, card_width, cx);
        let card = div()
            .absolute()
            .left(px(placement.left))
            .when_some(placement.top, |card, top| card.top(px(top)))
            .when_some(placement.bottom, |card, bottom| card.bottom(px(bottom)))
            .child(card);
        // The anchors painted this frame differ from the ones shown: draw
        // again so the spotlight follows the live layout.
        let anchors = [&self.tour.canvas, &self.tour.palette, &self.tour.share]
            .into_iter()
            .cloned()
            .chain(toolbar_anchor)
            .collect::<Vec<_>>();
        let settle = canvas(
            move |_, window, _| {
                if !anchors.iter().all(Anchor::settled) {
                    window.refresh();
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_0();
        let overlay = overlay.child(card).child(settle);
        Some(design::dialog("onboarding-tour", overlay).into_any_element())
    }

    fn tour_card(
        &self,
        index: usize,
        step: &'static Step,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let last = index + 1 == STEPS.len();
        let (body, bold) = bold_spans(step.body);
        let body = StyledText::new(body).with_highlights(
            bold.into_iter()
                .map(|range| {
                    (
                        range,
                        HighlightStyle {
                            color: Some(theme.text_primary),
                            font_weight: Some(FontWeight::SEMIBOLD),
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>(),
        );
        let skip = bind_button_action(
            design::Tone::Muted.of(
                design::icon_button("onboarding-skip", Glyph::Close, SKIP),
                cx,
            ),
            cx,
            |view, window, cx| view.move_tour(Move::Skip, window, cx),
        );
        let back = (index > 0).then(|| {
            bind_button_action(
                design::icon_button("onboarding-previous", Glyph::ArrowLeft, PREVIOUS),
                cx,
                |view, window, cx| view.move_tour(Move::Back, window, cx),
            )
        });
        let label = if last { FINISH } else { NEXT };
        let next = bind_button_action(
            design::primary_button("onboarding-next", label).accessibility_label(label),
            cx,
            |view, window, cx| view.move_tour(Move::Next, window, cx),
        );
        let dots = (0..STEPS.len()).map(|dot| {
            let current = dot == index;
            div()
                .h(ui_px(6.0))
                .w(ui_px(if current { 16.0 } else { 6.0 }))
                .rounded_full()
                .bg(if current {
                    theme.accent
                } else {
                    theme.text_primary.opacity(0.18)
                })
        });
        div()
            .id(gpui_kit::SharedString::from(format!(
                "onboarding-{}",
                step.id
            )))
            .role(Role::Dialog)
            .aria_label(step.title)
            .relative()
            .w(px(width))
            .flex()
            .flex_col()
            .gap_3()
            .when(step.hero, |card| card.px_6().pt_6().pb_5())
            .when(!step.hero, |card| card.p_5())
            .rounded(ui_px(design::metrics::RADIUS_DIALOG))
            .border(crate::native_ui::design::HAIRLINE)
            .border_color(design::dialog_border())
            .bg(theme.surface[1])
            .shadow_lg()
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .child(div().absolute().top_3().right_3().child(skip))
            .child(
                div()
                    .pr_6()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.text_primary)
                            .text_size(ui_px(if step.hero { 20.0 } else { 15.0 }))
                            .child(step.title),
                    )
                    .child(
                        div()
                            .text_color(theme.text_muted)
                            .text_size(ui_px(if step.hero { 13.0 } else { 12.5 }))
                            .line_height(ui_px(19.0))
                            .child(body),
                    ),
            )
            .child(
                div()
                    .mt_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex().items_center().gap_1p5().children(dots))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .children(back)
                            .child(next),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_follow_the_legacy_order_and_copy() {
        let ids: Vec<_> = STEPS.iter().map(|step| step.id).collect();
        assert_eq!(ids, ["canvas", "toolbar", "palette", "phone", "done"]);
        let titles: Vec<_> = STEPS.iter().map(|step| step.title).collect();
        assert_eq!(
            titles,
            [
                "Your infinite canvas",
                "Add anything",
                "One shortcut for everything",
                "Take it with you",
                "You’re all set",
            ]
        );
        assert_eq!(
            STEPS[1].body,
            "Open panels from the toolbar, or drag them onto the canvas."
        );
        let targets: Vec<_> = STEPS.iter().map(|step| step.target).collect();
        assert_eq!(
            targets,
            [
                Some(Target::Canvas),
                Some(Target::Toolbar),
                Some(Target::Palette),
                Some(Target::Share),
                None,
            ]
        );
        // Only the palette step opens the palette; only the finale is the
        // hero card.
        assert!(
            STEPS
                .iter()
                .all(|step| step.opens_palette == (step.id == "palette"))
        );
        assert!(STEPS.iter().all(|step| step.hero == (step.id == "done")));
    }

    #[test]
    fn the_tour_moves_through_its_steps_and_ends_on_finish_or_skip() {
        let mut tour = Tour::default();
        assert!(tour.step().is_none());
        assert!(!tour.apply(Move::Next));
        tour.start();
        assert_eq!(tour.step().map(|step| step.id), Some("canvas"));
        assert!(!tour.apply(Move::Back));
        assert_eq!(tour.step().map(|step| step.id), Some("canvas"));
        for id in ["toolbar", "palette", "phone", "done"] {
            assert!(!tour.apply(Move::Next));
            assert_eq!(tour.step().map(|step| step.id), Some(id));
        }
        assert!(!tour.apply(Move::Back));
        assert_eq!(tour.step().map(|step| step.id), Some("phone"));
        assert!(!tour.apply(Move::Next));
        // Next on the last step completes the tour.
        assert!(tour.apply(Move::Next));
        assert!(tour.step().is_none());
        // Show Tutorial replays from the first step; Skip completes it.
        tour.start();
        assert!(!tour.apply(Move::Next));
        tour.start();
        assert_eq!(tour.step().map(|step| step.id), Some("canvas"));
        assert!(tour.apply(Move::Skip));
        assert!(tour.step().is_none());
    }

    #[test]
    fn the_card_sits_beside_the_spotlight_or_centered_without_one() {
        let viewport = (1200.0, 800.0);
        assert_eq!(
            card_position(None, 0.0, CARD_WIDTH, viewport),
            Placement {
                left: 430.0,
                top: Some(96.0),
                bottom: None
            }
        );
        // A spotlight with room on its right has the card there.
        let sidebar = Area {
            x: 0.0,
            y: 0.0,
            width: 240.0,
            height: 800.0,
        };
        let placed = card_position(Some(sidebar), 0.0, CARD_WIDTH, viewport);
        assert_eq!(placed.left, 256.0);
        assert_eq!(placed.top, Some(12.0));
        // Under the palette, centred, not over it.
        let palette = Area {
            x: 300.0,
            y: 96.0,
            width: 600.0,
            height: 360.0,
        };
        assert_eq!(
            card_position(Some(palette), 0.0, CARD_WIDTH, (1200.0, 800.0)),
            Placement {
                left: 430.0,
                top: Some(472.0),
                bottom: None
            }
        );
        // The canvas fills the window right of the sidebar: the card tucks
        // into its bottom-right corner.
        let canvas = Area {
            x: 240.0,
            y: 36.0,
            width: 960.0,
            height: 764.0,
        };
        assert_eq!(
            card_position(Some(canvas), 0.0, CARD_WIDTH, viewport),
            Placement {
                left: 836.0,
                top: None,
                bottom: Some(24.0)
            }
        );
        // The spotlight keeps its outline inside the window.
        assert_eq!(
            spotlight_box(sidebar, 0.0, viewport),
            Area {
                x: 4.0,
                y: 4.0,
                width: 236.0,
                height: 792.0
            }
        );
    }

    #[test]
    fn the_finale_body_bolds_its_replay_hint() {
        let (plain, spans) = bold_spans(STEPS[4].body);
        let key = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        assert_eq!(
            plain,
            format!("Replay this tour with {key} → “Show Tutorial”.")
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(plain[spans[0].clone()], format!("{key} → “Show Tutorial”"));
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_onboarding.rs"]
mod phase2_desktop_app;
