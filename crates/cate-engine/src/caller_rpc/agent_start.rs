//! `cate agent start` and `cate agent types`: a terminal running the CLI
//! starts an agent in a new terminal panel next to it (legacy
//! `cate.agent.start`). The runtime places the panel, reserves its session
//! for the agent, launches the CLI's interactive session and queues the
//! prompt for it like any other.
use super::CallerService;
use cate_model::{
    AgentProvider, CanvasId, DockId, Document, EDITOR_DEFINITION, NodeId, Operation, Panel,
    PanelId, PanelKind, Placement, PlacementTarget, Rect, TERMINAL_DEFINITION,
    TERMINAL_TITLE_OVERRIDE, WorktreeId, WorktreeStatus,
};
use cate_protocol::{
    DocumentCommandError as CommandError, RpcError, RpcErrorCode as Code, external_api as api,
    terminal_rpc as rpc,
};
use std::collections::BTreeMap;

/// Space between the caller and the agent's panel on a canvas.
const GAP: f64 = 24.0;
/// How far down a canvas the start looks for free space.
const PLACEMENT_TRIES: usize = 32;
const HOOKS_OFF: &str = "agent-hooks-not-ready: its Cate integration is not on in this checkout; turn it on in Settings";
/// Legacy titled an unnamed agent panel after the start of its prompt.
const PROMPT_TITLE_CHARS: usize = 54;

