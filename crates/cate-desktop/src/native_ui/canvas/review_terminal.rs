//! The panels that Review asks for by pointing. Where a review agent runs
//! (Electron `pickReviewTerminal`): in an open terminal or a new one. Whose
//! edits a Review panel shows: those of an open terminal. Where the changes of
//! an agent open: in an open Review panel or a new one. Where an HTML file of
//! the Editor opens: in an open Browser or a new one. A panel on the canvas
//! asks in the placement picker. A docked one asks in a menu of the docked
//! panels, and opens a new one beside itself when there are none.

use super::{
    WorkspaceCanvas,
    panel_creation::StartsIn,
    placement_picker::{ExistingPanels, Spot},
    surface_picker::panel_opening,
    tab_menu::collect_panels,
};
use crate::native_ui::{
    design::{At, Menu, MenuRow, Picked, in_window, show_menu},
    review_session::{ReviewAction, retarget},
    worker::Request,
};
use cate_model::{
    AgentProvider, AreaId, AreaPort, BrowserTabOperation, Document, EpochId, NodeId, Operation,
    PanelDefinition, PanelId, PanelKind, PanelOpen, Placement, PlacementTarget, REVIEW_DEFINITION,
    RelationEnd, TERMINAL_DEFINITION, WorktreeId,
    canvas::PlacementPlan,
    review::{area_review_fields, review_fields},
};
use cate_protocol::agent_rpc::{EditCheckout, ReviewPromptRequest};
use gpui_kit::{Context, Window};
use std::collections::BTreeMap;

/// A review that still needs a terminal.
#[derive(Clone)]
struct PendingReview {
    epoch: EpochId,
    provider: AgentProvider,
    worktree: Option<WorktreeId>,
    scope: ReviewPromptRequest,
}

impl PendingReview {
    /// Sends the review with the edit that makes its terminal.
    fn send(self, view: &WorkspaceCanvas, operation: Operation) -> bool {
        view.requests
            .try_send(Request::ReviewWithAgent {
                folder: view.folder.clone(),
                epoch: self.epoch,
                provider: self.provider,
                scope: self.scope,
                operation: Box::new(operation),
            })
            .is_ok()
    }

    fn create(self, view: &WorkspaceCanvas, mut operation: Operation) -> bool {
        if let Operation::CreatePanel { panel, .. } = &mut operation {
            panel.worktree = self.worktree.clone();
        }
        self.send(view, operation)
    }

    /// The agent takes over the open terminal `id`, in the review's checkout.
    fn reuse(self, view: &WorkspaceCanvas, id: &PanelId) -> bool {
        let Some(operation) = reused(&view.document, id, self.worktree.clone()) else {
            return false;
        };
        self.send(view, operation)
    }
}

fn reused(document: &Document, id: &PanelId, worktree: Option<WorktreeId>) -> Option<Operation> {
    let mut panel = document.panels.get(id)?.clone();
    if panel.kind != PanelKind::Terminal {
        return None;
    }
    panel.worktree = worktree;
    Some(Operation::ReplacePanel {
        id: id.clone(),
        panel,
    })
}

/// The panels of one kind near a panel at some place.
#[derive(Debug, PartialEq, Eq)]
enum OpenPanels {
    /// On that panel's canvas, oldest node first.
    Canvas(Vec<(NodeId, PanelId)>),
    /// In the docks of the windows.
    Docked(Vec<PanelId>),
}

fn open_panels(document: &Document, place: &Placement, kind: PanelKind) -> OpenPanels {
    let wanted = |id: &PanelId| {
        document
            .panels
            .get(id)
            .is_some_and(|panel| panel.kind == kind)
    };
    match place {
        Placement::Canvas { canvas, .. } => {
            let mut found = Vec::new();
            if let Some(board) = document.canvases.get(canvas) {
                for (id, node) in board.nodes_by_creation() {
                    let mut panels = Vec::new();
                    collect_panels(&node.dock, &mut panels);
                    let panels = panels.into_iter().filter(wanted);
                    found.extend(panels.map(|panel| (id.clone(), panel)));
                }
            }
            OpenPanels::Canvas(found)
        }
        Placement::Window { .. } => {
            let panels = document.windows.values().flat_map(|window| &window.panels);
            OpenPanels::Docked(panels.filter(|id| wanted(id)).cloned().collect())
        }
    }
}

