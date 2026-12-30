use super::CallerService;
use cate_model::{PanelId, PanelKind};
use cate_protocol::{
    RpcError, RpcErrorCode as Code, agent_notices::AGENT_WAIT_SETTLE, external_api as api,
};
use tokio::time::{Duration, Instant, sleep, sleep_until};

fn error(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

/// A terminal's number, its agent, and since when that waits on the person.
type Run = (u64, api::AgentRun, Option<std::time::Instant>);

impl CallerService {
    pub(super) async fn agent_runs(&self, command: api::ApiCommand) -> Result<Vec<Run>, RpcError> {
        let snapshot = self
            .document
            .snapshot()
            .await
            .map_err(|_| error(Code::Gone, "workspace document unavailable"))?;
        self.trust
            .caller_agent_runs(&self.token, snapshot, command)
            .await
    }

    async fn terminal_panels(&self) -> Result<Vec<PanelId>, RpcError> {
        let snapshot = self
            .document
            .snapshot()
            .await
            .map_err(|_| error(Code::Gone, "workspace document unavailable"))?;
        Ok(snapshot
            .document
            .panels
            .iter()
            .filter(|(_, panel)| panel.kind == PanelKind::Terminal)
            .map(|(id, _)| id.clone())
            .collect())
    }

    pub(super) async fn wait_for_agents(
        &self,
        request: api::AgentWaitRequest,
    ) -> Result<api::AgentWaitReply, RpcError> {
        if !request.valid() {
            return Err(error(Code::InvalidRequest, "invalid agent wait request"));
        }
        let _permit = self
            .agent_wait
            .try_lock()
            .map_err(|_| error(Code::Conflict, "another agent wait is pending"))?;
        let deadline = Instant::now() + Duration::from_millis(request.timeout_ms.into());
        let mut changes = self.trust.agent_changes();
        let mut targets = None;
        loop {
            changes.borrow_and_update();
            let runs = match self.agent_runs(api::AGENT_WAIT).await {
                Ok(runs) => runs,
                Err(cause)
                    if cause.code == Code::ResourceExhausted
                        && Instant::now() < deadline + Duration::from_secs(1) =>
                {
                    sleep(Duration::from_millis(5)).await;
                    continue;
                }
                Err(cause) => return Err(cause),
            };
            let agents = if request.panels.is_empty() {
                runs
            } else {
                if targets.is_none() {
                    let terminals = self.terminal_panels().await?;
                    targets = Some(resolve_targets(&runs, &request.panels, &terminals)?);
                }
                targets
                    .as_ref()
                    .expect("explicit targets resolved")
                    .iter()
                    .map(|target| {
                        runs.iter()
                            .find(|(terminal, _, _)| terminal == target)
                            .cloned()
                    })
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| error(Code::Gone, "agent terminal exited or was replaced"))?
            };
            // The next turn may follow at once, so what waits must last.
            let lasts = |(_, run, since): &Run| match since {
                _ if !run.ready_for_wait() => None,
                Some(since) => Some(Instant::from_std(*since) + AGENT_WAIT_SETTLE),
                None => Some(Instant::now()),
            };
            let from = agents
                .iter()
                .map(lasts)
                .try_fold(Instant::now(), |at, lasts| Some(at.max(lasts?)));
            let ready = from.is_some_and(|from| from <= Instant::now());
            if ready || Instant::now() >= deadline {
                return Ok(api::AgentWaitReply {
                    agents: agents.into_iter().map(|(_, run, _)| run).collect(),
                    timed_out: !ready,
                });
            }
            tokio::select! {
                _ = changes.changed() => {}
                _ = sleep_until(from.map_or(deadline, |from| from.min(deadline))) => {}
            }
        }
    }
}

/// `terminals`: every terminal panel, to tell one without an agent apart from
/// a missing panel.
fn resolve_targets(
    runs: &[Run],
    panels: &[String],
    terminals: &[PanelId],
) -> Result<Vec<u64>, RpcError> {
    let mut targets = Vec::with_capacity(panels.len());
    for panel in panels {
        let terminal = if let Some((terminal, ..)) = runs
            .iter()
            .find(|(_, run, _)| run.panel_id.as_str() == panel)
        {
            *terminal
        } else {
            let mut matches = runs
                .iter()
                .filter(|(_, run, _)| run.panel_id.as_str().starts_with(panel));
            let Some((terminal, ..)) = matches.next() else {
                let mut named = terminals
                    .iter()
                    .filter(|terminal| terminal.as_str().starts_with(panel));
                return Err(match (named.next(), named.next()) {
                    (Some(terminal), other) if terminal.as_str() == panel || other.is_none() => {
                        super::no_agent_in_terminal(terminal)
                    }
                    _ => super::no_agent_panel(),
                });
            };
            if matches.next().is_some() {
                return Err(error(Code::Conflict, "ambiguous agent panel prefix"));
            }
            *terminal
        };
        if !targets.contains(&terminal) {
            targets.push(terminal);
        }
    }
    Ok(targets)
}