fn error(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn session_error(cause: crate::TerminalSessionError) -> RpcError {
    use crate::TerminalSessionError as E;
    match cause {
        E::Busy | E::Capacity => error(Code::ResourceExhausted, "terminals are busy"),
        E::Conflict => error(Code::Conflict, "the agent terminal was taken"),
        E::InvalidCommand => error(Code::InvalidRequest, "invalid agent start"),
        E::NotReady => error(Code::Gone, "that agent CLI is not installed here"),
        _ => error(Code::Gone, "the agent terminal is unavailable"),
    }
}

impl CallerService {
    pub(super) async fn agent_types(&self) -> Result<Vec<api::AgentType>, RpcError> {
        self.trust
            .caller_target(&self.token, api::AGENT_TYPES)
            .await
            .map_err(|_| error(Code::Unauthorized, "agent read access is off"))?;
        let sessions = self
            .sessions
            .as_ref()
            .ok_or_else(|| error(Code::Gone, "terminals are unavailable"))?;
        let found = sessions
            .agent_providers_after_login()
            .await
            .map_err(session_error)?;
        let ready = self.hook_ready_agents(None).await?;
        Ok(AgentProvider::ALL
            .into_iter()
            .map(|agent_id| api::AgentType {
                agent_id,
                display_name: agent_id.definition().display_name.into(),
                ready: found.contains(&agent_id) && ready.contains(&agent_id),
            })
            .collect())
    }

    async fn hook_ready_agents(
        &self,
        checkout: Option<String>,
    ) -> Result<Vec<AgentProvider>, RpcError> {
        self.trust
            .hook_ready_agents(checkout)
            .await
            .map_err(|_| error(Code::Gone, "the agent settings are unavailable"))
    }

    pub(super) async fn start_agent(
        &self,
        request: api::AgentStartRequest,
    ) -> Result<api::AgentStarted, RpcError> {
        if !request.valid() {
            return Err(error(Code::InvalidRequest, "invalid agent start"));
        }
        let state = self
            .trust
            .caller_target(&self.token, api::AGENT_START)
            .await
            .map_err(|_| error(Code::Unauthorized, "agent control access is off"))?;
        let caller = state.cursor.caller.panel;
        let sessions = self
            .sessions
            .as_ref()
            .ok_or_else(|| error(Code::Gone, "terminals are unavailable"))?;
        // The CLIs come from the login PATH: resolve before placing anything.
        let found = sessions
            .agent_providers_after_login()
            .await
            .map_err(session_error)?;
        // Without its hooks no prompt could be confirmed, so none is started.
        let document = self
            .document
            .snapshot()
            .await
            .map_err(|_| error(Code::Gone, "the workspace document is unavailable"))?;
        let checkout = request
            .worktree_id
            .as_ref()
            .or_else(|| document.document.panels.get(&caller)?.worktree.as_ref())
            .and_then(|id| Some(document.document.worktrees.get(id)?.path.clone()));
        let ready = self.hook_ready_agents(checkout).await?;
        if found.is_empty() {
            return Err(error(Code::Gone, "no agent CLI is installed here"));
        }
        let agent_id = match request.agent_id {
            Some(agent) if !found.contains(&agent) => {
                return Err(error(Code::Gone, "that agent CLI is not installed here"));
            }
            Some(agent) if !ready.contains(&agent) => {
                return Err(error(Code::Conflict, HOOKS_OFF));
            }
            Some(agent) => agent,
            None => found
                .into_iter()
                .find(|agent| ready.contains(agent))
                .ok_or_else(|| {
                    error(
                        Code::Conflict,
                        "agent-hooks-not-ready: no installed agent CLI has its Cate integration on in this checkout",
                    )
                })?,
        };
        let (size, history_lines, palette) = sessions
            .launch_viewport(&caller)
            .ok_or_else(|| error(Code::Gone, "the calling terminal is gone"))?;
        let title = request.title.as_deref().map(str::trim);
        let panel = Panel {
            kind: PanelKind::Terminal,
            title: title.map_or_else(|| prompt_title(&request.prompt), str::to_owned),
            canvas: None,
            worktree: None,
            fields: BTreeMap::from([(
                TERMINAL_TITLE_OVERRIDE.into(),
                serde_json::Value::Bool(title.is_some()),
            )]),
        };
        let canvas = request.canvas_panel_id.clone();
        let worktree = request.worktree_id.clone();
        let plan_caller = caller.clone();
        let created = self
            .document
            .create_agent_panel(Box::new(move |document, counter| {
                plan_agent_panel(
                    document,
                    &plan_caller,
                    canvas.as_deref(),
                    worktree,
                    panel,
                    counter,
                )
            }))
            .await
            .map_err(|cause| match cause {
                CommandError::InvalidBatch(message) => RpcError {
                    code: Code::InvalidRequest,
                    message,
                },
                _ => error(Code::Gone, "the workspace document is unavailable"),
            })?;
        let session = sessions
            .snapshot()
            .map_err(session_error)?
            .into_iter()
            .find(|session| session.id.panel == created)
            .map(|session| session.id);
        let launched = match session {
            Some(session) => sessions
                .launch_configured_agent(rpc::AgentLaunchRequest {
                    provider: agent_id,
                    prompt: Some(request.prompt.trim().into()),
                    terminal: rpc::ShellLaunchRequest {
                        session,
                        operation: 1,
                        size,
                        history_lines,
                        palette,
                    },
                    setup: None,
                })
                .await
                .map_err(session_error),
            None => Err(error(Code::Gone, "the agent terminal is unavailable")),
        };
        // Either way the panel is an ordinary terminal from here on.
        sessions.release_agent_reservation(&created);
        match launched?.outcome {
            rpc::LaunchOutcome::Started { .. } => Ok(api::AgentStarted {
                panel_id: created,
                agent_id,
            }),
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::AgentHooksOff,
            } => Err(error(Code::Conflict, HOOKS_OFF)),
            rpc::LaunchOutcome::Rejected { .. } => {
                Err(error(Code::Conflict, "the agent could not start"))
            }
        }
    }
}

fn prompt_title(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(PROMPT_TITLE_CHARS)
        .collect()
}

fn invalid(message: &str) -> CommandError {
    CommandError::InvalidBatch(message.into())
}

