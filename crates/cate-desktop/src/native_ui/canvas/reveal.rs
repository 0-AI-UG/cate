//! "Where is panel X, and bring it on screen" (legacy `client/host/reveal.ts`):
//! show its tab, and for a panel on a canvas also the canvas panel's tab and
//! the node; show its window; a terminal in the main window takes the
//! keyboard.

use cate_model::{
    CanvasId, DockId, Document, NodeId, PanelId, PanelKind, Placement, Rect, WindowId,
};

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

pub(super) fn reveal_plan(document: &Document, panel: &PanelId) -> Option<RevealPlan> {
    let placements = document.placements().ok()?;
    let mut tabs = Vec::new();
    let (node, window) = match placements.get(panel)? {
        Placement::Window { window, stack, .. } => {
            tabs.push((stack.clone(), panel.clone()));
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
                Some((host, Placement::Window { window, stack, .. })) => {
                    tabs.push((stack.clone(), host.clone()));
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
                            PlacementTarget::Window {
                                window: WindowId::main(),
                                stack: dock("main"),
                            },
                        ),
                        create(
                            "docked",
                            PanelKind::Terminal,
                            PlacementTarget::Tab {
                                stack: dock("main"),
                                index: 1,
                            },
                        ),
                        create(
                            "away",
                            PanelKind::Editor,
                            PlacementTarget::Window {
                                window: WindowId::new("detached").unwrap(),
                                stack: dock("away-stack"),
                            },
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

    #[test]
    fn a_docked_panel_shows_its_tab_in_its_window() {
        let document = document();
        assert_eq!(
            reveal_plan(&document, &id("docked")),
            Some(RevealPlan {
                tabs: vec![(dock("main"), id("docked"))],
                node: None,
                window: Some(WindowId::main()),
                focus_terminal: true,
            })
        );
        assert_eq!(
            reveal_plan(&document, &id("away")),
            Some(RevealPlan {
                tabs: vec![(dock("away-stack"), id("away"))],
                node: None,
                window: Some(WindowId::new("detached").unwrap()),
                focus_terminal: false,
            })
        );
        assert_eq!(reveal_plan(&document, &id("gone")), None);
    }

    #[test]
    fn a_canvas_panel_shows_its_tab_the_canvas_tab_and_its_node() {
        let document = document();
        assert_eq!(
            reveal_plan(&document, &id("hidden")),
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
        assert!(reveal_plan(&document, &id("noded")).unwrap().focus_terminal);
    }
}
