use super::{
    WorkspaceCanvas, camera::center_of, dropped_files::DroppedAt, placement_picker::Spot,
    surface_picker::surface_registry,
};
use cate_client::WindowDocks;
use cate_model::{
    Batch, CanvasId, DockId, Document, NodeId, Operation, Panel, PanelDefinition, PanelId,
    PanelKind, Placement, PlacementTarget, Point, Rect, WindowId, WindowPlace, WorktreeId,
    WorktreeStatus,
    canvas::{PlacementPlan, RegionGrowth},
};
use gpui_kit::{Context, Window};
use std::{borrow::Cow, collections::BTreeMap};

/// The checkout a new panel starts in; None is the workspace folder.
#[derive(Clone, Debug)]
pub(super) enum StartsIn {
    /// This one, whatever area the panel lands in.
    Picked(Option<WorktreeId>),
    /// The one of the bound area it lands in, else this one.
    Inherited(Option<WorktreeId>),
}

impl StartsIn {
    /// With the center of a new panel at `rect` on `canvas`.
    fn landed(self, document: &Document, at: Option<(&CanvasId, Rect)>) -> Option<WorktreeId> {
        match self {
            Self::Picked(worktree) => worktree,
            Self::Inherited(worktree) => at
                .and_then(|(canvas, rect)| document.area_worktree_at(canvas, rect))
                .cloned()
                .or(worktree),
        }
    }
}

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
        let spots = std::mem::replace(&mut self.placement_spots, 1);
        for definition in surface_registry().missing_pull_request_panels(&self.document, &worktree)
        {
            self.dock_state.place_at = match self.plan_new_node(definition, window) {
                Some(PlacementPlan::Place(spot)) => Some(spot.rect),
                Some(PlacementPlan::Pick(spots)) => spots.first().map(|spot| spot.rect),
                None => None,
            }
            .map(|rect| Point {
                x: rect.x + rect.width / 2.0,
                y: rect.y + rect.height / 2.0,
            });
            self.new_panel_in(definition.kind, Some(worktree.clone()), window, cx);
        }
        self.dock_state.place_at = None;
        self.placement_spots = spots;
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
        let worktree = match self.dock_state.spawn_worktree.clone() {
            Some(picked) => StartsIn::Picked(picked),
            None => StartsIn::Inherited(self.inherited_worktree()),
        };
        // A new-panel button dragged onto the canvas places the panel there.
        let spot = match (
            self.dock_state.dropped_at.take(),
            self.dock_state.place_at.take(),
        ) {
            (Some(DroppedAt::Canvas(rect)), _) => Some(Spot::Placed(rect.into())),
            (Some(DroppedAt::Dock), _) => None,
            (None, Some(center)) => Some(Spot::Dropped(center)),
            (None, None) => match self.plan_new_node(definition, window) {
                None => None,
                Some(PlacementPlan::Place(spot)) => Some(Spot::Placed(spot)),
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
        worktree: StartsIn,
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
        let mut grows = Vec::new();
        let dock_editor = definition.kind == PanelKind::Editor && spot.is_none();
        let target = if let Some(canvas_id) = self.canvas.clone()
            && let Some(spot) = spot
        {
            let node = NodeId::new(format!("{role}-node-{suffix:032x}")).expect("valid node id");
            let size = definition.default_size;
            let (rect, centered) = match spot {
                Spot::Dropped(center) => (
                    Rect {
                        x: center.x - size.width / 2.0,
                        y: center.y - size.height / 2.0,
                        width: size.width,
                        height: size.height,
                    },
                    false,
                ),
                Spot::Placed(spot) => {
                    grows = spot.grows;
                    (spot.rect, true)
                }
            };
            if !rect.is_valid() {
                return false;
            }
            focus = Some((node.clone(), rect, centered));
            PlacementTarget::CanvasNode {
                canvas: canvas_id,
                node,
                stack,
                rect,
            }
        } else {
            let near = match dock_editor.then_some(self.canvas.as_ref()).flatten() {
                Some(canvas) => canvas_panel(&self.document, canvas).cloned(),
                None => self.focused_panel(),
            };
            window_target(&self.document, near.as_ref())
        };
        // A page or file the person opened in the main window is shown.
        let opens_shown = dock_editor || definition.kind == PanelKind::Browser && focus.is_none();
        let shown_stack = opens_shown
            .then(|| stack_joined(&self.document, &self.windows, &target))
            .flatten();
        let at = match &target {
            PlacementTarget::CanvasNode { canvas, rect, .. } => Some((canvas, *rect)),
            _ => None,
        };
        // The areas it goes into grow first, and shrink again if it fails.
        let resized = |grows: &[RegionGrowth]| match &at {
            Some((canvas, _)) => self.document.growth_changes(canvas, grows),
            None => Vec::new(),
        };
        let room = resized(&grows);
        for grown in &mut grows {
            grown.to = grown.region;
        }
        let shrunk = resized(&grows);
        let mut document = Cow::Borrowed(&*self.document);
        if !room.is_empty() {
            let grown = Batch {
                operations: room.clone(),
                discard: BTreeMap::new(),
            };
            if document.to_mut().apply_batch(&grown, |_| Ok(())).is_err() {
                return false;
            }
        }
        let worktree = worktree.landed(&document, at);
        if !room.is_empty() && !self.submit_items(room) {
            return false;
        }
        let worktree = worktree.filter(|_| definition.holds_worktree());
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
        if !sent && !shrunk.is_empty() {
            self.submit_items(shrunk);
        }
        if sent {
            self.focus_when_opened(definition.kind, &id);
        }
        if sent && let Some(stack) = shown_stack {
            self.show_tab(&stack, &id);
            cx.notify();
        }
        if sent && let Some((node, rect, centered)) = focus {
            self.terminal_focus = None;
            self.select_node(Some(node));
            cx.notify();
            if centered {
                self.move_camera(Some(center_of(rect)), None, window);
            }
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
        let node = self.sole_node()?;
        let mut shown = Vec::new();
        self.active_panels(&self.canvas()?.nodes.get(node)?.dock, &mut shown);
        shown
            .into_iter()
            .find_map(|panel| self.ready_worktree(panel))
    }

    /// The ready worktree of the bound area the node of `panel` lies in.
    pub(super) fn area_worktree_of(&self, panel: &PanelId) -> Option<WorktreeId> {
        let (canvas, _, node) = self.document.canvas_node_of(panel)?;
        self.ready_area_worktree(canvas, node.rect)
    }

    /// The ready worktree of the bound area a node at `rect` lands in.
    pub(super) fn ready_area_worktree(&self, canvas: &CanvasId, rect: Rect) -> Option<WorktreeId> {
        let id = self.document.area_worktree_at(canvas, rect)?;
        let ready = self.document.worktrees.get(id)?.status == WorktreeStatus::Ready;
        ready.then(|| id.clone())
    }

    /// The checkout `panel` works in, while that checkout is ready.
    pub(super) fn ready_worktree(&self, panel: &PanelId) -> Option<WorktreeId> {
        let id = self.document.panels.get(panel)?.worktree.as_ref()?;
        (self.document.worktrees.get(id)?.status == WorktreeStatus::Ready).then(|| id.clone())
    }
}

/// Where a panel that goes into a window opens: right after `near`, or after
/// the canvas panel showing the canvas `near` is on, else last in the main
/// window.
fn window_target(document: &Document, near: Option<&PanelId>) -> PlacementTarget {
    let beside = near.and_then(|near| {
        let placements = document.placements().ok()?;
        let near = match placements.get(near)? {
            Placement::Window { .. } => near,
            Placement::Canvas { canvas, .. } => canvas_panel(document, canvas)?,
        };
        match placements.get(near)? {
            Placement::Window { window, .. } => {
                Some(PlacementTarget::after(window.clone(), near.clone()))
            }
            Placement::Canvas { .. } => None,
        }
    });
    beside.unwrap_or_else(|| PlacementTarget::window(WindowId::main()))
}

/// The panel showing `canvas`.
fn canvas_panel<'a>(document: &'a Document, canvas: &CanvasId) -> Option<&'a PanelId> {
    let mut panels = document.panels.iter();
    panels.find_map(|(id, record)| (record.canvas.as_ref() == Some(canvas)).then_some(id))
}

