//! `cate agent start` and `cate agent types`: a terminal running the CLI
//! starts an agent in a new terminal panel next to it, or in an idle one
//! (legacy `cate.agent.start`). The runtime places the panel, reserves its
//! session for the agent, launches the CLI's interactive session and queues
//! the prompt for it like any other.
use super::CallerService;
use cate_model::{
    AgentProvider, BROWSER_DEFINITION, Batch, CANVAS_DEFINITION, CanvasId, DockId, Document,
    EDITOR_DEFINITION, NodeId, Operation, Panel, PanelDefinition, PanelId, PanelKind, Placement,
    PlacementSubject, PlacementTarget, Point, REVIEW_DEFINITION, Rect, SURFACE_DEFINITION,
    TERMINAL_DEFINITION, TERMINAL_TITLE_OVERRIDE, WorktreeId, WorktreeStatus,
    canvas::{new_node_spot, nudge_to_free},
};
use cate_protocol::{
    DocumentCommandError as CommandError, RpcError, RpcErrorCode as Code, agent_rpc as agent,
    external_api as api, terminal_rpc as rpc,
};
use std::{borrow::Cow, collections::BTreeMap};

/// The IDs of agent panels begin with it.
const AGENT_PANEL: &str = "agent";
const NONE_READY: &str = "agent-hooks-not-ready: No agent CLI is installed on this computer, or all are off in Settings → Agents.";
const IDLE_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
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
        agent_types(&self.trust, sessions).await
    }

    async fn configured_agents(
        &self,
        checkout: Option<String>,
    ) -> Result<Vec<AgentProvider>, RpcError> {
        self.trust
            .configured_agents(checkout)
            .await
            .map_err(|_| error(Code::Gone, "the checkout is unavailable"))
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
        let document = self.workspace_document().await?;
        let reused = match &request.terminal_panel_id {
            Some(selector) => {
                let panel = resolve_terminal(&document.document, selector)?;
                if panel == caller {
                    return Err(error(
                        Code::InvalidRequest,
                        "agent-cannot-replace-caller-terminal",
                    ));
                }
                idle_terminal(sessions, &panel).await?;
                Some(panel)
            }
            None => None,
        };
        // The CLIs come from the login PATH: resolve before placing anything.
        let found = sessions
            .agent_providers_after_login()
            .await
            .map_err(session_error)?;
        // Without its hooks no prompt could be confirmed, so none is started.
        // The agent is picked before any worktree exists, so a refused start
        // leaves none.
        let checkout = if request.new_worktree.is_some() {
            None
        } else {
            request
                .worktree_id
                .as_ref()
                .or_else(|| document.document.panels.get(&caller)?.worktree.as_ref())
                .and_then(|id| Some(document.document.worktrees.get(id)?.path.clone()))
        };
        // A named agent only has to be on. Without one, the first the
        // project is set up for, else the first on the computer.
        let agent_id = match request.agent_id {
            Some(agent) if !self.trust.hooks_on(agent) => return Err(off(agent)),
            Some(agent) if !found.contains(&agent) => {
                return Err(error(Code::Gone, "that agent CLI is not installed here"));
            }
            Some(agent) => agent,
            None => {
                let configured = self.configured_agents(checkout).await?;
                let on: Vec<_> = found
                    .into_iter()
                    .filter(|&agent| self.trust.hooks_on(agent))
                    .collect();
                on.iter()
                    .copied()
                    .find(|agent| configured.contains(agent))
                    .or_else(|| on.first().copied())
                    .ok_or_else(|| error(Code::Conflict, NONE_READY))?
            }
        };
        let (size, history_lines, palette) = reused
            .as_ref()
            .and_then(|panel| sessions.launch_viewport(panel))
            .or_else(|| sessions.launch_viewport(&caller))
            .ok_or_else(|| error(Code::Gone, "the calling terminal is gone"))?;
        let viewport = Viewport {
            size,
            history_lines,
            palette,
        };
        let Some(name) = request.new_worktree.clone() else {
            let worktree = request.worktree_id.clone();
            return self
                .run_agent(
                    sessions, request, caller, reused, agent_id, worktree, viewport,
                )
                .await;
        };
        let worktree =
            crate::repository::start_agent_worktree(&self.trust, &self.document, sessions, name)
                .await?;
        let lent = reused.clone();
        let was = match &lent {
            Some(panel) => self
                .workspace_document()
                .await?
                .document
                .panels
                .get(panel)
                .and_then(|panel| panel.worktree.clone()),
            None => None,
        };
        let started = self
            .run_agent(
                sessions,
                request,
                caller,
                reused,
                agent_id,
                Some(worktree.clone()),
                viewport,
            )
            .await;
        // Removing the worktree closes its panels; a person's terminal that
        // was lent to the agent goes back first.
        if started.is_err()
            && let Some(panel) = lent
        {
            self.return_panel(panel, &worktree, was).await;
        }
        if started.is_err()
            && let Err(cause) = crate::repository::discard_agent_worktree(
                &self.trust,
                &self.document,
                sessions,
                worktree,
            )
            .await
        {
            eprintln!(
                "The worktree of an agent that did not start was kept: {}",
                cause.message
            );
        }
        started
    }

    /// Puts `panel` back into checkout `was`, if it still works in `made`.
    async fn return_panel(&self, panel: PanelId, made: &WorktreeId, was: Option<WorktreeId>) {
        let made = made.clone();
        let returned = self
            .document
            .create_agent_panel(Box::new(move |document, _| {
                let record = document
                    .panels
                    .get(&panel)
                    .filter(|record| record.worktree.as_ref() == Some(&made))
                    .ok_or_else(|| invalid("terminal-not-found"))?;
                let record = Panel {
                    worktree: was,
                    ..record.clone()
                };
                let operation = Operation::ReplacePanel {
                    id: panel.clone(),
                    panel: record,
                };
                Ok((panel, vec![operation]))
            }))
            .await;
        if let Err(cause) = returned {
            eprintln!(
                "The terminal of an agent that did not start stayed in its worktree: {cause:?}"
            );
        }
    }

    async fn workspace_document(
        &self,
    ) -> Result<std::sync::Arc<cate_protocol::DocumentSnapshot>, RpcError> {
        self.document
            .snapshot()
            .await
            .map_err(|_| error(Code::Gone, "the workspace document is unavailable"))
    }

    /// Run the chosen agent in `reused`, else in a new panel.
    #[allow(clippy::too_many_arguments)]
    async fn run_agent(
        &self,
        sessions: &crate::TerminalSessions,
        request: api::AgentStartRequest,
        caller: PanelId,
        reused: Option<PanelId>,
        agent_id: AgentProvider,
        worktree: Option<WorktreeId>,
        viewport: Viewport,
    ) -> Result<api::AgentStarted, RpcError> {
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
        let position = request.position;
        let replaced = reused.clone();
        let created = self
            .document
            .create_agent_panel(Box::new(move |document, counter| {
                if let Some(panel) = replaced {
                    return plan_reused_panel(document, &caller, panel, worktree);
                }
                plan_agent_panel(
                    document,
                    &caller,
                    canvas.as_deref().map(|canvas| (canvas, position)),
                    worktree,
                    AGENT_PANEL,
                    panel,
                    counter,
                )
            }))
            .await;
        let created = match created {
            Ok(created) => created,
            Err(cause) => {
                // Something may have started in it since the check above.
                if let Some(panel) = &reused {
                    idle_terminal(sessions, panel).await?;
                }
                return Err(match cause {
                    CommandError::InvalidBatch(message) => RpcError {
                        code: Code::InvalidRequest,
                        message,
                    },
                    _ => error(Code::Gone, "the workspace document is unavailable"),
                });
            }
        };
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
                        size: viewport.size,
                        history_lines: viewport.history_lines,
                        palette: viewport.palette,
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
            } => Err(off(agent_id)),
            rpc::LaunchOutcome::Rejected { .. } => {
                Err(error(Code::Conflict, "the agent could not start"))
            }
        }
    }
}