/// The new terminal panel: on `canvas` (a canvas panel ID or unique prefix)
/// beside its last node, else next to the caller — beside it on its canvas,
/// or as the next tab of its dock. It runs in `worktree`, else the caller's
/// checkout. A Files panel (`cate editor open`) is planned the same way but
/// shows a file of the workspace root when no worktree is given.
pub(super) fn plan_agent_panel(
    document: &Document,
    caller: &PanelId,
    canvas: Option<&str>,
    worktree: Option<WorktreeId>,
    mut panel: Panel,
    counter: u64,
) -> Result<(PanelId, Operation), CommandError> {
    let (prefix, size) = match panel.kind {
        PanelKind::Editor => ("editor", EDITOR_DEFINITION.default_size),
        _ => ("agent", TERMINAL_DEFINITION.default_size),
    };
    let id = PanelId::new(format!("{prefix}-{counter}")).map_err(|_| invalid("panel ID"))?;
    let node = NodeId::new(format!("{prefix}-{counter}-node")).map_err(|_| invalid("node ID"))?;
    let stack = DockId::new(format!("{prefix}-{counter}-stack")).map_err(|_| invalid("dock ID"))?;
    if document.panels.contains_key(&id) {
        return Err(invalid("the new agent panel ID is taken"));
    }
    let caller_panel = document
        .panels
        .get(caller)
        .ok_or_else(|| invalid("the calling panel is gone"))?;
    panel.worktree = match worktree {
        Some(worktree) => {
            if document
                .worktrees
                .get(&worktree)
                .is_none_or(|known| known.status != WorktreeStatus::Ready)
            {
                return Err(invalid("that worktree is not ready"));
            }
            Some(worktree)
        }
        None if panel.kind == PanelKind::Editor => None,
        None => caller_panel.worktree.clone(),
    };
    let placements = document
        .placements()
        .map_err(|_| invalid("the workspace layout is invalid"))?;
    let target = if let Some(selector) = canvas {
        let canvas = resolve_canvas(document, selector)?;
        let nodes = &document.canvases.get(&canvas).map(|c| &c.nodes);
        let rect = match nodes.and_then(|nodes| {
            nodes
                .values()
                .max_by(|a, b| (a.rect.x + a.rect.width).total_cmp(&(b.rect.x + b.rect.width)))
        }) {
            Some(last) => free_rect(document, &canvas, beside(last.rect)),
            None => Rect {
                x: 0.0,
                y: 0.0,
                width: size.width,
                height: size.height,
            },
        };
        PlacementTarget::CanvasNode {
            canvas,
            node,
            stack,
            rect,
        }
    } else {
        match placements.get(caller) {
            Some(Placement::Canvas {
                canvas,
                node: caller_node,
                ..
            }) => {
                let rect = document.canvases[canvas].nodes[caller_node].rect;
                PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node,
                    stack,
                    rect: free_rect(document, canvas, beside(rect)),
                }
            }
            Some(Placement::Window { stack, index, .. }) => PlacementTarget::Tab {
                stack: stack.clone(),
                index: index + 1,
            },
            None => return Err(invalid("the calling panel is not placed")),
        }
    };
    Ok((id.clone(), Operation::CreatePanel { id, panel, target }))
}

fn beside(rect: Rect) -> Rect {
    Rect {
        x: rect.x + rect.width + GAP,
        ..rect
    }
}

/// `start`, or the first free spot below it.
fn free_rect(document: &Document, canvas: &CanvasId, start: Rect) -> Rect {
    let Some(nodes) = document.canvases.get(canvas).map(|c| &c.nodes) else {
        return start;
    };
    let overlaps = |r: &Rect| {
        nodes.values().any(|node| {
            let n = node.rect;
            r.x < n.x + n.width
                && n.x < r.x + r.width
                && r.y < n.y + n.height
                && n.y < r.y + r.height
        })
    };
    let mut rect = start;
    for _ in 0..PLACEMENT_TRIES {
        if !overlaps(&rect) {
            return rect;
        }
        rect.y += rect.height + GAP;
    }
    start
}