impl WorkspaceCanvas {
    /// Asks where `provider` reviews the recorded edits of `source`, or of
    /// every terminal, and starts it there.
    pub(in crate::native_ui) fn review_with_agent(
        &mut self,
        review: &PanelId,
        provider: AgentProvider,
        source: Option<PanelId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let Some(place) = self
            .document
            .placements()
            .ok()
            .and_then(|mut places| places.remove(review))
        else {
            return;
        };
        let worktree = self
            .document
            .panels
            .get(review)
            .and_then(|record| record.worktree.clone());
        let among = self.document.panels.get(review);
        let among = among.and_then(|record| self.document.reviewed_panels(record));
        let pending = PendingReview {
            epoch,
            provider,
            scope: ReviewPromptRequest {
                checkout: Some(EditCheckout::of(worktree.as_ref())),
                source,
                among,
            },
            worktree,
        };
        match open_panels(&self.document, &place, PanelKind::Terminal) {
            OpenPanels::Canvas(panels) => self.pick_on_canvas(pending, panels, window, cx),
            OpenPanels::Docked(panels) if panels.is_empty() => {
                self.review_beside(pending, review, window, cx);
            }
            OpenPanels::Docked(panels) => {
                self.open_review_terminals(pending, review, panels, window, cx);
            }
        }
    }

    fn pick_on_canvas(
        &mut self,
        pending: PendingReview,
        panels: Vec<(NodeId, PanelId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reuse = pending.clone();
        let submit = move |view: &Self, operation| pending.create(view, operation);
        let spot = match self.plan_new_node(&TERMINAL_DEFINITION, window) {
            Some(PlacementPlan::Pick(candidates)) => {
                self.begin_placement(
                    &TERMINAL_DEFINITION,
                    Default::default(),
                    StartsIn::Picked(None),
                    Box::new(submit),
                    candidates,
                    Some(ExistingPanels {
                        panels,
                        choose: Box::new(move |view, panel| reuse.reuse(view, panel)),
                        reveal: false,
                    }),
                    window,
                    cx,
                );
                return;
            }
            // Picking is off: a new terminal goes to the planned spot.
            Some(PlacementPlan::Place(spot)) => Some(Spot::Placed(spot)),
            None => None,
        };
        self.layout_send_failed = !self.place_panel(
            &TERMINAL_DEFINITION,
            Default::default(),
            StartsIn::Picked(None),
            submit,
            spot,
            window,
            cx,
        );
    }

    /// A new terminal in the tab after the docked Review panel.
    fn review_beside(
        &mut self,
        pending: PendingReview,
        review: &PanelId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let create = move |view: &Self, operation| pending.create(view, operation);
        let fields = Default::default();
        self.create_beside(
            &TERMINAL_DEFINITION,
            fields,
            None,
            review,
            create,
            window,
            cx,
        );
    }

    /// A new panel right after the docked panel `owner`.
    #[allow(clippy::too_many_arguments)]
    fn create_beside(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        worktree: Option<WorktreeId>,
        owner: &PanelId,
        create: impl FnOnce(&Self, Operation) -> bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Placement::Window {
            window: shown_in, ..
        }) = self
            .document
            .placements()
            .ok()
            .and_then(|mut places| places.remove(owner))
        else {
            return;
        };
        let beside = PlacementTarget::after(shown_in, owner.clone());
        self.layout_send_failed = !self.place_panel(
            definition,
            fields,
            StartsIn::Picked(worktree),
            move |view, mut operation| {
                if let Operation::CreatePanel { target, .. } = &mut operation {
                    *target = beside;
                }
                create(view, operation)
            },
            None,
            window,
            cx,
        );
    }

    /// A new panel beside `owner`: at the best place on its canvas, or in the
    /// tab after it. Whether it could be placed.
    pub(super) fn open_beside(
        &mut self,
        definition: &'static PanelDefinition,
        owner: &PanelId,
        worktree: Option<WorktreeId>,
        create: impl FnOnce(&Self, Operation) -> bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let fields = Default::default();
        if let Some(Placement::Window { .. }) = self.place_of(owner) {
            self.create_beside(definition, fields, worktree, owner, create, window, cx);
            return !self.layout_send_failed;
        }
        let spot = self.plan_beside(definition, &owner.clone().into(), window);
        spot.is_some_and(|spot| {
            let (starts, spot) = (StartsIn::Picked(worktree), Some(Spot::Placed(spot)));
            self.place_panel(definition, fields, starts, create, spot, window, cx)
        })
    }

