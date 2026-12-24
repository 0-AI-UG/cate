//! Where a review agent runs (Electron `pickReviewTerminal`): in an open
//! terminal or a new one. A Review panel on the canvas asks in the placement
//! picker. A docked one asks in a menu of the docked terminals, and opens a
//! new terminal beside itself when there are none.

use super::{
    WorkspaceCanvas,
    placement_picker::{ExistingPanels, Spot},
    tab_menu::collect_panels,
};
use crate::native_ui::{
    design::{At, Menu, MenuRow, Picked, show_menu},
    worker::Request,
};
use cate_model::{
    AgentProvider, Document, EpochId, NodeId, Operation, PanelId, PanelKind, Placement,
    PlacementTarget, TERMINAL_DEFINITION, WorktreeId, canvas::PlacementPlan,
};
use cate_protocol::{
    agent_rpc::{EditCheckout, ReviewPromptRequest},
    terminal_rpc::SessionId,
};
use gpui_kit::{Context, Window};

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

/// The terminals that can take the review of a Review panel at `place`.
#[derive(Debug, PartialEq, Eq)]
enum OpenTerminals {
    /// On the Review panel's canvas, oldest node first.
    Canvas(Vec<(NodeId, PanelId)>),
    /// In the docks of the windows.
    Docked(Vec<PanelId>),
}

fn open_terminals(document: &Document, place: &Placement) -> OpenTerminals {
    let terminal = |id: &PanelId| {
        document
            .panels
            .get(id)
            .is_some_and(|panel| panel.kind == PanelKind::Terminal)
    };
    match place {
        Placement::Canvas { canvas, .. } => {
            let mut found = Vec::new();
            if let Some(board) = document.canvases.get(canvas) {
                for (id, node) in board.nodes_by_creation() {
                    let mut panels = Vec::new();
                    collect_panels(&node.dock, &mut panels);
                    let panels = panels.into_iter().filter(terminal);
                    found.extend(panels.map(|panel| (id.clone(), panel)));
                }
            }
            OpenTerminals::Canvas(found)
        }
        Placement::Window { .. } => {
            let mut panels = Vec::new();
            for dock in document
                .windows
                .values()
                .filter_map(|window| window.dock.as_ref())
            {
                collect_panels(dock, &mut panels);
            }
            panels.retain(terminal);
            OpenTerminals::Docked(panels)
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
        source: Option<SessionId>,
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
        let pending = PendingReview {
            epoch,
            provider,
            scope: ReviewPromptRequest {
                checkout: Some(EditCheckout::of(worktree.as_ref())),
                source: source.map(|source| source.panel),
            },
            worktree,
        };
        match open_terminals(&self.document, &place) {
            OpenTerminals::Canvas(panels) => self.pick_on_canvas(pending, panels, window, cx),
            OpenTerminals::Docked(panels) if panels.is_empty() => {
                self.review_beside(pending, review, window, cx);
            }
            OpenTerminals::Docked(panels) => {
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
                    None,
                    Box::new(submit),
                    candidates,
                    Some(ExistingPanels {
                        panels,
                        choose: Box::new(move |view, panel| reuse.reuse(view, panel)),
                    }),
                    window,
                    cx,
                );
                return;
            }
            // Picking is off: a new terminal goes to the planned spot.
            Some(PlacementPlan::Place(rect)) => Some(Spot::Placed(rect)),
            None => None,
        };
        self.layout_send_failed = !self.place_panel(
            &TERMINAL_DEFINITION,
            Default::default(),
            None,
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
        let Some(Placement::Window { stack, index, .. }) = self
            .document
            .placements()
            .ok()
            .and_then(|mut places| places.remove(review))
        else {
            return;
        };
        self.layout_send_failed = !self.place_panel(
            &TERMINAL_DEFINITION,
            Default::default(),
            None,
            move |view, mut operation| {
                if let Operation::CreatePanel { target, .. } = &mut operation {
                    *target = PlacementTarget::Tab {
                        stack,
                        index: index + 1,
                    };
                }
                pending.create(view, operation)
            },
            None,
            window,
            cx,
        );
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
        for panel in panels {
            let Some(record) = self.document.panels.get(&panel) else {
                continue;
            };
            let title = self.terminal_tab_title(&panel, &record.title).into_owned();
            let reuse = pending.clone();
            rows.push(MenuRow::new(
                panel.as_str().to_owned(),
                title,
                cx.listener(move |view, _: &Picked, _, cx| {
                    view.layout_send_failed = !reuse.clone().reuse(view, &panel);
                    cx.notify();
                }),
            ));
        }
        let menu = Menu {
            id: "review-terminal-menu".into(),
            label: "Review in".into(),
            groups: vec![rows],
            at: At::Pointer(window.mouse_position()),
        };
        // The agent menu closes after its click and hands the keyboard back.
        window.defer(cx, move |window, cx| show_menu(menu, window, cx));
    }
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
        let main = DockId::new("main").unwrap();
        let tab = |index| PlacementTarget::Tab {
            stack: main.clone(),
            index,
        };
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
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: main.clone(),
                },
            ),
            create("docked-review", PanelKind::Review, tab(1)),
            create("docked-terminal", PanelKind::Terminal, tab(2)),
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
            open_terminals(&document, &places[&panel("docked-review")]),
            OpenTerminals::Docked(vec![panel("docked-terminal")])
        );
        let OpenTerminals::Canvas(offered) =
            open_terminals(&document, &places[&panel("canvas-review")])
        else {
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