struct Viewport {
    size: cate_protocol::terminal_screen::Size,
    history_lines: u16,
    palette: rpc::LaunchPalette,
}

/// The agent CLIs and whether each can start in this workspace.
pub(crate) async fn agent_types(
    trust: &crate::TrustHandle,
    sessions: &crate::TerminalSessions,
) -> Result<Vec<api::AgentType>, RpcError> {
    let found = sessions
        .agent_providers_after_login()
        .await
        .map_err(session_error)?;
    // One is ready when it is on and in use: installed, or set up here.
    let configured = trust
        .configured_agents(None)
        .await
        .map_err(|_| error(Code::Gone, "the checkout is unavailable"))?;
    Ok(AgentProvider::ALL
        .into_iter()
        .map(|agent_id| api::AgentType {
            agent_id,
            display_name: agent_id.definition().display_name.into(),
            ready: trust.hooks_on(agent_id)
                && (found.contains(&agent_id) || configured.contains(&agent_id)),
        })
        .collect())
}

/// Starts an agent on its prompt in the terminal panel a client places. A
/// refused start leaves no worktree behind.
pub(crate) async fn start_agent_for_client(
    trust: &crate::TrustHandle,
    document: &crate::DocumentHandle,
    sessions: &crate::TerminalSessions,
    request: agent::StartRequest,
) -> Result<PanelId, RpcError> {
    let invalid_start = || error(Code::InvalidRequest, "invalid agent start");
    if !request.valid() {
        return Err(invalid_start());
    }
    let mut created = None;
    for operation in &request.placement.operations {
        if let Operation::CreatePanel { id, panel, .. } = operation
            && (panel.kind != PanelKind::Terminal || created.replace(id.clone()).is_some())
        {
            return Err(invalid_start());
        }
    }
    let id = created.ok_or_else(invalid_start)?;
    // Nothing runs from a workspace the person does not trust.
    if !trust.current().trusted {
        return Err(error(Code::Unauthorized, "the workspace is not trusted"));
    }
    let gone = || error(Code::Gone, "the workspace document is unavailable");
    let before = document.snapshot().await.map_err(|_| gone())?;
    // Asked again after a lost answer: the agent's panel is there already,
    // and nothing more is made.
    if before.document.panels.contains_key(&id) {
        return Ok(id);
    }
    let agent_id = request.provider;
    let found = sessions
        .agent_providers_after_login()
        .await
        .map_err(session_error)?;
    if !trust.hooks_on(agent_id) {
        return Err(off(agent_id));
    }
    if !found.contains(&agent_id) {
        return Err(error(Code::Gone, "that agent CLI is not installed here"));
    }
    let worktree = match &request.new_worktree {
        Some(name) => Some(
            crate::repository::start_agent_worktree(trust, document, sessions, name.clone())
                .await?,
        ),
        None => None,
    };
    let started =
        launch_for_client(document, sessions, &request, id, worktree.clone(), trust).await;
    match started {
        Ok(id) => Ok(id),
        // Something may run there: it stays.
        Err(Unstarted::Unclear(cause)) => Err(cause),
        Err(Unstarted::Nothing(cause)) => {
            // Only one this call made.
            if let Some(worktree) =
                worktree.filter(|made| !before.document.worktrees.contains_key(made))
                && let Err(kept) =
                    crate::repository::discard_agent_worktree(trust, document, sessions, worktree)
                        .await
            {
                eprintln!(
                    "The worktree of an agent that did not start was kept: {}",
                    kept.message
                );
            }
            Err(cause)
        }
    }
}