fn resolve_canvas(document: &Document, selector: &str) -> Result<CanvasId, CommandError> {
    let canvases: Vec<_> = document
        .panels
        .iter()
        .filter(|(_, panel)| panel.kind == PanelKind::Canvas)
        .filter_map(|(id, panel)| Some((id, panel.canvas.as_ref()?)))
        .collect();
    if let Some((_, canvas)) = canvases.iter().find(|(id, _)| id.as_str() == selector) {
        return Ok((*canvas).clone());
    }
    let mut matches = canvases
        .iter()
        .filter(|(id, _)| id.as_str().starts_with(selector));
    match (matches.next(), matches.next()) {
        (Some((_, canvas)), None) => Ok((*canvas).clone()),
        (Some(_), Some(_)) => Err(invalid("that canvas prefix names several canvas panels")),
        _ => Err(invalid("no canvas panel has that ID")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Batch, Dock, Placement};

    fn terminal(title: &str) -> Panel {
        Panel {
            kind: PanelKind::Terminal,
            title: title.into(),
            canvas: None,
            worktree: None,
            fields: BTreeMap::new(),
        }
    }

    fn apply(document: &mut Document, operation: Operation) {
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

    fn rect(x: f64, y: f64) -> Rect {
        Rect {
            x,
            y,
            width: 540.0,
            height: 500.0,
        }
    }

    fn on_canvas(document: &mut Document, id: &str, at: Rect) {
        let canvas_panel = PanelId::new("canvas").unwrap();
        if !document.panels.contains_key(&canvas_panel) {
            apply(
                document,
                Operation::CreatePanel {
                    id: canvas_panel,
                    panel: Panel {
                        kind: PanelKind::Canvas,
                        title: "Canvas".into(),
                        canvas: Some(CanvasId::new("c").unwrap()),
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::Window {
                        window: cate_model::WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                },
            );
        }
        apply(
            document,
            Operation::CreatePanel {
                id: PanelId::new(id).unwrap(),
                panel: terminal(id),
                target: PlacementTarget::CanvasNode {
                    canvas: CanvasId::new("c").unwrap(),
                    node: NodeId::new(format!("{id}-node")).unwrap(),
                    stack: DockId::new(format!("{id}-stack")).unwrap(),
                    rect: at,
                },
            },
        );
    }

    fn placed(document: &Document, caller: &str, canvas: Option<&str>) -> (Document, PanelId) {
        let (id, operation) = plan_agent_panel(
            document,
            &PanelId::new(caller).unwrap(),
            canvas,
            None,
            terminal("task"),
            7,
        )
        .unwrap();
        let mut next = document.clone();
        apply(&mut next, operation);
        (next, id)
    }

    #[test]
    fn a_started_agent_lands_beside_its_caller_in_free_canvas_space() {
        let mut document = Document::default();
        on_canvas(&mut document, "caller", rect(0.0, 0.0));
        // The spot to the right is taken: the panel goes below it.
        on_canvas(&mut document, "other", rect(564.0, 0.0));
        let (next, id) = placed(&document, "caller", None);
        assert_eq!(id.as_str(), "agent-7");
        let Some(Placement::Canvas { canvas, node, .. }) = next.placements().unwrap().remove(&id)
        else {
            panic!("agent panel is not on the canvas");
        };
        assert_eq!(canvas.as_str(), "c");
        assert_eq!(next.canvases[&canvas].nodes[&node].rect, rect(564.0, 524.0));
    }

    #[test]
    fn a_docked_caller_gets_the_agent_as_its_next_tab() {
        let mut document = Document::default();
        apply(
            &mut document,
            Operation::CreatePanel {
                id: PanelId::new("caller").unwrap(),
                panel: terminal("caller"),
                target: PlacementTarget::Window {
                    window: cate_model::WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            },
        );
        let (next, id) = placed(&document, "caller", None);
        let Some(Dock::Stack { panels, .. }) =
            next.windows[&cate_model::WindowId::main()].dock.as_ref()
        else {
            panic!("main dock is no stack");
        };
        assert_eq!(panels, &vec![PanelId::new("caller").unwrap(), id]);
    }

    #[test]
    fn an_explicit_canvas_takes_the_agent_beside_its_rightmost_node() {
        let mut document = Document::default();
        on_canvas(&mut document, "caller", rect(0.0, 0.0));
        on_canvas(&mut document, "far", rect(2000.0, 100.0));
        let (next, id) = placed(&document, "caller", Some("canv"));
        let Some(Placement::Canvas { canvas, node, .. }) = next.placements().unwrap().remove(&id)
        else {
            panic!("agent panel is not on the canvas");
        };
        let placed_node = &next.canvases[&canvas].nodes[&node];
        assert_eq!(placed_node.rect, rect(2564.0, 100.0));
        assert_eq!(
            placed_node.dock,
            Dock::Stack {
                id: DockId::new("agent-7-stack").unwrap(),
                panels: vec![id],
            }
        );
        assert!(
            plan_agent_panel(
                &document,
                &PanelId::new("caller").unwrap(),
                Some("nope"),
                None,
                terminal("task"),
                8,
            )
            .is_err()
        );
    }

    #[test]
    fn an_unnamed_agent_is_titled_after_its_prompt() {
        assert_eq!(prompt_title("  fix\n the   build "), "fix the build");
        assert_eq!(prompt_title(&"x".repeat(80)).len(), PROMPT_TITLE_CHARS);
    }
}
