use super::{
    WorkspaceCanvas, dropped_files::DroppedAt, placement_picker::Spot,
    surface_picker::surface_registry,
};
use cate_model::{
    CANVAS_DEFINITION, Dock, DockId, Document, NodeId, Operation, Panel, PanelDefinition, PanelId,
    PanelKind, Placement, PlacementTarget, Point, Rect, WindowId, WorktreeId, WorktreeStatus,
    canvas::PlacementPlan,
};
use gpui_kit::{Context, Window};
use std::collections::BTreeMap;

impl WorkspaceCanvas {
    /// Runs `create` for a new panel in the picked `worktree` (`Some(None)` is
    /// the primary checkout); without a pick the panel inherits one.
    pub(super) fn in_checkout<T>(
        &mut self,
        worktree: Option<Option<WorktreeId>>,
        create: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.dock_state.spawn_worktree = worktree;
        let created = create(self);
        self.dock_state.spawn_worktree = None;
        created
    }

    /// Opens the declared Pull Request panels once the checkout record arrives.
    pub(in crate::native_ui) fn want_pull_request_panels(
        &mut self,
        worktree: WorktreeId,
        cx: &mut Context<Self>,
    ) {
        self.dock_state.pull_request_panels = Some(worktree);
        cx.notify();
    }

    pub(super) fn apply_pull_request_panels(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = &self.dock_state.pull_request_panels else {
            return;
        };
        if self.editable_epoch().is_none() || !self.document.worktrees.contains_key(worktree) {
            return;
        }
        let Some(worktree) = self.dock_state.pull_request_panels.take() else {
            return;
        };
        // The Repository overlay covers the canvas, so nobody could pick a
        // spot there.
        let picker = std::mem::replace(&mut self.placement_picker, false);
        for definition in surface_registry().missing_pull_request_panels(&self.document, &worktree)
        {
            self.dock_state.place_at = match self.plan_new_node(definition, window) {
                Some(PlacementPlan::Place(rect)) => Some(rect),
                Some(PlacementPlan::Pick(spots)) => spots.first().copied(),
                None => None,
            }
            .map(|rect| Point {
                x: rect.x + rect.width / 2.0,
                y: rect.y + rect.height / 2.0,
            });
            self.new_panel_in(definition.kind, Some(worktree.clone()), window, cx);
        }
        self.dock_state.place_at = None;
        self.placement_picker = picker;
    }

    /// New Canvas: a tab after the focused dock panel, or after the Canvas
    /// panel the focused one sits on.
    pub(super) fn create_canvas(&mut self, cx: &mut Context<Self>) {
        let docked = self.focused_panel().and_then(|panel| {
            match self.document.placements().ok()?.remove(&panel)? {
                Placement::Window { stack, index, .. } => Some((stack, index)),
                Placement::Canvas { .. } => None,
            }
        });
        let target = match docked.or_else(|| self.canvas_host_stack()) {
            Some((stack, index)) => PlacementTarget::Tab {
                stack,
                index: index + 1,
            },
            None => {
                let Some((stack, _)) = super::panel_drag::fresh_ids() else {
                    return;
                };
                main_window_target(&self.document, stack)
            }
        };
        let shown_in = match &target {
            PlacementTarget::Tab { stack, .. } | PlacementTarget::Window { stack, .. } => {
                stack.clone()
            }
            _ => return,
        };
        self.create_in_dock(&CANVAS_DEFINITION, target, shown_in, None);
        cx.notify();
    }

    /// Creates a panel of `definition`: on the shown canvas where a
    /// new-panel button was dropped, else at the spot the placement picker
    /// lets the person choose (or the planned spot when there is no choice),
    /// else as a tab of the main window.
    pub(super) fn create_panel(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        submit: impl FnOnce(&Self, Operation) -> bool + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let worktree = self
            .dock_state
            .spawn_worktree
            .clone()
            .unwrap_or_else(|| self.inherited_worktree())
            .filter(|_| definition.holds_worktree());
        // A new-panel button dragged onto the canvas places the panel there.
        let spot = match (
            self.dock_state.dropped_at.take(),
            self.dock_state.place_at.take(),
        ) {
            (Some(DroppedAt::Canvas(rect)), _) => Some(Spot::Placed(rect)),
            (Some(DroppedAt::Dock(window)), _) => Some(Spot::Window(window)),
            (None, Some(center)) => Some(Spot::Dropped(center)),
            (None, None) => match self.plan_new_node(definition, window) {
                None => None,
                Some(PlacementPlan::Place(rect)) => Some(Spot::Placed(rect)),
                Some(PlacementPlan::Pick(candidates)) => {
                    self.begin_placement(
                        definition,
                        fields,
                        worktree,
                        Box::new(submit),
                        candidates,
                        None,
                        window,
                        cx,
                    );
                    return true;
                }
            },
        };
        self.place_panel(definition, fields, worktree, submit, spot, window, cx)
    }