/// Why a client's start failed.
enum Unstarted {
    /// No terminal was started.
    Nothing(RpcError),
    /// The agent runs, or may run.
    Unclear(RpcError),
}

async fn launch_for_client(
    document: &crate::DocumentHandle,
    sessions: &crate::TerminalSessions,
    request: &agent::StartRequest,
    id: PanelId,
    worktree: Option<WorktreeId>,
    trust: &crate::TrustHandle,
) -> Result<PanelId, Unstarted> {
    use Unstarted::{Nothing, Unclear};
    let agent_id = request.provider;
    let mut operations = request.placement.operations.clone();
    let new = id.clone();
    let created = document
        .create_agent_panel(Box::new(move |document, _| {
            if document.panels.contains_key(&new) {
                return Err(invalid("the new panel ID is taken"));
            }
            for operation in &mut operations {
                if let Operation::CreatePanel { id, panel, .. } = operation {
                    panel.title = document.unique_title(&panel.title, id);
                    if let Some(worktree) = &worktree {
                        panel.worktree = Some(worktree.clone());
                    }
                }
            }
            Ok((new, operations))
        }))
        .await;
    let gone = || error(Code::Gone, "the workspace document is unavailable");
    let created = match created {
        Ok(created) => created,
        Err(CommandError::InvalidBatch(message)) => {
            return Err(Nothing(RpcError {
                code: Code::Conflict,
                message,
            }));
        }
        Err(_) => {
            let absent = document
                .snapshot()
                .await
                .is_ok_and(|now| !now.document.panels.contains_key(&id));
            return Err(if absent {
                Nothing(gone())
            } else {
                Unclear(gone())
            });
        }
    };
    let session = sessions.snapshot().ok().and_then(|sessions| {
        sessions
            .into_iter()
            .find(|session| session.id.panel == created)
            .map(|session| session.id)
    });
    let Some(session) = session else {
        sessions.release_agent_reservation(&created);
        return Err(Nothing(error(
            Code::Gone,
            "the agent terminal is unavailable",
        )));
    };
    let prompt = request
        .files
        .is_empty()
        .then(|| request.prompt.trim().to_owned());
    let launched = sessions
        .launch_configured_agent(rpc::AgentLaunchRequest {
            provider: agent_id,
            prompt,
            terminal: rpc::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 256,
                palette: request.palette.clone(),
            },
            setup: None,
        })
        .await;
    // Either way the panel is an ordinary terminal from here on.
    sessions.release_agent_reservation(&created);
    let terminal = match launched
        .map_err(|cause| Unclear(session_error(cause)))?
        .outcome
    {
        rpc::LaunchOutcome::Started { terminal } => terminal,
        rpc::LaunchOutcome::Rejected {
            reason: rpc::LaunchRejection::AgentHooksOff,
        } => return Err(Nothing(off(agent_id))),
        rpc::LaunchOutcome::Rejected { .. } => {
            return Err(Nothing(error(Code::Conflict, "the agent could not start")));
        }
    };
    // Files are queued for it once it runs; the queue holds the prompt.
    if !request.files.is_empty() {
        trust
            .change_terminal_prompt(agent::TerminalPromptChange {
                terminal: cate_protocol::external_api::TerminalResource { session, terminal },
                expected_revision: 0,
                action: agent::PromptAction::EnqueueWithFiles {
                    text: request.prompt.trim().to_owned(),
                    files: request.files.clone(),
                    now: false,
                },
            })
            .await
            .map_err(|cause| {
                Unclear(RpcError {
                    code: cause.code,
                    message: format!("The agent started without its prompt: {}", cause.message),
                })
            })?;
    }
    Ok(created)
}

