//! "Where is panel X, and bring it on screen" (legacy `client/host/reveal.ts`):
//! show its tab, and for a panel on a canvas also the canvas panel's tab and
//! the node; show its window; a terminal in the main window takes the
//! keyboard.

use super::WorkspaceCanvas;
use cate_client::WindowDocks;
use cate_model::{
    CanvasId, DockId, Document, NodeId, PanelId, PanelKind, Placement, Rect, WindowId,
};
use gpui_kit::{Context, Window};

#[derive(Debug, PartialEq)]
pub(super) struct RevealPlan {
    /// Stacks whose shown tab becomes the given panel, innermost first.
    pub tabs: Vec<(DockId, PanelId)>,
    /// The canvas node to select and fit, for a panel on a canvas.
    pub node: Option<(CanvasId, NodeId, Rect)>,
    /// The document window showing the panel.
    pub window: Option<WindowId>,
    /// A terminal shown in the main window takes the keyboard, as legacy
    /// reveal focused the panel.
    pub focus_terminal: bool,
}

pub(super) fn reveal_plan(
    document: &Document,
    windows: &WindowDocks,
    panel: &PanelId,
) -> Option<RevealPlan> {
    let stack_of = |window: &WindowId, panel: &PanelId| {
        let (stack, _) = windows.get(window)?.stack_of(panel)?;
        Some(stack.clone())
    };
    let placements = document.placements().ok()?;
    let mut tabs = Vec::new();
    let (node, window) = match placements.get(panel)? {
        Placement::Window { window, .. } => {
            tabs.extend(stack_of(window, panel).map(|stack| (stack, panel.clone())));
            (None, Some(window.clone()))
        }
        Placement::Canvas {
            canvas,
            node,
            stack,
            ..
        } => {
            tabs.push((stack.clone(), panel.clone()));
            let rect = document.canvases.get(canvas)?.nodes.get(node)?.rect;
            let host = document
                .panels
                .iter()
                .find(|(_, record)| record.canvas.as_ref() == Some(canvas))
                .map(|(id, _)| id);
            let window = match host.and_then(|host| Some((host, placements.get(host)?))) {
                Some((host, Placement::Window { window, .. })) => {
                    tabs.extend(stack_of(window, host).map(|stack| (stack, host.clone())));
                    Some(window.clone())
                }
                _ => None,
            };
            (Some((canvas.clone(), node.clone(), rect)), window)
        }
    };
    let focus_terminal = window == Some(WindowId::main())
        && document
            .panels
            .get(panel)
            .is_some_and(|record| record.kind == PanelKind::Terminal);
    Some(RevealPlan {
        tabs,
        node,
        window,
        focus_terminal,
    })
}

enum Presentation {
    Reveal,
    Peek,
}

impl WorkspaceCanvas {
    /// Shows a panel for the moment, preserving the previous tabs.
    pub(in crate::native_ui) fn peek_panel(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .dock_state
            .peek
            .as_ref()
            .is_some_and(|peek| peek.panel == *panel)
        {
            return;
        }
        self.present_panel(panel, Presentation::Peek, window, cx);
    }

    /// Shows a panel and gives it focus.
    pub(in crate::native_ui) fn reveal_panel(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.present_panel(panel, Presentation::Reveal, window, cx);
    }

    fn present_panel(
        &mut self,
        panel: &PanelId,
        mode: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = reveal_plan(&self.document, &self.windows, panel) else {
            if let Presentation::Peek = mode {
                self.end_peek(cx);
            }
            return;
        };
        let target = plan.window.clone();
        match mode {
            Presentation::Peek => self.peek_with_plan(panel, plan, window),
            Presentation::Reveal => self.reveal_with_plan(panel, plan, window, cx),
        }
        if let Some(target) = target.filter(|id| *id != WindowId::main()) {
            // The first presentation can precede this canvas's first render.
            self.reconcile_detached_windows(cx);
            let canvas = cx.entity().downgrade();
            cx.defer(move |cx| {
                let Some(canvas) = canvas.upgrade() else {
                    return;
                };
                if let Some(Some(handle)) =
                    canvas.read(cx).dock_state.detached.get(&target).copied()
                {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                }
            });
        }
        cx.notify();
    }