    /// Creates the panel at `spot` on the shown canvas, or in the main
    /// window without one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_panel(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        worktree: Option<WorktreeId>,
        submit: impl FnOnce(&Self, Operation) -> bool,
        spot: Option<Spot>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let role = super::surface_picker::id_role(definition);
        let mut nonce = [0; 16];
        if cate_foundation::fill_random(&mut nonce).is_err() {
            return false;
        }
        let suffix = u128::from_le_bytes(nonce);
        let id = PanelId::new(format!("{role}-{suffix:032x}")).expect("valid panel id");
        let stack = DockId::new(format!("{role}-stack-{suffix:032x}")).expect("valid dock id");
        let mut focus = None;
        let (spot, shown_in) = match spot {
            Some(Spot::Window(window)) => (None, window),
            spot => (spot, WindowId::main()),
        };
        let dock_editor = definition.kind == PanelKind::Editor && spot.is_none();
        let target = if let Some(canvas_id) = self.canvas.clone()
            && let Some(spot) = spot
        {
            let node = NodeId::new(format!("{role}-node-{suffix:032x}")).expect("valid node id");
            let size = definition.default_size;
            let rect = match spot {
                Spot::Dropped(center) => Rect {
                    x: center.x - size.width / 2.0,
                    y: center.y - size.height / 2.0,
                    width: size.width,
                    height: size.height,
                },
                Spot::Placed(rect) => rect,
                Spot::Window(_) => return false,
            };
            if !rect.is_valid() {
                return false;
            }
            focus = Some((node.clone(), rect));
            PlacementTarget::CanvasNode {
                canvas: canvas_id,
                node,
                stack,
                rect,
            }
        } else if dock_editor
            && shown_in == WindowId::main()
            && let Some((stack, index)) = self.canvas_host_stack()
        {
            PlacementTarget::Tab {
                stack,
                index: index + 1,
            }
        } else {
            window_target(&self.document, shown_in, stack)
        };
        let editor_stack = if dock_editor
            && let PlacementTarget::Window { stack, .. } | PlacementTarget::Tab { stack, .. } =
                &target
        {
            Some(stack.clone())
        } else {
            None
        };
        let sent = submit(
            self,
            Operation::CreatePanel {
                id: id.clone(),
                panel: Panel {
                    kind: definition.kind,
                    title: definition.default_title.into(),
                    canvas: None,
                    worktree,
                    fields,
                },
                target,
            },
        );
        if sent {
            self.focus_when_opened(definition.kind, &id);
        }
        if sent && let Some(stack) = editor_stack {
            self.show_tab(&stack, &id);
            cx.notify();
        }
        if sent && let Some((node, rect)) = focus {
            self.terminal_focus = None;
            self.select_node(Some(node));
            cx.notify();
            // Legacy `focusAndCenter`: the zoom stays.
            self.go_to_rect(rect, window);
        }
        sent
    }
}

impl WorkspaceCanvas {
    /// The checkout a new panel works in, like legacy: the worktree of the
    /// selected node's shown panel, or of the focused panel without a canvas,
    /// while that checkout is ready.
    fn inherited_worktree(&self) -> Option<WorktreeId> {
        if self.canvas().is_none() {
            return self.ready_worktree(&self.focused_panel()?);
        }
        let [node] = self.selection.iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        let mut shown = Vec::new();
        self.active_panels(&self.canvas()?.nodes.get(node)?.dock, &mut shown);
        shown
            .into_iter()
            .find_map(|panel| self.ready_worktree(panel))
    }

    /// The checkout `panel` works in, while that checkout is ready.
    pub(super) fn ready_worktree(&self, panel: &PanelId) -> Option<WorktreeId> {
        let id = self.document.panels.get(panel)?.worktree.as_ref()?;
        (self.document.worktrees.get(id)?.status == WorktreeStatus::Ready).then(|| id.clone())
    }
}

fn main_window_target(document: &Document, stack: DockId) -> PlacementTarget {
    window_target(document, WindowId::main(), stack)
}

fn window_target(document: &Document, window: WindowId, stack: DockId) -> PlacementTarget {
    match document
        .windows
        .get(&window)
        .and_then(|state| state.dock.as_ref())
    {
        Some(dock) => {
            let (stack, index) = first_stack(dock);
            PlacementTarget::Tab { stack, index }
        }
        None => PlacementTarget::Window { window, stack },
    }
}