/// Refuse a terminal that starts, or that runs an agent or a program.
async fn idle_terminal(
    sessions: &crate::TerminalSessions,
    panel: &PanelId,
) -> Result<(), RpcError> {
    use crate::TerminalSessionError as E;
    let deadline = tokio::time::Instant::now() + IDLE_CHECK_TIMEOUT;
    loop {
        return Err(match sessions.idle_for_agent(panel) {
            Ok(()) => return Ok(()),
            Err(E::Busy) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                continue;
            }
            Err(E::Conflict) => error(Code::Conflict, "terminal-busy"),
            Err(E::Stale) => error(Code::Gone, "terminal-not-found"),
            Err(cause) => session_error(cause),
        });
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

/// The checkout an agent runs in: the asked worktree, else the caller's own.
fn agent_checkout(
    document: &Document,
    caller: &Panel,
    worktree: Option<WorktreeId>,
) -> Result<Option<WorktreeId>, CommandError> {
    match worktree {
        Some(worktree)
            if document
                .worktrees
                .get(&worktree)
                .is_none_or(|known| known.status != WorktreeStatus::Ready) =>
        {
            Err(invalid("that worktree is not ready"))
        }
        Some(worktree) => Ok(Some(worktree)),
        None => Ok(caller.worktree.clone()),
    }
}

/// The panel stays where it is with its title; its session starts over in
/// the agent's checkout, which ends its shell.
fn plan_reused_panel(
    document: &Document,
    caller: &PanelId,
    id: PanelId,
    worktree: Option<WorktreeId>,
) -> Result<(PanelId, Vec<Operation>), CommandError> {
    let caller = document
        .panels
        .get(caller)
        .ok_or_else(|| invalid("the calling panel is gone"))?;
    let panel = document
        .panels
        .get(&id)
        .filter(|panel| panel.kind == PanelKind::Terminal)
        .ok_or_else(|| invalid("terminal-not-found"))?;
    // An asked worktree goes first, then the area's, then the caller's.
    let worktree = worktree.or_else(|| {
        let (canvas, _, node) = document.canvas_node_of(&id)?;
        worktree_there(document, &[], canvas, node.rect)
    });
    let panel = Panel {
        worktree: agent_checkout(document, caller, worktree)?,
        ..panel.clone()
    };
    Ok((id.clone(), vec![Operation::ReplacePanel { id, panel }]))
}

pub(super) fn panel_definition(kind: PanelKind) -> &'static PanelDefinition {
    match kind {
        PanelKind::Terminal => &TERMINAL_DEFINITION,
        PanelKind::Editor => &EDITOR_DEFINITION,
        PanelKind::Browser => &BROWSER_DEFINITION,
        PanelKind::Review => &REVIEW_DEFINITION,
        PanelKind::Canvas => &CANVAS_DEFINITION,
        PanelKind::Surface => &SURFACE_DEFINITION,
    }
}

