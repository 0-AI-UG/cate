use crate::{DocumentHandle, TerminalSessions, TrustError, TrustHandle};
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, trust_rpc as rpc};
use cate_transport::{RpcRequest, RpcService};
use tokio::sync::Mutex;

mod historical_usage;
mod live_usage;
use historical_usage::HistoricalUsage;
use live_usage::LiveUsage;

pub(crate) struct TrustService {
    handle: TrustHandle,
    document: DocumentHandle,
    poll: Mutex<()>,
    agent_poll: Mutex<()>,
    prompt_poll: Mutex<()>,
    edit_history_poll: Mutex<()>,
    conversations: crate::workspace::ConversationFeeds,
    live_usage: Mutex<LiveUsage>,
    historical_usage: Mutex<HistoricalUsage>,
    /// Holds the draft a context preview opens in.
    texts: crate::TextBuffers,
}
impl TrustService {
    pub(crate) fn new(
        handle: TrustHandle,
        document: DocumentHandle,
        terminals: Option<TerminalSessions>,
        texts: crate::TextBuffers,
    ) -> Self {
        Self {
            handle,
            texts,
            document: document.clone(),
            poll: Mutex::new(()),
            agent_poll: Mutex::new(()),
            prompt_poll: Mutex::new(()),
            edit_history_poll: Mutex::new(()),
            conversations: Default::default(),
            live_usage: Mutex::default(),
            historical_usage: Mutex::new(HistoricalUsage::new(document, terminals)),
        }
    }

    async fn preview_context(
        &self,
        request: cate_protocol::agent_rpc::ContextPreviewRequest,
    ) -> Result<cate_protocol::agent_rpc::ContextPreview, cate_protocol::RpcError> {
        let text = self
            .handle
            .preview_relation_context(&self.document, request.panel.clone())
            .await?;
        let draft = match &text {
            Some(text) if request.draft => Some(
                crate::repository::worktrees::editor::draft_beside(
                    self.handle.workspace_root(),
                    &self.document,
                    &request.panel,
                    &self.texts,
                    text.clone(),
                )
                .await?,
            ),
            _ => None,
        };
        Ok(cate_protocol::agent_rpc::ContextPreview { text, draft })
    }