    /// "New Terminal" and the docked terminals, where the agent was picked.
    fn open_review_terminals(
        &mut self,
        pending: PendingReview,
        review: &PanelId,
        panels: Vec<PanelId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = review.clone();
        let new = pending.clone();
        let mut rows = vec![MenuRow::new(
            "new",
            "New Terminal",
            cx.listener(move |view, _: &Picked, window, cx| {
                view.review_beside(new.clone(), &owner, window, cx);
                cx.notify();
            }),
        )];
        let reuse = move |view: &Self, panel: &PanelId| pending.clone().reuse(view, panel);
        rows.extend(self.choice_rows(panels, reuse, cx));
        show_choices("review-terminal-menu", "Review in", rows, window, cx);
    }

    /// Asks which open terminal's edits the Review panel shows (Electron
    /// `selectPanel`).
    pub(in crate::native_ui) fn pick_review_source(
        &mut self,
        review: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.place_of(review) else {
            return;
        };
        let owner = review.clone();
        let choose = move |view: &Self, source: &PanelId| {
            view.review_action(owner.clone(), ReviewAction::Source(Some(source.clone())));
            true
        };
        match open_panels(&self.document, &place, PanelKind::Terminal) {
            OpenPanels::Canvas(panels) if panels.is_empty() => {}
            OpenPanels::Canvas(panels) => self.begin_placement(
                &TERMINAL_DEFINITION,
                Default::default(),
                StartsIn::Picked(None),
                Box::new(|_, _| false),
                Vec::new(),
                Some(ExistingPanels {
                    panels,
                    choose: Box::new(choose),
                    reveal: false,
                }),
                window,
                cx,
            ),
            OpenPanels::Docked(panels) => {
                let rows = self.choice_rows(panels, choose, cx);
                show_choices(
                    "review-source-menu",
                    "Select source panel",
                    rows,
                    window,
                    cx,
                );
            }
        }
    }

    /// Opens a new Review of what the panels in an area changed, beside one of
    /// them. Whether it could be opened.
    pub(super) fn open_area_changes(
        &mut self,
        area: &AreaId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((canvas, record)) = self.document.find_area(area) else {
            return false;
        };
        let title = match record.title.as_str() {
            "" => "Area changes".to_owned(),
            title => format!("{title} changes"),
        };
        let worktree = self.document.area_checkout(canvas, area).cloned();
        // Beside the one it was put in last.
        let from = RelationEnd::Area {
            id: area.clone(),
            port: AreaPort::Out,
        };
        let Some(spot) = self.plan_beside(&REVIEW_DEFINITION, &from, window) else {
            return false;
        };
        self.place_panel(
            &REVIEW_DEFINITION,
            area_review_fields(area),
            StartsIn::Picked(worktree),
            move |view, mut operation| {
                if let Operation::CreatePanel { panel, .. } = &mut operation {
                    panel.title = title;
                }
                view.review_layout(vec![operation])
            },
            Some(Spot::Placed(spot)),
            window,
            cx,
        )
    }