/// A new panel an agent asked for: on a canvas (a canvas panel ID or unique
/// prefix) at the free spot nearest to the given point or beside its newest
/// node, else next to the caller: at the spot the picker would offer first for
/// what belongs to it on its canvas, or right after it in
/// its window. A panel that cannot sit on a canvas becomes the tab after the
/// canvas the caller is on. It runs in `worktree`, else in the one of the bound
/// area it lands in; an agent without either runs in the caller's checkout.
/// The room a full area makes for it comes before the panel.
pub(super) fn plan_agent_panel(
    document: &Document,
    caller: &PanelId,
    canvas: Option<(&str, Option<Point>)>,
    worktree: Option<WorktreeId>,
    prefix: &str,
    mut panel: Panel,
    counter: u64,
) -> Result<(PanelId, Vec<Operation>), CommandError> {
    let definition = panel_definition(panel.kind);
    let id = PanelId::new(format!("{prefix}-{counter}")).map_err(|_| invalid("panel ID"))?;
    let node = NodeId::new(format!("{prefix}-{counter}-node")).map_err(|_| invalid("node ID"))?;
    let stack = DockId::new(format!("{prefix}-{counter}-stack")).map_err(|_| invalid("dock ID"))?;
    if document.panels.contains_key(&id) {
        return Err(invalid("the new panel ID is taken"));
    }
    if panel.kind == PanelKind::Terminal {
        panel.title = document.unique_title(&panel.title, &id);
    }
    if panel.kind == PanelKind::Canvas {
        let canvas = CanvasId::new(format!("{prefix}-{counter}-canvas"));
        panel.canvas = Some(canvas.map_err(|_| invalid("canvas ID"))?);
    }
    let caller_panel = document
        .panels
        .get(caller)
        .ok_or_else(|| invalid("the calling panel is gone"))?;
    let picked = worktree.is_some();
    panel.worktree = if worktree.is_none() && prefix != AGENT_PANEL {
        None
    } else {
        agent_checkout(document, caller_panel, worktree)?
    };
    let placements = document
        .placements()
        .map_err(|_| invalid("the workspace layout is invalid"))?;
    let size = definition.default_size;
    let node_at = |canvas: &CanvasId, rect: Rect| PlacementTarget::CanvasNode {
        canvas: canvas.clone(),
        node: node.clone(),
        stack: stack.clone(),
        rect,
    };
    let mut room = Vec::new();
    let mut near = placements.get_key_value(caller);
    let target = if let Some((selector, position)) = canvas {
        let canvas = resolve_canvas(document, selector)?;
        let space = document.canvas_space(&canvas);
        let rect = match position {
            Some(position) => {
                let origin = nudge_to_free(&space, size, position);
                Rect {
                    x: origin.x,
                    y: origin.y,
                    width: size.width,
                    height: size.height,
                }
            }
            None => new_node_spot(&space, size, None, None).rect,
        };
        node_at(&canvas, rect)
    } else {
        if let Some((_, Placement::Canvas { canvas, .. })) = near
            && !definition.can_live_on_canvas
        {
            near = document
                .panels
                .iter()
                .find(|(_, panel)| panel.canvas.as_ref() == Some(canvas))
                .and_then(|(host, _)| placements.get_key_value(host));
        }
        match near {
            Some((_, Placement::Canvas { canvas, .. })) => {
                let subject = PlacementSubject::Panel(panel.kind);
                let spot = document.spot_for(canvas, subject, size, &[caller.clone().into()]);
                room = document.growth_changes(canvas, &spot.grows);
                node_at(canvas, spot.rect)
            }
            Some((panel, Placement::Window { window, .. })) => {
                PlacementTarget::after(window.clone(), panel.clone())
            }
            None => return Err(invalid("the calling panel is not placed")),
        }
    };
    // The file an editor shows says which checkout it is in.
    if !picked
        && definition.holds_worktree()
        && panel.kind != PanelKind::Editor
        && let PlacementTarget::CanvasNode { canvas, rect, .. } = &target
        && let Some(bound) = worktree_there(document, &room, canvas, *rect)
    {
        panel.worktree = Some(bound);
    }
    let create = Operation::CreatePanel {
        id: id.clone(),
        panel,
        target,
    };
    room.push(create);
    Ok((id, room))
}

