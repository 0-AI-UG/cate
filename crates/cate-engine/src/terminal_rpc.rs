mod search;
mod text;
use crate::{TrustError, TrustHandle, TrustedProcessError};
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc};
use cate_transport::{RpcRequest, RpcService};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct Receipt {
    last: Option<(rpc::TerminalCommand, Reply)>,
    busy: bool,
}
// This job moves into the serialized native worker. Its drop follows actual
// work, not cancellation of the async RPC observer.
struct Job {
    receipt: Arc<Mutex<Receipt>>,
    request: rpc::TerminalCommand,
}
impl Job {
    fn complete(self, result: Result<rpc::TerminalOutcome, TrustedProcessError>) -> Reply {
        // A completed rejection is a sequenced receipt too. Admission errors
        // consume no sequence; an internal worker failure is fatal/unknown.
        let outcome = completed_outcome(result);
        let reply = rpc::Control::reply(&rpc::TerminalAck {
            epoch: self.request.epoch.clone(),
            sequence: self.request.sequence,
            terminal: self.request.terminal,
            outcome,
        })
        .unwrap_or_else(|_| error(RpcErrorCode::Internal));
        self.receipt.lock().unwrap_or_else(|p| p.into_inner()).last =
            Some((self.request.clone(), reply.clone()));
        reply
    }
}
pub(crate) fn completed_outcome(
    result: Result<rpc::TerminalOutcome, TrustedProcessError>,
) -> rpc::TerminalOutcome {
    result.unwrap_or_else(|cause| {
        use crate::TerminalScreenError;
        use rpc::TerminalRejection as R;
        rpc::TerminalOutcome::Rejected {
            reason: match cause {
                TrustedProcessError::Screen(TerminalScreenError::InvalidSize) => R::InvalidSize,
                TrustedProcessError::Untrusted
                | TrustedProcessError::RootChanged
                | TrustedProcessError::Trust(TrustError::Storage) => R::Untrusted,
                TrustedProcessError::Closing
                | TrustedProcessError::Unknown
                | TrustedProcessError::Screen(
                    TerminalScreenError::Blocked | TerminalScreenError::Exhausted,
                ) => R::Gone,
                _ => R::Internal,
            },
        }
    })
}
impl Drop for Job {
    fn drop(&mut self) {
        self.receipt.lock().unwrap_or_else(|p| p.into_inner()).busy = false;
    }
}
pub(crate) struct TerminalService {
    handle: TrustHandle,
    admitted: bool,
    sessions: Option<crate::TerminalSessions>,
    open: Arc<AtomicBool>,
    receipt: Arc<Mutex<Receipt>>,
    bulk: Option<Arc<crate::BulkSession>>,
    text_reads: Arc<Mutex<text::Reads>>,
    searches: Arc<Mutex<search::Searches>>,
}
impl TerminalService {
    pub(crate) fn new(handle: TrustHandle, admitted: bool) -> Self {
        Self {
            handle,
            admitted,
            sessions: None,
            open: Arc::new(AtomicBool::new(true)),
            receipt: Arc::new(Mutex::new(Receipt::default())),
            bulk: None,
            text_reads: Arc::new(Mutex::new(text::Reads::default())),
            searches: Arc::new(Mutex::new(search::Searches::default())),
        }
    }
    pub(crate) fn with_sessions(
        handle: TrustHandle,
        admitted: bool,
        sessions: Option<crate::TerminalSessions>,
        bulk: Option<Arc<crate::BulkSession>>,
    ) -> Self {
        let mut service = Self::new(handle, admitted);
        service.sessions = sessions;
        service.bulk = bulk;
        service
    }
    async fn control(&self, request: rpc::TerminalCommand) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest);
        }
        if request.epoch != self.handle.current().cursor.epoch {
            return error(RpcErrorCode::Conflict);
        }
        let job = {
            let mut receipt = self.receipt.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((last, reply)) = &receipt.last
                && last.sequence == request.sequence
            {
                return if last == &request {
                    reply.clone()
                } else {
                    error(RpcErrorCode::Conflict)
                };
            }
            if receipt.busy {
                return error(RpcErrorCode::ResourceExhausted);
            }
            if receipt
                .last
                .as_ref()
                .map_or(Some(1), |(last, _)| last.sequence.checked_add(1))
                != Some(request.sequence)
            {
                return error(RpcErrorCode::Conflict);
            }
            receipt.busy = true;
            Job {
                receipt: self.receipt.clone(),
                request: request.clone(),
            }
        };
        match self
            .handle
            .control_terminal(
                request.terminal,
                request.action,
                self.open.clone(),
                move |result| job.complete(result),
            )
            .await
        {
            Ok(reply) => reply,
            Err(cause) => failure(cause),
        }
    }
}
impl Drop for TerminalService {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Release);
    }
}
fn error(code: RpcErrorCode) -> Reply {
    Reply::Error(RpcError {
        code,
        message: "terminal operation unavailable".into(),
    })
}
fn failure(cause: TrustedProcessError) -> Reply {
    error(match cause {
        TrustedProcessError::InvalidCommand => RpcErrorCode::InvalidRequest,
        TrustedProcessError::StaleScreen => RpcErrorCode::Conflict,
        TrustedProcessError::Untrusted | TrustedProcessError::RootChanged => {
            RpcErrorCode::Unauthorized
        }
        TrustedProcessError::Capacity | TrustedProcessError::Trust(TrustError::Capacity) => {
            RpcErrorCode::ResourceExhausted
        }
        TrustedProcessError::Unknown
        | TrustedProcessError::Closing
        | TrustedProcessError::Trust(TrustError::Stopped) => RpcErrorCode::Gone,
        _ => RpcErrorCode::Internal,
    })
}
fn session_reply<M: RpcMethod>(result: Result<M::Output, crate::TerminalSessionError>) -> Reply {
    use crate::TerminalSessionError as E;
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(|_| error(RpcErrorCode::Internal)),
        Err(E::Native(cause)) => failure(cause),
        Err(cause) => error(match cause {
            E::Busy | E::Capacity => RpcErrorCode::ResourceExhausted,
            E::Stale | E::Stopped | E::NotReady | E::ShellUnavailable => RpcErrorCode::Gone,
            E::Conflict => RpcErrorCode::Conflict,
            E::InvalidCommand => RpcErrorCode::InvalidRequest,
            E::Native(_) => unreachable!("native error handled above"),
        }),
    }
}