    /// Asks where the changes of the agent in `source` open, and opens them
    /// there: a new Review panel or an open one, which then shows only that
    /// agent's edits. Whether it could be asked.
    pub(super) fn open_agent_changes(
        &mut self,
        source: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(place) = self.place_of(source) else {
            return false;
        };
        if self.editable_epoch().is_none() {
            return false;
        }
        let worktree = self.ready_worktree(source);
        let fields = review_fields(worktree.as_ref(), source);
        let create = |view: &Self, mut operation: Operation| {
            if let Operation::CreatePanel { panel, .. } = &mut operation {
                panel.title = "Agent changes".into();
            }
            view.review_layout(vec![operation])
        };
        let (checkout, agent) = (worktree.clone(), source.clone());
        let choose = move |view: &Self, review: &PanelId| {
            view.review_layout(retarget(review, checkout.clone(), agent.clone()))
        };
        match open_panels(&self.document, &place, PanelKind::Review) {
            OpenPanels::Canvas(panels) => {
                self.show_panel(source, window, cx);
                let candidates = match self.plan_new_node(&REVIEW_DEFINITION, window) {
                    Some(PlacementPlan::Pick(candidates)) => candidates,
                    Some(PlacementPlan::Place(spot)) => vec![spot],
                    None => return false,
                };
                self.begin_placement(
                    &REVIEW_DEFINITION,
                    fields,
                    StartsIn::Picked(worktree),
                    Box::new(create),
                    candidates,
                    (!panels.is_empty()).then(|| ExistingPanels {
                        panels,
                        choose: Box::new(choose),
                        reveal: true,
                    }),
                    window,
                    cx,
                );
            }
            OpenPanels::Docked(panels) if panels.is_empty() => {
                self.create_beside(
                    &REVIEW_DEFINITION,
                    fields,
                    worktree,
                    source,
                    create,
                    window,
                    cx,
                );
            }
            OpenPanels::Docked(panels) => {
                let owner = source.clone();
                let new = cx.listener(move |view, _: &Picked, window, cx| {
                    let (fields, worktree) = (fields.clone(), worktree.clone());
                    view.create_beside(
                        &REVIEW_DEFINITION,
                        fields,
                        worktree,
                        &owner,
                        create,
                        window,
                        cx,
                    );
                    cx.notify();
                });
                let mut rows = vec![MenuRow::new("new", "New Review", new)];
                rows.extend(self.choice_rows(panels, choose, cx));
                show_choices(
                    "agent-changes-menu",
                    "Open agent changes in",
                    rows,
                    window,
                    cx,
                );
            }
        }
        true
    }

    /// Asks where the page at `url`, a file of the Editor in `source`, opens:
    /// a new Browser, or an open one, which shows it in a new tab.
    pub(in crate::native_ui) fn open_served_page(
        &mut self,
        source: &PanelId,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(definition), Some(place)) =
            (panel_opening(PanelOpen::Url), self.place_of(source))
        else {
            return self.open_browser(Some(url), window, cx);
        };
        if self.editable_epoch().is_none() {
            return;
        }
        let page = url.clone();
        let choose = move |view: &Self, browser: &PanelId| {
            let open = Operation::EditBrowser {
                id: browser.clone(),
                operation: BrowserTabOperation::Open {
                    opener: None,
                    url: Some(page.clone()),
                },
            };
            view.queue_browser(open, None, None).is_some()
        };
        let create = |view: &Self, operation| view.queue_browser(operation, None, None).is_some();
        let fields: BTreeMap<_, _> =
            [("url".into(), serde_json::Value::String(url.clone()))].into();
        match open_panels(&self.document, &place, definition.kind) {
            OpenPanels::Canvas(panels) if !panels.is_empty() => {
                self.show_panel(source, window, cx);
                let candidates = match self.plan_new_node(definition, window) {
                    Some(PlacementPlan::Pick(candidates)) => candidates,
                    Some(PlacementPlan::Place(spot)) => vec![spot],
                    None => return,
                };
                let existing = ExistingPanels {
                    panels,
                    choose: Box::new(choose),
                    reveal: true,
                };
                self.begin_placement(
                    definition,
                    fields,
                    StartsIn::Picked(None),
                    Box::new(create),
                    candidates,
                    Some(existing),
                    window,
                    cx,
                );
            }
            OpenPanels::Docked(panels) if !panels.is_empty() => {
                let owner = source.clone();
                let new = cx.listener(move |view, _: &Picked, window, cx| {
                    view.create_beside(
                        definition,
                        fields.clone(),
                        None,
                        &owner,
                        create,
                        window,
                        cx,
                    );
                    cx.notify();
                });
                let mut rows = vec![MenuRow::new("new", "New Browser", new)];
                rows.extend(self.choice_rows(panels, choose, cx));
                show_choices("open-page-menu", "Open in browser", rows, window, cx);
            }
            OpenPanels::Docked(_) => {
                self.create_beside(definition, fields, None, source, create, window, cx);
            }
            // None is open yet: only the spot is to be picked.
            OpenPanels::Canvas(_) => self.open_browser(Some(url), window, cx),
        }
    }

    fn place_of(&self, panel: &PanelId) -> Option<Placement> {
        self.document.placements().ok()?.remove(panel)
    }

    /// A row for each open panel, which `choose` gets when it is picked.
    fn choice_rows(
        &self,
        panels: Vec<PanelId>,
        choose: impl Fn(&Self, &PanelId) -> bool + Clone + 'static,
        cx: &Context<Self>,
    ) -> Vec<MenuRow> {
        let row = |panel: PanelId| {
            let record = self.document.panels.get(&panel)?;
            let title = self.terminal_tab_title(&panel, &record.title).into_owned();
            let choose = choose.clone();
            Some(MenuRow::new(
                panel.as_str().to_owned(),
                title,
                cx.listener(move |view, _: &Picked, _, cx| {
                    view.layout_send_failed = !choose(view, &panel);
                    cx.notify();
                }),
            ))
        };
        panels.into_iter().filter_map(row).collect()
    }
}