/// The ready worktree of the bound area a panel at `rect` lands in, once the
/// areas made `room` for it.
fn worktree_there(
    document: &Document,
    room: &[Operation],
    canvas: &CanvasId,
    rect: Rect,
) -> Option<WorktreeId> {
    let mut document = Cow::Borrowed(document);
    if !room.is_empty() {
        let batch = Batch {
            operations: room.to_vec(),
            discard: Default::default(),
        };
        document.to_mut().apply_batch(&batch, |_| Ok(())).ok()?;
    }
    let id = document.area_worktree_at(canvas, rect)?;
    let ready = document.worktrees.get(id)?.status == WorktreeStatus::Ready;
    ready.then(|| id.clone())
}

/// A terminal panel by its ID or a unique prefix.
fn resolve_terminal(document: &Document, selector: &str) -> Result<PanelId, RpcError> {
    let mut terminals = document
        .panels
        .iter()
        .filter(|(id, panel)| {
            panel.kind == PanelKind::Terminal && id.as_str().starts_with(selector)
        })
        .map(|(id, _)| id);
    let first = terminals
        .next()
        .ok_or_else(|| error(Code::Gone, "terminal-not-found"))?;
    // The exact ID sorts before the IDs it is a prefix of.
    if first.as_str() != selector && terminals.next().is_some() {
        return Err(error(
            Code::Conflict,
            "that panel prefix names several terminal panels",
        ));
    }
    Ok(first.clone())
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

fn off(agent: AgentProvider) -> RpcError {
    let name = agent.definition().display_name;
    error(
        Code::Conflict,
        &format!("agent-hooks-not-ready: {name} is off in Settings → Agents."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AreaId, CanvasArea, CanvasItem, Dock, Worktree};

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
        apply_all(document, vec![operation]);
    }

    fn apply_all(document: &mut Document, operations: Vec<Operation>) {
        document
            .apply_batch(
                &Batch {
                    operations,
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
                    target: PlacementTarget::window(cate_model::WindowId::main()),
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
        let (id, operations) = plan_agent_panel(
            document,
            &PanelId::new(caller).unwrap(),
            canvas.map(|canvas| (canvas, None)),
            None,
            AGENT_PANEL,
            terminal("task"),
            7,
        )
        .unwrap();
        let mut next = document.clone();
        apply_all(&mut next, operations);
        (next, id)
    }

    #[test]
    fn a_started_agent_lands_beside_its_caller_in_free_canvas_space() {
        let mut document = Document::default();
        on_canvas(&mut document, "caller", rect(0.0, 0.0));
        // The spot to the right is taken and below is nearest.
        on_canvas(&mut document, "other", rect(580.0, 0.0));
        let (next, id) = placed(&document, "caller", None);
        assert_eq!(id.as_str(), "agent-7");
        let Some(Placement::Canvas { canvas, node, .. }) = next.placements().unwrap().remove(&id)
        else {
            panic!("agent panel is not on the canvas");
        };
        assert_eq!(canvas.as_str(), "c");
        assert_eq!(next.canvases[&canvas].nodes[&node].rect, rect(0.0, 540.0));
    }

    /// P1-C14: a picked checkout goes before the one of the area, and that one
    /// before the caller's.
    #[test]
    fn a_full_bound_area_grows_for_the_agent_which_starts_in_its_worktree() {
        let mut document = Document::default();
        on_canvas(&mut document, "caller", rect(40.0, 40.0));
        let canvas = CanvasId::new("c").unwrap();
        let area = AreaId::new("api").unwrap();
        let worktree = |id: &str| Worktree {
            path: format!("/{id}"),
            color: "blue".into(),
            label: None,
            pr_number: None,
            status: WorktreeStatus::Ready,
        };
        for id in ["bound", "picked"] {
            apply(
                &mut document,
                Operation::SetWorktree {
                    id: WorktreeId::new(id).unwrap(),
                    worktree: worktree(id),
                },
            );
        }
        let full = Rect {
            x: 0.0,
            y: 0.0,
            width: 620.0,
            height: 580.0,
        };
        apply(
            &mut document,
            Operation::AddItem {
                canvas: canvas.clone(),
                item: CanvasItem::Area {
                    id: area.clone(),
                    area: CanvasArea {
                        rect: full,
                        title: "API".into(),
                        worktree: Some(WorktreeId::new("bound").unwrap()),
                        creation: 1,
                    },
                },
            },
        );
        let (next, id) = placed(&document, "caller", None);
        assert_eq!(next.panels[&id].worktree, WorktreeId::new("bound").ok());
        let Some(Placement::Canvas { node, .. }) = next.placements().unwrap().remove(&id) else {
            panic!("agent panel is not on the canvas");
        };
        let grown = next.canvases[&canvas].areas[&area].rect;
        assert!(grown.width > full.width || grown.height > full.height);
        assert!(grown.contains(next.canvases[&canvas].nodes[&node].rect));

        // A terminal of the area that an agent takes over moves there too.
        let reused = |worktree: Option<&str>| {
            let mut moved = next.clone();
            let caller = PanelId::new("caller").unwrap();
            let worktree = worktree.map(|id| WorktreeId::new(id).unwrap());
            moved.panels.get_mut(&id).unwrap().worktree = None;
            let (_, operations) = plan_reused_panel(&moved, &caller, id.clone(), worktree).unwrap();
            apply_all(&mut moved, operations);
            moved.panels[&id].worktree.clone()
        };
        assert_eq!(reused(None), WorktreeId::new("bound").ok());
        assert_eq!(reused(Some("picked")), WorktreeId::new("picked").ok());

        let (_, operations) = plan_agent_panel(
            &document,
            &PanelId::new("caller").unwrap(),
            None,
            WorktreeId::new("picked").ok(),
            AGENT_PANEL,
            terminal("task"),
            8,
        )
        .unwrap();
        let Some(Operation::CreatePanel { panel, .. }) = operations.last() else {
            panic!("no panel is created");
        };
        assert_eq!(panel.worktree, WorktreeId::new("picked").ok());
    }

    #[test]
    fn a_docked_caller_gets_the_agent_as_its_next_tab() {
        let mut document = Document::default();
        apply(
            &mut document,
            Operation::CreatePanel {
                id: PanelId::new("caller").unwrap(),
                panel: terminal("caller"),
                target: PlacementTarget::window(cate_model::WindowId::main()),
            },
        );
        let (next, id) = placed(&document, "caller", None);
        assert_eq!(
            next.window_panels(&cate_model::WindowId::main()),
            [PanelId::new("caller").unwrap(), id]
        );
    }

    #[test]
    fn an_explicit_canvas_takes_the_agent_beside_its_newest_node() {
        let mut document = Document::default();
        on_canvas(&mut document, "caller", rect(0.0, 0.0));
        on_canvas(&mut document, "far", rect(2000.0, 100.0));
        let (next, id) = placed(&document, "caller", Some("canv"));
        let Some(Placement::Canvas { canvas, node, .. }) = next.placements().unwrap().remove(&id)
        else {
            panic!("agent panel is not on the canvas");
        };
        let placed_node = &next.canvases[&canvas].nodes[&node];
        assert_eq!(placed_node.rect, rect(2000.0, -440.0));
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
                Some(("nope", None)),
                None,
                AGENT_PANEL,
                terminal("task"),
                8,
            )
            .is_err()
        );
    }

    #[test]
    fn a_named_canvas_takes_the_agent_at_the_asked_point() {
        let mut document = Document::default();
        on_canvas(&mut document, "caller", rect(0.0, 0.0));
        let at = |x, y| {
            let (_, operations) = plan_agent_panel(
                &document,
                &PanelId::new("caller").unwrap(),
                Some(("canvas", Some(Point { x, y }))),
                None,
                AGENT_PANEL,
                terminal("task"),
                9,
            )
            .unwrap();
            let [
                Operation::CreatePanel {
                    target: PlacementTarget::CanvasNode { rect, .. },
                    ..
                },
            ] = operations.as_slice()
            else {
                panic!("the agent panel is not on the canvas");
            };
            (rect.x, rect.y)
        };
        assert_eq!(at(1200.0, 40.0), (1200.0, 40.0));
        // A taken point gives way to the nearest free one.
        assert_eq!(at(520.0, 0.0), (560.0, -40.0));
    }

    #[test]
    fn a_created_canvas_is_the_tab_after_the_canvas_its_caller_is_on() {
        let mut document = Document::default();
        on_canvas(&mut document, "caller", rect(0.0, 0.0));
        let created = |kind, prefix: &str| {
            let panel = Panel {
                kind,
                ..terminal(prefix)
            };
            let caller = PanelId::new("caller").unwrap();
            let (id, operations) =
                plan_agent_panel(&document, &caller, None, None, prefix, panel, 1).unwrap();
            let mut next = document.clone();
            apply_all(&mut next, operations);
            (next.placements().unwrap().remove(&id).unwrap(), next)
        };
        let (placement, next) = created(PanelKind::Canvas, "canvas");
        assert!(matches!(placement, Placement::Window { index: 1, .. }));
        assert_eq!(next.canvases.len(), 2);
        // Other types go beside the caller in its size, as every new panel.
        let (placement, next) = created(PanelKind::Browser, "browser");
        let Placement::Canvas { canvas, node, .. } = placement else {
            panic!("the browser is not on the canvas");
        };
        assert_eq!(next.canvases[&canvas].nodes[&node].rect, rect(580.0, 0.0));
    }

    #[test]
    fn a_reused_terminal_is_named_by_its_id_or_one_unique_prefix() {
        let mut document = Document::default();
        for (index, id) in ["idle", "idle-2", "other"].into_iter().enumerate() {
            on_canvas(&mut document, id, rect(600.0 * index as f64, 0.0));
        }
        let named = |selector| {
            resolve_terminal(&document, selector)
                .map(|id| id.as_str().to_owned())
                .map_err(|cause| cause.code)
        };
        assert_eq!(named("idle").unwrap(), "idle");
        assert_eq!(named("idle-").unwrap(), "idle-2");
        assert_eq!(named("o").unwrap(), "other");
        assert_eq!(named("id"), Err(Code::Conflict));
        // A canvas panel is no terminal.
        assert_eq!(named("canvas"), Err(Code::Gone));
    }

    #[test]
    fn an_unnamed_agent_is_titled_after_its_prompt() {
        assert_eq!(prompt_title("  fix\n the   build "), "fix the build");
        assert_eq!(prompt_title(&"x".repeat(80)).len(), PROMPT_TITLE_CHARS);
    }
}