    pub(crate) async fn agent_policy(&self, request: RpcRequest) -> Reply {
        use cate_protocol::agent_rpc as agent;
        match agent::Call::decode(request.method, request.params) {
            Ok(agent::Call::HookPolicy(())) => {
                reply::<agent::HookPolicy>(self.handle.agent_hook_policy().await)
            }
            Ok(agent::Call::SetHookMode(request)) => {
                reply::<agent::SetHookMode>(self.handle.set_agent_hook_mode(request).await)
            }
            Ok(agent::Call::Activity(())) => reply::<agent::Activity>(self.handle.agent_activity()),
            Ok(agent::Call::Prompts(session)) => {
                prompt_reply::<agent::Prompts>(self.handle.agent_prompts(session).await)
            }
            Ok(agent::Call::ChangePrompt(request)) => {
                prompt_reply::<agent::ChangePrompt>(self.handle.change_agent_prompt(request).await)
            }
            Ok(agent::Call::TerminalPrompts(terminal)) => {
                prompt_reply::<agent::TerminalPrompts>(self.handle.terminal_prompts(terminal).await)
            }
            Ok(agent::Call::ChangeTerminalPrompt(request)) => {
                prompt_reply::<agent::ChangeTerminalPrompt>(
                    self.handle.change_terminal_prompt(request).await,
                )
            }
            Ok(agent::Call::Interrupt(target)) => {
                prompt_reply::<agent::Interrupt>(self.handle.interrupt_agent(target).await)
            }
            Ok(agent::Call::Conversation(request)) => {
                prompt_reply::<agent::Conversation>(self.handle.agent_conversation(request).await)
            }
            Ok(agent::Call::LiveUsage(target)) => {
                let Ok(mut usage) = self.live_usage.try_lock() else {
                    return failure(TrustError::Conflict);
                };
                prompt_reply::<agent::LiveUsage>(usage.read(&self.handle, target).await)
            }
            Ok(agent::Call::HistoricalUsage(request)) => {
                let Ok(mut usage) = self.historical_usage.try_lock() else {
                    return failure(TrustError::Conflict);
                };
                prompt_reply::<agent::HistoricalUsage>(usage.read(&self.handle, request).await)
            }
            Ok(agent::Call::EditHistory(request)) => {
                prompt_reply::<agent::EditHistory>(self.handle.agent_edit_history(request).await)
            }
            Ok(agent::Call::PollEditHistory(request)) => {
                let Ok(_poll) = self.edit_history_poll.try_lock() else {
                    return failure(TrustError::Conflict);
                };
                prompt_reply::<agent::PollEditHistory>(
                    self.handle.poll_agent_edit_history(request).await,
                )
            }
            Ok(agent::Call::PreviewContext(request)) => {
                prompt_reply::<agent::PreviewContext>(self.preview_context(request).await)
            }
            Ok(agent::Call::ReadEditDiff(request)) => {
                prompt_reply::<agent::ReadEditDiff>(self.handle.agent_edit_diff(request).await)
            }
            Ok(agent::Call::ReviewPrompt(request)) => {
                prompt_reply::<agent::ReviewPrompt>(self.handle.agent_review_prompt(request).await)
            }
            Ok(agent::Call::PollConversation(request)) => {
                let Some(update) = self.conversations.poll(&self.handle, request).await else {
                    return failure(TrustError::Conflict);
                };
                prompt_reply::<agent::PollConversation>(update)
            }
            Ok(agent::Call::PollPrompts(after)) => {
                let Ok(_poll) = self.prompt_poll.try_lock() else {
                    return failure(TrustError::Conflict);
                };
                prompt_reply::<agent::PollPrompts>(self.handle.poll_agent_prompts(after).await)
            }
            Ok(agent::Call::PollTerminalPrompts(after)) => {
                let Ok(_poll) = self.prompt_poll.try_lock() else {
                    return failure(TrustError::Conflict);
                };
                prompt_reply::<agent::PollTerminalPrompts>(
                    self.handle.poll_terminal_prompts(after).await,
                )
            }
            Ok(agent::Call::PollActivity(after)) => {
                let Ok(_poll) = self.agent_poll.try_lock() else {
                    return failure(TrustError::Conflict);
                };
                reply::<agent::PollActivity>(self.handle.poll_agent_activity(after).await)
            }
            Err(error) => Reply::Error(error),
        }
    }
}
fn prompt_reply<M: RpcMethod>(result: Result<M::Output, RpcError>) -> Reply {
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(|_| failure(TrustError::Storage)),
        Err(error) => Reply::Error(error),
    }
}
fn failure(error: TrustError) -> Reply {
    Reply::Error(RpcError {
        code: match error {
            TrustError::Capacity | TrustError::Exhausted | TrustError::AlreadyStarted => {
                RpcErrorCode::ResourceExhausted
            }
            TrustError::Conflict => RpcErrorCode::Conflict,
            TrustError::Stopped => RpcErrorCode::Gone,
            TrustError::Storage | TrustError::Work => RpcErrorCode::Internal,
        },
        message: error.to_string(),
    })
}
fn reply<M: RpcMethod>(result: Result<M::Output, TrustError>) -> Reply {
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(|_| failure(TrustError::Storage)),
        Err(error) => failure(error),
    }
}
impl RpcService for TrustService {
    fn methods(&self) -> &'static [cate_protocol::MethodSpec] {
        rpc::METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        match rpc::Call::decode(request.method, request.params) {
            Err(error) => Reply::Error(error),
            Ok(rpc::Call::Snapshot(())) => reply::<rpc::Snapshot>(self.handle.snapshot().await),
            Ok(rpc::Call::Change(request)) => {
                reply::<rpc::Change>(self.handle.change(request).await)
            }
            Ok(rpc::Call::Poll(request)) => {
                let Ok(_poll) = self.poll.try_lock() else {
                    return Reply::Error(RpcError {
                        code: RpcErrorCode::Conflict,
                        message: "another trust poll is pending".into(),
                    });
                };
                reply::<rpc::Poll>(Ok(self.handle.poll(request.after).await))
            }
        }
    }
}