fn first_stack(dock: &Dock) -> (DockId, usize) {
    match dock {
        Dock::Stack { id, panels } => (id.clone(), panels.len()),
        Dock::Split { children, .. } => first_stack(&children[0]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Axis, BROWSER_DEFINITION, Batch, CanvasId};

    fn add_panel(
        document: &mut Document,
        id: &str,
        kind: PanelKind,
        canvas: Option<CanvasId>,
        target: PlacementTarget,
    ) -> PanelId {
        let id = PanelId::new(id).unwrap();
        document
            .apply_batch(
                &Batch {
                    operations: vec![Operation::CreatePanel {
                        id: id.clone(),
                        panel: Panel {
                            kind,
                            title: id.as_str().into(),
                            canvas,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target,
                    }],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        id
    }

    #[test]
    fn default_native_panel_placement_creates_then_reuses_the_main_stack() {
        let mut document = Document::default();
        let main = DockId::new("primary").unwrap();
        let first = main_window_target(&document, main.clone());
        assert_eq!(
            first,
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: main.clone(),
            }
        );
        let first = add_panel(&mut document, "first", PanelKind::Terminal, None, first);
        let neighboring_stack = DockId::new("neighboring-stack").unwrap();
        let neighbor = add_panel(
            &mut document,
            "neighbor",
            PanelKind::Terminal,
            None,
            PlacementTarget::Split {
                stack: main.clone(),
                new_stack: neighboring_stack.clone(),
                split: DockId::new("main-split").unwrap(),
                axis: Axis::Horizontal,
                ratio: 0.5,
                before: false,
            },
        );
        let target = main_window_target(&document, DockId::new("unused").unwrap());
        assert_eq!(
            target,
            PlacementTarget::Tab {
                stack: main.clone(),
                index: 1,
            }
        );
        let second = add_panel(&mut document, "second", PanelKind::Terminal, None, target);
        let placements = document.placements().unwrap();
        for (index, panel) in [first, second].iter().enumerate() {
            assert_eq!(
                placements[panel],
                Placement::Window {
                    window: WindowId::main(),
                    stack: main.clone(),
                    index,
                }
            );
        }
        assert_eq!(
            placements[&neighbor],
            Placement::Window {
                window: WindowId::main(),
                stack: neighboring_stack,
                index: 0,
            }
        );
    }

    #[test]
    #[ignore = "gap: host-browser-link-loses-source-stack"]
    fn docked_terminal_web_link_places_browser_in_the_source_stack() {
        let mut document = Document::default();
        let window = WindowId::main();
        let first = DockId::new("unrelated-stack").unwrap();
        let source = DockId::new("source-stack").unwrap();
        add_panel(
            &mut document,
            "unrelated-terminal",
            PanelKind::Terminal,
            None,
            PlacementTarget::Window {
                window: window.clone(),
                stack: first.clone(),
            },
        );
        let terminal = add_panel(
            &mut document,
            "link-terminal",
            PanelKind::Terminal,
            None,
            PlacementTarget::Split {
                stack: first,
                new_stack: source.clone(),
                split: DockId::new("main-split").unwrap(),
                axis: Axis::Horizontal,
                ratio: 0.5,
                before: false,
            },
        );

        // The authorized terminal is used to validate the click, but its ID
        // does not reach Browser creation. Exercise that native dock fallback.
        let address = "https://dock-link.example.test/target";
        let browser = PanelId::new("linked-browser").unwrap();
        let target = main_window_target(&document, DockId::new("unused").unwrap());
        document
            .apply_batch(
                &Batch {
                    operations: vec![Operation::CreatePanel {
                        id: browser.clone(),
                        panel: Panel {
                            kind: BROWSER_DEFINITION.kind,
                            title: BROWSER_DEFINITION.default_title.into(),
                            canvas: None,
                            worktree: None,
                            fields: [("url".into(), serde_json::Value::String(address.into()))]
                                .into(),
                        },
                        target,
                    }],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        let placements = document.placements().unwrap();
        assert_eq!(
            placements[&terminal],
            Placement::Window {
                window: window.clone(),
                stack: source.clone(),
                index: 0,
            }
        );
        assert_eq!(document.panels[&browser].fields["url"], address);
        assert_eq!(
            placements[&browser],
            Placement::Window {
                window,
                stack: source,
                index: 1,
            },
            "the new Browser must be a tab of the initiating terminal's stack"
        );
    }

    #[test]
    #[ignore = "gap: host-noncanvas-panel-fallback-ignores-canvas-owner"]
    fn legacy_panel_that_cannot_live_on_canvas_opens_immediately_after_its_owner() {
        let mut document = Document::default();
        let stack = DockId::new("primary").unwrap();
        let first = main_window_target(&document, stack.clone());
        let canvas = CanvasId::new("shown").unwrap();
        add_panel(
            &mut document,
            "shown-canvas",
            PanelKind::Canvas,
            Some(canvas.clone()),
            first,
        );
        add_panel(
            &mut document,
            "canvas-terminal",
            PanelKind::Terminal,
            None,
            PlacementTarget::CanvasNode {
                canvas,
                node: NodeId::new("selected").unwrap(),
                stack: DockId::new("selected-terminal").unwrap(),
                rect: Rect {
                    x: 10.0,
                    y: 10.0,
                    width: 400.0,
                    height: 300.0,
                },
            },
        );
        let trailing = main_window_target(&document, DockId::new("unused").unwrap());
        add_panel(
            &mut document,
            "trailing-tab",
            PanelKind::Terminal,
            None,
            trailing,
        );

        let new_canvas = main_window_target(&document, DockId::new("alternate").unwrap());
        assert_eq!(
            new_canvas,
            PlacementTarget::Tab { stack, index: 1 },
            "a non-Canvas-hostable panel should precede the unrelated trailing tab"
        );
    }
}