/// The stack of this client a new panel joins at a window `target`.
fn stack_joined(
    document: &Document,
    windows: &WindowDocks,
    target: &PlacementTarget,
) -> Option<DockId> {
    let PlacementTarget::Window { window, place } = target else {
        return None;
    };
    let listed = document.window_panels(window);
    let before = match place {
        WindowPlace::After(panel) => panel,
        WindowPlace::Last => listed.last()?,
        WindowPlace::First => listed.first()?,
    };
    let (stack, _) = windows.get(window)?.stack_of(before)?;
    Some(stack.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P1-C13: a picked checkout, then the one of the bound area, then the one
    /// of the panel it came from.
    #[test]
    fn a_panel_made_in_a_bound_area_starts_in_its_worktree_unless_one_was_picked() {
        use cate_model::{AreaId, CanvasArea, CanvasItem, Worktree};
        let id = |id: &str| WorktreeId::new(id).unwrap();
        let canvas = CanvasId::new("c").unwrap();
        let rect = |x, size| Rect {
            x,
            y: 0.0,
            width: size,
            height: size,
        };
        let mut document = Document::default();
        let mut operations = vec![Operation::CreatePanel {
            id: PanelId::new("canvas").unwrap(),
            panel: Panel {
                kind: PanelKind::Canvas,
                title: "Canvas".into(),
                canvas: Some(canvas.clone()),
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: PlacementTarget::window(cate_model::WindowId::main()),
        }];
        operations.push(Operation::SetWorktree {
            id: id("bound"),
            worktree: Worktree {
                path: "/bound".into(),
                color: "blue".into(),
                label: None,
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        });
        operations.push(Operation::AddItem {
            canvas: canvas.clone(),
            item: CanvasItem::Area {
                id: AreaId::new("api").unwrap(),
                area: CanvasArea {
                    rect: rect(0.0, 1000.0),
                    title: "API".into(),
                    worktree: Some(id("bound")),
                    creation: 1,
                },
            },
        });
        let batch = Batch {
            operations,
            discard: BTreeMap::new(),
        };
        document.apply_batch(&batch, |_| Ok(())).unwrap();
        let inside = Some((&canvas, rect(100.0, 200.0)));
        let outside = Some((&canvas, rect(5000.0, 200.0)));
        let from = StartsIn::Inherited(Some(id("source")));
        assert_eq!(from.clone().landed(&document, inside), Some(id("bound")));
        assert_eq!(from.clone().landed(&document, outside), Some(id("source")));
        assert_eq!(from.landed(&document, None), Some(id("source")));
        let picked = StartsIn::Picked(Some(id("picked")));
        assert_eq!(picked.landed(&document, inside), Some(id("picked")));
        assert_eq!(StartsIn::Picked(None).landed(&document, inside), None);
    }
    use cate_model::{Axis, BROWSER_DEFINITION, Dock};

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
    fn a_new_panel_opens_after_the_focused_one_else_last_in_the_main_window() {
        let mut document = Document::default();
        let add = |document: &mut Document, id, near: Option<&PanelId>| {
            let target = window_target(document, near);
            add_panel(document, id, PanelKind::Terminal, None, target)
        };
        let first = add(&mut document, "first", None);
        let second = add(&mut document, "second", None);
        let beside = add(&mut document, "beside", Some(&first));
        assert_eq!(
            document.window_panels(&WindowId::main()),
            [first.clone(), beside, second.clone()]
        );
        // The stack this client shows it in is the one its neighbour is in.
        let stack = |id: &str, panel: &PanelId| Dock::Stack {
            id: DockId::new(id).unwrap(),
            panels: vec![panel.clone()],
        };
        let split = Dock::Split {
            id: DockId::new("split").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![stack("left", &first), stack("right", &second)],
        };
        let windows = WindowDocks::from([(WindowId::main(), split)]);
        for (near, joined) in [(Some(&first), "left"), (None, "right")] {
            let target = window_target(&document, near);
            let stack = stack_joined(&document, &windows, &target);
            assert_eq!(stack.unwrap().as_str(), joined);
        }
    }

    #[test]
    fn docked_terminal_web_link_opens_the_browser_right_after_the_terminal() {
        let mut document = Document::default();
        let window = WindowId::main();
        let terminal = add_panel(
            &mut document,
            "link-terminal",
            PanelKind::Terminal,
            None,
            PlacementTarget::window(window.clone()),
        );
        add_panel(
            &mut document,
            "unrelated-terminal",
            PanelKind::Terminal,
            None,
            PlacementTarget::window(window.clone()),
        );

        let address = "https://dock-link.example.test/target";
        let browser = PanelId::new("linked-browser").unwrap();
        let target = window_target(&document, Some(&terminal));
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
                index: 0,
            }
        );
        assert_eq!(document.panels[&browser].fields["url"], address);
        assert_eq!(
            placements[&browser],
            Placement::Window { window, index: 1 },
            "the new Browser must follow the terminal of the link"
        );
    }

    #[test]
    fn legacy_panel_that_cannot_live_on_canvas_opens_immediately_after_its_owner() {
        let mut document = Document::default();
        let first = window_target(&document, None);
        let canvas = CanvasId::new("shown").unwrap();
        let host = add_panel(
            &mut document,
            "shown-canvas",
            PanelKind::Canvas,
            Some(canvas.clone()),
            first,
        );
        let selected = add_panel(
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
        let trailing = window_target(&document, None);
        add_panel(
            &mut document,
            "trailing-tab",
            PanelKind::Terminal,
            None,
            trailing,
        );

        let new_canvas = window_target(&document, Some(&selected));
        assert_eq!(
            new_canvas,
            PlacementTarget::after(WindowId::main(), host),
            "a non-Canvas-hostable panel should precede the unrelated trailing tab"
        );
    }
}