fn scrollback_reply<M: RpcMethod<Output = rpc::ScrollbackSnapshot>>(
    result: Result<rpc::ScrollbackSnapshot, TrustError>,
) -> Reply {
    match result {
        Ok(snapshot) => M::reply(&snapshot).unwrap_or_else(|_| error(RpcErrorCode::Internal)),
        Err(TrustError::Conflict) => error(RpcErrorCode::Conflict),
        Err(TrustError::Capacity | TrustError::Exhausted) => error(RpcErrorCode::ResourceExhausted),
        Err(TrustError::Stopped) => error(RpcErrorCode::Gone),
        Err(_) => error(RpcErrorCode::Internal),
    }
}

impl RpcService for TerminalService {
    fn methods(&self) -> &'static [cate_protocol::MethodSpec] {
        rpc::METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        if !self.admitted {
            return error(RpcErrorCode::Unauthorized);
        }
        match rpc::Call::decode(request.method, request.params) {
            Err(error) => Reply::Error(error),
            Ok(rpc::Call::Scrollback(())) => {
                scrollback_reply::<rpc::Scrollback>(self.handle.terminal_scrollback().await)
            }
            Ok(rpc::Call::SetScrollback(change)) => {
                if !rpc::valid_workspace_scrollback(change.lines) {
                    return error(RpcErrorCode::InvalidRequest);
                }
                scrollback_reply::<rpc::SetScrollback>(
                    self.handle.set_terminal_scrollback(change).await,
                )
            }
            Ok(rpc::Call::List(())) => match self.handle.terminal_catalog().await {
                Ok(catalog) => {
                    rpc::List::reply(&catalog).unwrap_or_else(|_| error(RpcErrorCode::Internal))
                }
                Err(cause) => failure(cause),
            },
            Ok(rpc::Call::Control(command)) => self.control(command).await,
            Ok(rpc::Call::Search(request)) => self.search(request).await,
            Ok(rpc::Call::CopyText(request)) => self.copy_text(request).await,
            Ok(rpc::Call::ReleaseText(handle)) => self.release_text(handle),
            Ok(rpc::Call::Sessions(())) => match &self.sessions {
                Some(sessions) => session_reply::<rpc::Sessions>(sessions.catalog()),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::LoginStatus(())) => match &self.sessions {
                Some(s) => session_reply::<rpc::LoginStatus>(s.login_capture_state()),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::CaptureLogin(request)) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                match &self.sessions {
                    Some(s) => session_reply::<rpc::CaptureLogin>(
                        s.capture_login_environment(request.into()).await,
                    ),
                    None => error(RpcErrorCode::Gone),
                }
            }
            Ok(rpc::Call::ShellProfile(())) => match &self.sessions {
                Some(sessions) => session_reply::<rpc::ShellProfile>(sessions.shell_profile()),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::ContinueShell(request)) => match &self.sessions {
                Some(sessions) => {
                    session_reply::<rpc::ContinueShell>(sessions.continue_shell(request).await)
                }
                None => error(RpcErrorCode::Unauthorized),
            },
            Ok(rpc::Call::ResumeAgent(request)) => match &self.sessions {
                Some(sessions) => {
                    session_reply::<rpc::ResumeAgent>(sessions.resume_agent(request).await)
                }
                None => error(RpcErrorCode::Unauthorized),
            },
            Ok(rpc::Call::Shell(request)) => match &self.sessions {
                Some(sessions) => {
                    session_reply::<rpc::Shell>(sessions.launch_shell_ready(request, None).await)
                }
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::Launch(request)) => match &self.sessions {
                Some(sessions) => session_reply::<rpc::Launch>(sessions.launch(request).await),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::AgentProviders(())) => match &self.sessions {
                Some(sessions) => session_reply::<rpc::AgentProviders>(sessions.agent_providers()),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::AgentSetups(())) => match &self.sessions {
                Some(sessions) => session_reply::<rpc::AgentSetups>(sessions.agent_setups().await),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::AgentLimitsProbe(())) => match &self.sessions {
                Some(sessions) => {
                    session_reply::<rpc::AgentLimitsProbe>(sessions.agent_limits().await)
                }
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::LaunchAgent(request)) => match &self.sessions {
                Some(sessions) => session_reply::<rpc::LaunchAgent>(
                    sessions.launch_configured_agent(request).await,
                ),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::Stop(request)) => match &self.sessions {
                Some(sessions) => session_reply::<rpc::Stop>(sessions.stop(request)),
                None => error(RpcErrorCode::Gone),
            },
            Ok(rpc::Call::ResolveLink(request)) => {
                if !request.valid() {
                    return error(RpcErrorCode::InvalidRequest);
                }
                match self
                    .handle
                    .resolve_terminal_link(
                        request.epoch.clone(),
                        request.terminal,
                        request.path.clone(),
                    )
                    .await
                {
                    Ok(resolved) => {
                        let (file, checkout) = resolved.unzip();
                        rpc::ResolveLink::reply(&rpc::TerminalLinkReply {
                            epoch: request.epoch,
                            terminal: request.terminal,
                            file,
                            checkout: checkout.flatten(),
                        })
                        .unwrap_or_else(|_| error(RpcErrorCode::Internal))
                    }
                    Err(cause) => failure(cause),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineConfig, TerminalOptions, TerminalPalette, TrustedProcessSpec};
    use cate_protocol::trust_rpc::TrustChange;
    use std::{collections::BTreeMap, path::Path, time::Duration};
    #[test]
    fn canceled_observer_keeps_actual_worker_and_receipt_until_native_completion() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            tokio::time::timeout(Duration::from_secs(20),async {
                let fixture=cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root=fixture.root().join("p");std::fs::create_dir(&root).unwrap();
                let config=EngineConfig::new(&root,&fixture.root().join("d")).unwrap();
                let owner=Arc::new(config.acquire_local_endpoint().unwrap()).open_trust().await.unwrap();
                let handle=owner.handle();
                handle.change(TrustChange{expected:handle.current().cursor,trusted:true}).await.unwrap();
                let process=handle.start_terminal(TrustedProcessSpec{program:"/bin/cat".into(),args:vec![],environment:BTreeMap::new()},cate_foundation::NativePtySize{rows:24,cols:80,pixel_width:0,pixel_height:0},TerminalOptions{history_lines:0,palette:TerminalPalette{ansi:[[0;3];16],foreground:[255;3],background:[0;3],cursor:[255;3]}}).await.unwrap();
                let terminal=handle.terminal_catalog().await.unwrap().terminals[0].cursor.terminal;
                let service=TerminalService::new(handle.clone(),true);
                let request=rpc::TerminalCommand{epoch:handle.current().cursor.epoch,sequence:1,terminal,action:rpc::TerminalAction::Input{bytes:b"A\n".to_vec()}};
                service.receipt.lock().unwrap().busy=true;
                let receipt=service.receipt.clone();
                let job=Job{receipt:receipt.clone(),request:request.clone()};
                let worker=handle.clone();let open=service.open.clone();let action=request.action.clone();
                let(entered,entry)=std::sync::mpsc::channel();let(release,released)=std::sync::mpsc::channel();
                let observer=tokio::spawn(async move {worker.control_terminal(terminal,action,open,move |result| {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(10)).unwrap();
                    job.complete(result)
                }).await});
                tokio::task::spawn_blocking(move ||entry.recv_timeout(Duration::from_secs(10)).unwrap()).await.unwrap();
                observer.abort();assert!(observer.await.unwrap_err().is_cancelled());
                assert!(receipt.lock().unwrap().busy);
                assert!(matches!(service.control(request.clone()).await,Reply::Error(e)if e.code==RpcErrorCode::ResourceExhausted));
                assert!(matches!(handle.terminal_catalog().await,Err(TrustedProcessError::Trust(TrustError::Capacity))));
                drop(service); // An already admitted operation still owns its receipt.
                release.send(()).unwrap();
                loop {if !receipt.lock().unwrap().busy {break;} tokio::time::sleep(Duration::from_millis(1)).await;}
                let(last,reply)=receipt.lock().unwrap().last.clone().unwrap();assert_eq!(last,request);
                let Reply::Ok(value)=reply else {panic!("native write failed")};
                assert_eq!(rpc::Control::decode_output(value).unwrap().outcome,rpc::TerminalOutcome::Input{accepted:2});
                loop {match handle.reap_processes().await {Err(TrustError::Capacity)=>tokio::time::sleep(Duration::from_millis(1)).await,result=>{result.unwrap();break;}}}
                // A disconnected connection's not-yet-admitted work cannot write.
                let outcome=handle.control_terminal(terminal,request.action,Arc::new(AtomicBool::new(false)),|result|result).await.unwrap();
                assert!(matches!(outcome,Err(TrustedProcessError::Closing)));
                owner.shutdown().await.unwrap();drop(process);
            }).await.unwrap();
        });
    }
}