/// Shows `rows` at the pointer, once the menu that asked for them closed and
/// handed the keyboard back.
fn show_choices(
    id: &'static str,
    label: &'static str,
    rows: Vec<MenuRow>,
    window: &mut Window,
    cx: &mut Context<WorkspaceCanvas>,
) {
    if rows.is_empty() {
        return;
    }
    let menu = Menu {
        id: id.into(),
        label: label.into(),
        groups: vec![rows],
        at: At::Pointer(in_window(window.mouse_position(), window)),
    };
    window.defer(cx, move |window, cx| show_menu(menu, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Batch, CanvasId, DockId, Panel, Rect, WindowId};

    fn panel(id: &str) -> PanelId {
        PanelId::new(id).unwrap()
    }

    fn create(id: &str, kind: PanelKind, target: PlacementTarget) -> Operation {
        Operation::CreatePanel {
            id: panel(id),
            panel: Panel {
                kind,
                title: format!("{id} title"),
                canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new("board").unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target,
        }
    }

    fn workspace() -> Document {
        let tab = || PlacementTarget::window(WindowId::main());
        let node = |id: &str, x| PlacementTarget::CanvasNode {
            canvas: CanvasId::new("board").unwrap(),
            node: NodeId::new(format!("{id}-node")).unwrap(),
            stack: DockId::new(format!("{id}-stack")).unwrap(),
            rect: Rect {
                x,
                y: 0.0,
                width: 640.0,
                height: 400.0,
            },
        };
        let mut document = Document::default();
        for operation in [
            create(
                "canvas",
                PanelKind::Canvas,
                PlacementTarget::window(WindowId::main()),
            ),
            create("docked-review", PanelKind::Review, tab()),
            create("docked-terminal", PanelKind::Terminal, tab()),
            create(
                "canvas-review",
                PanelKind::Review,
                node("canvas-review", 0.0),
            ),
            create("z-first", PanelKind::Terminal, node("z-first", 700.0)),
            create("a-second", PanelKind::Terminal, node("a-second", 1400.0)),
        ] {
            document
                .apply_batch(
                    &Batch {
                        operations: vec![operation],
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
        }
        document
    }

    #[test]
    fn a_review_is_offered_the_terminals_next_to_it() {
        let document = workspace();
        let places = document.placements().unwrap();
        assert_eq!(
            open_panels(
                &document,
                &places[&panel("docked-review")],
                PanelKind::Terminal
            ),
            OpenPanels::Docked(vec![panel("docked-terminal")])
        );
        let OpenPanels::Canvas(offered) = open_panels(
            &document,
            &places[&panel("canvas-review")],
            PanelKind::Terminal,
        ) else {
            panic!("a Review panel on a canvas picks there");
        };
        let mut offered: Vec<_> = offered.into_iter().map(|(_, panel)| panel).collect();
        offered.sort();
        assert_eq!(offered, [panel("a-second"), panel("z-first")]);
    }

    #[test]
    fn a_reused_terminal_keeps_its_title_and_moves_to_the_reviewed_checkout() {
        let document = workspace();
        let checkout = WorktreeId::new("feature").unwrap();
        let terminal = panel("docked-terminal");
        let Some(Operation::ReplacePanel { id, panel: record }) =
            reused(&document, &terminal, Some(checkout.clone()))
        else {
            panic!("an open terminal can be reused");
        };
        assert_eq!(id, terminal);
        assert_eq!(record.title, "docked-terminal title");
        assert_eq!(record.worktree, Some(checkout));
        assert!(reused(&document, &panel("docked-review"), None).is_none());
        assert!(reused(&document, &panel("gone"), None).is_none());
    }
}