    fn reveal_with_plan(
        &mut self,
        panel: &PanelId,
        plan: RevealPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What a peek showed stays.
        self.dock_state.peek = None;
        let before = self.active_panel();
        // Outermost first: the canvas tab selects its canvas.
        for (stack, panel) in plan.tabs.iter().rev() {
            self.show_tab(stack, panel);
        }
        if let Some((canvas, node, rect)) = plan.node {
            self.select_canvas(Some(canvas));
            self.select_node(Some(node.clone()));
            // Like legacy, the revealed panel takes the keyboard: Close
            // Panel and the other panel commands act on it.
            self.terminal_focus = None;
            self.dock_state.surface_focus = None;
            self.terminal_keys.observe(None);
            self.terminal_ime.observe(None);
            self.dock_state.revealed = Some((node, panel.clone()));
            self.go_to_rect(rect, window);
        }
        self.return_to_browser(panel, before.as_ref());
        if plan.focus_terminal {
            let node = self
                .dock_state
                .revealed
                .as_ref()
                .map(|(node, _)| node.clone());
            self.focus_terminal(panel, &node, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Batch, Operation, Panel, PlacementTarget};

    fn id(name: &str) -> PanelId {
        PanelId::new(name).unwrap()
    }
    fn dock(name: &str) -> DockId {
        DockId::new(name).unwrap()
    }
    fn create(name: &str, kind: PanelKind, target: PlacementTarget) -> Operation {
        Operation::CreatePanel {
            id: id(name),
            panel: Panel {
                kind,
                title: name.into(),
                canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new("canvas").unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target,
        }
    }
    const RECT: Rect = Rect {
        x: 40.0,
        y: 60.0,
        width: 300.0,
        height: 200.0,
    };

    fn document() -> Document {
        let mut document = Document::default();
        document
            .apply_batch(
                &Batch {
                    operations: vec![
                        create(
                            "canvas",
                            PanelKind::Canvas,
                            PlacementTarget::window(WindowId::main()),
                        ),
                        create(
                            "docked",
                            PanelKind::Terminal,
                            PlacementTarget::window(WindowId::main()),
                        ),
                        create(
                            "away",
                            PanelKind::Editor,
                            PlacementTarget::window(WindowId::new("detached").unwrap()),
                        ),
                        create(
                            "noded",
                            PanelKind::Terminal,
                            PlacementTarget::CanvasNode {
                                canvas: CanvasId::new("canvas").unwrap(),
                                node: NodeId::new("node").unwrap(),
                                stack: dock("node-stack"),
                                rect: RECT,
                            },
                        ),
                        create(
                            "hidden",
                            PanelKind::Editor,
                            PlacementTarget::Tab {
                                stack: dock("node-stack"),
                                index: 1,
                            },
                        ),
                    ],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        document
    }

    /// Every window as one stack named after it.
    fn windows(document: &Document) -> WindowDocks {
        let stack = |(window, record): (&WindowId, &cate_model::Window)| {
            let stack = cate_model::Dock::Stack {
                id: dock(window.as_str()),
                panels: record.panels.clone(),
            };
            (window.clone(), stack)
        };
        document.windows.iter().map(stack).collect()
    }

    #[test]
    fn a_docked_panel_shows_its_tab_in_its_window() {
        let document = document();
        assert_eq!(
            reveal_plan(&document, &windows(&document), &id("docked")),
            Some(RevealPlan {
                tabs: vec![(dock("main"), id("docked"))],
                node: None,
                window: Some(WindowId::main()),
                focus_terminal: true,
            })
        );
        assert_eq!(
            reveal_plan(&document, &windows(&document), &id("away")),
            Some(RevealPlan {
                tabs: vec![(dock("detached"), id("away"))],
                node: None,
                window: Some(WindowId::new("detached").unwrap()),
                focus_terminal: false,
            })
        );
        assert_eq!(
            reveal_plan(&document, &windows(&document), &id("gone")),
            None
        );
    }

    #[test]
    fn a_panel_on_a_detached_canvas_shows_that_window() {
        let mut document = document();
        document
            .apply_batch(
                &Batch {
                    operations: vec![Operation::MovePanel {
                        id: id("canvas"),
                        target: PlacementTarget::window(WindowId::new("detached").unwrap()),
                    }],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        let plan = reveal_plan(&document, &windows(&document), &id("noded")).unwrap();
        assert_eq!(
            plan.tabs,
            vec![
                (dock("node-stack"), id("noded")),
                (dock("detached"), id("canvas")),
            ]
        );
        assert_eq!(plan.window, Some(WindowId::new("detached").unwrap()));
        assert!(!plan.focus_terminal);
    }

    #[test]
    fn a_canvas_panel_shows_its_tab_the_canvas_tab_and_its_node() {
        let document = document();
        assert_eq!(
            reveal_plan(&document, &windows(&document), &id("hidden")),
            Some(RevealPlan {
                tabs: vec![
                    (dock("node-stack"), id("hidden")),
                    (dock("main"), id("canvas")),
                ],
                node: Some((
                    CanvasId::new("canvas").unwrap(),
                    NodeId::new("node").unwrap(),
                    RECT
                )),
                window: Some(WindowId::main()),
                focus_terminal: false,
            })
        );
        assert!(
            reveal_plan(&document, &windows(&document), &id("noded"))
                .unwrap()
                .focus_terminal
        );
    }
}
