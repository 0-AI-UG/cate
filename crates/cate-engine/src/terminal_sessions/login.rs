use super::*;
use crate::workspace::{CaptureFailure, CaptureOptions, CaptureOutput, TerminalLaunchScope};
use crate::workspace::{MAX_CAPTURE_BYTES as MAX_BYTES, MAX_CAPTURE_TIME as MAX_TIME};
use cate_model::EpochId;
use std::{path::PathBuf, time::Duration};
#[derive(Debug, Clone)]
pub struct LoginCaptureRequest {
    pub epoch: EpochId,
    pub operation: u64,
    pub environment_program: PathBuf,
    pub timeout: Duration,
}
impl PartialEq for LoginCaptureRequest {
    fn eq(&self, other: &Self) -> bool {
        self.epoch == other.epoch
            && self.operation == other.operation
            && self.timeout == other.timeout
            && self.environment_program.as_os_str() == other.environment_program.as_os_str()
    }
}
impl Eq for LoginCaptureRequest {}
impl From<rpc::LoginCaptureCommand> for LoginCaptureRequest {
    fn from(c: rpc::LoginCaptureCommand) -> Self {
        Self {
            epoch: c.epoch,
            operation: c.operation,
            environment_program: c.environment_program.into(),
            timeout: Duration::from_millis(u64::from(c.timeout_ms)),
        }
    }
}
pub use rpc::{LoginCaptureFailure, LoginCaptureOutcome, LoginCaptureSummary};
pub(super) struct CaptureRecord {
    request: LoginCaptureRequest,
    summary: LoginCaptureSummary,
    lease: Option<TrustedProcess>,
}
impl CaptureRecord {
    pub fn pending(&self) -> bool {
        self.summary.outcome == LoginCaptureOutcome::Pending
    }
    pub fn outcome(&self) -> &LoginCaptureOutcome {
        &self.summary.outcome
    }
}
struct Marker {
    begin: Vec<u8>,
    end: Vec<u8>,
}
fn invocation(
    shell: &crate::terminal_shell::ResolvedTerminalShell,
    env: &std::path::Path,
) -> Result<(TrustedProcessSpec, Marker), LoginCaptureFailure> {
    let mut spec = shell.capture_spec(vec![]);
    let fish = spec.program.file_name().and_then(|p| p.to_str()) == Some("fish");
    let mut random = [0; 16];
    cate_foundation::fill_random(&mut random).map_err(|_| LoginCaptureFailure::Io)?;
    let nonce: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let begin = format!("CATE_ENV_BEGIN:{nonce}");
    let end = format!("CATE_ENV_END:{nonce}");
    let path = env.to_str().ok_or(LoginCaptureFailure::InvalidCommand)?;
    let status = format!("cate_env_status_{nonce}");
    // Fish has its own quoting, assignment and exit status.
    let (quoted, keep) = if fish {
        let path = path.replace('\\', "\\\\").replace('\'', "\\'");
        (path, format!("set {status} $status"))
    } else {
        (path.replace('\'', "'\\''"), format!("{status}=$?"))
    };
    let command = format!(
        "printf '\\000{begin}\\000'; '{quoted}' -0; {keep}; printf '\\000{end}\\000'; exit \"${status}\""
    );
    spec.args = vec!["-ilc".into(), command.into()];
    Ok((
        spec,
        Marker {
            begin: format!("\0{begin}\0").into_bytes(),
            end: format!("\0{end}\0").into_bytes(),
        },
    ))
}
fn parse(bytes: &[u8], marker: &Marker) -> Result<BTreeMap<String, String>, LoginCaptureFailure> {
    fn unique(bytes: &[u8], needle: &[u8]) -> Option<usize> {
        let mut matches = bytes
            .windows(needle.len())
            .enumerate()
            .filter(|(_, b)| *b == needle)
            .map(|(n, _)| n);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
    let start =
        unique(bytes, &marker.begin).ok_or(LoginCaptureFailure::Malformed)? + marker.begin.len();
    let end = unique(bytes, &marker.end).ok_or(LoginCaptureFailure::Malformed)?;
    if start >= end {
        return Err(LoginCaptureFailure::Malformed);
    }
    let payload = bytes
        .get(start..end)
        .and_then(|p| p.strip_suffix(&[0]))
        .ok_or(LoginCaptureFailure::Malformed)?;
    let mut environment = BTreeMap::new();
    for record in payload.split(|b| *b == 0) {
        if environment.len() >= 128 {
            return Err(LoginCaptureFailure::Limits);
        }
        let record = std::str::from_utf8(record).map_err(|_| LoginCaptureFailure::Malformed)?;
        let (key, value) = record
            .split_once('=')
            .ok_or(LoginCaptureFailure::Malformed)?;
        if key.is_empty()
            || key.chars().any(char::is_control)
            || environment
                .insert(key.to_owned(), value.to_owned())
                .is_some()
        {
            return Err(LoginCaptureFailure::Malformed);
        }
    }
    if environment.get("PATH").is_none_or(|p| p.is_empty()) {
        return Err(LoginCaptureFailure::Malformed);
    }
    Ok(environment)
}
struct Job {
    sessions: TerminalSessions,
    request: LoginCaptureRequest,
    previous: Option<CaptureRecord>,
    committed: bool,
}
impl Job {
    fn adopt(mut self, result: Result<TrustedProcess, TrustedProcessError>) -> LoginCaptureSummary {
        let mut state = self.sessions.0.lock().unwrap_or_else(|p| p.into_inner());
        if !state.stopped
            && let Some(record) = state.login.as_mut().filter(|r| r.request == self.request)
        {
            match result {
                Ok(lease) => record.lease = Some(lease),
                Err(error) => {
                    record.summary.outcome = LoginCaptureOutcome::Failed {
                        reason: match error {
                            TrustedProcessError::Untrusted
                            | TrustedProcessError::RootChanged
                            | TrustedProcessError::Trust(TrustError::Storage) => {
                                LoginCaptureFailure::Untrusted
                            }
                            TrustedProcessError::Capacity => LoginCaptureFailure::Capacity,
                            TrustedProcessError::InvalidCommand => {
                                LoginCaptureFailure::InvalidCommand
                            }
                            TrustedProcessError::Closing | TrustedProcessError::Unknown => {
                                LoginCaptureFailure::Gone
                            }
                            _ => LoginCaptureFailure::Io,
                        },
                    }
                }
            }
            self.committed = true;
            return record.summary.clone();
        }
        self.committed = true;
        LoginCaptureSummary {
            epoch: self.request.epoch.clone(),
            operation: self.request.operation,
            outcome: LoginCaptureOutcome::Failed {
                reason: LoginCaptureFailure::Gone,
            },
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if !self.committed {
            let mut state = self.sessions.0.lock().unwrap_or_else(|p| p.into_inner());
            if state
                .login
                .as_ref()
                .is_some_and(|r| r.request == self.request && r.pending())
            {
                state.login = self.previous.take();
            }
        }
    }
}
fn finish(
    sessions: TerminalSessions,
    request: LoginCaptureRequest,
    marker: Marker,
    output: CaptureOutput,
) {
    let mut state = sessions.0.lock().unwrap_or_else(|p| p.into_inner());
    if state.stopped
        || state
            .login
            .as_ref()
            .is_none_or(|r| r.request != request || !r.pending())
    {
        return;
    }
    let result = if let Some(failure) = output.failure {
        Err(match failure {
            CaptureFailure::TimedOut => LoginCaptureFailure::TimedOut,
            CaptureFailure::OutputLimit => LoginCaptureFailure::OutputLimit,
            CaptureFailure::Io => LoginCaptureFailure::Io,
            CaptureFailure::Stopped => LoginCaptureFailure::Stopped,
        })
    } else if output.status.exit.is_none_or(|s| !s.success()) {
        Err(LoginCaptureFailure::Exit)
    } else {
        parse(&output.bytes, &marker).and_then(|env| {
            state
                .shell
                .as_mut()
                .ok_or(LoginCaptureFailure::Gone)?
                .merge_login(env)
                .map_err(|_| LoginCaptureFailure::Limits)
        })
    };
    let record = state.login.as_mut().expect("owned capture record");
    record.summary.outcome = match result {
        Ok(entries) => LoginCaptureOutcome::Captured { entries },
        Err(reason) => LoginCaptureOutcome::Failed { reason },
    };
    record.lease = None;
}
impl TerminalSessions {
    pub fn login_capture_state(&self) -> Result<rpc::LoginCaptureState, TerminalSessionError> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let epoch = ready(&state)?.current().cursor.epoch;
        Ok(rpc::LoginCaptureState {
            epoch,
            configured: state.shell.is_some(),
            sealed: state.shell_sealed,
            summary: state.login.as_ref().map(|r| r.summary.clone()),
        })
    }
    pub fn configure_startup_login(
        &self,
        program: PathBuf,
        timeout: Duration,
    ) -> Result<(), TerminalSessionError> {
        if !crate::terminal_shell::absolute(&program) || timeout.is_zero() || timeout > MAX_TIME {
            return Err(TerminalSessionError::InvalidCommand);
        }
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ready(&state)?;
        if state.shell.is_none() {
            return Err(TerminalSessionError::ShellUnavailable);
        }
        if state.shell_sealed || state.login.is_some() || state.startup_login.is_some() {
            return Err(TerminalSessionError::Conflict);
        }
        state.startup_login = Some((program, timeout));
        Ok(())
    }
    pub(crate) async fn launch_shell_ready(
        &self,
        request: crate::ShellLaunchRequest,
        authorized_by: Option<cate_protocol::CallerToken>,
    ) -> Result<crate::ShellLaunchReply, TerminalSessionError> {
        if !request.valid() {
            return Err(TerminalSessionError::InvalidCommand);
        }
        self.wait_shell_ready(
            &request.session.epoch,
            authorized_by.clone(),
            cate_protocol::external_api::TERMINAL_SHELL,
        )
        .await?;
        self.launch_shell_authorized(request, authorized_by).await
    }
    pub(super) async fn wait_shell_ready(
        &self,
        expected_epoch: &EpochId,
        authorized_by: Option<cate_protocol::CallerToken>,
        command: cate_protocol::external_api::ApiCommand,
    ) -> Result<(), TerminalSessionError> {
        for _ in 0..90 {
            let (trust, retry, initializing) = {
                let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
                let trust = ready(&state)?.clone();
                let epoch = trust.current().cursor.epoch;
                if &epoch != expected_epoch {
                    return Err(TerminalSessionError::Stale);
                }
                let initializing = state.startup_login.is_some() && !state.shell_sealed;
                let summary = state.login.as_ref().map(|r| &r.summary);
                let retryable = summary.is_none_or(|s| {
                    matches!(
                        s.outcome,
                        LoginCaptureOutcome::Failed {
                            reason: LoginCaptureFailure::Untrusted
                                | LoginCaptureFailure::Gone
                                | LoginCaptureFailure::Stopped
                        }
                    )
                });
                let retry = if initializing && retryable {
                    if !trust.current().trusted {
                        return Err(TerminalSessionError::Native(TrustedProcessError::Untrusted));
                    }
                    let (program, timeout) =
                        state.startup_login.as_ref().expect("startup capture plan");
                    Some(LoginCaptureRequest {
                        epoch,
                        operation: summary
                            .map_or(Some(1), |s| s.operation.checked_add(1))
                            .ok_or(TerminalSessionError::Conflict)?,
                        environment_program: program.clone(),
                        timeout: *timeout,
                    })
                } else {
                    None
                };
                (trust, retry, initializing)
            };
            if let Some(retry) = retry {
                let started = self
                    .capture_login_authorized(retry, authorized_by.clone())
                    .await;
                let summary = match started {
                    // The trust worker had other work, such as a file listing.
                    Err(TerminalSessionError::Busy) => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                    started => started?,
                };
                match summary.outcome {
                    LoginCaptureOutcome::Failed {
                        reason: LoginCaptureFailure::Untrusted,
                    } => return Err(TerminalSessionError::Native(TrustedProcessError::Untrusted)),
                    LoginCaptureOutcome::Failed {
                        reason: LoginCaptureFailure::Gone | LoginCaptureFailure::Stopped,
                    } => return Err(TerminalSessionError::Native(TrustedProcessError::Closing)),
                    _ => {}
                }
            }
            if !self
                .login_capture_status()?
                .is_some_and(|s| s.outcome == LoginCaptureOutcome::Pending)
            {
                if initializing && !trust.current().trusted {
                    return Err(TerminalSessionError::Native(TrustedProcessError::Untrusted));
                }
                if let Some(token) = &authorized_by {
                    trust
                        .authorize_cli_caller(token, Some(command))
                        .await
                        .map_err(TerminalSessionError::Native)?;
                }
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(TerminalSessionError::Busy)
    }
    pub fn login_capture_status(
        &self,
    ) -> Result<Option<LoginCaptureSummary>, TerminalSessionError> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ready(&state)?;
        Ok(state.login.as_ref().map(|r| r.summary.clone()))
    }
    pub async fn capture_login_environment(
        &self,
        request: LoginCaptureRequest,
    ) -> Result<LoginCaptureSummary, TerminalSessionError> {
        self.capture_login_authorized(request, None).await
    }
    pub(crate) async fn capture_login_authorized(
        &self,
        request: LoginCaptureRequest,
        authorized_by: Option<cate_protocol::CallerToken>,
    ) -> Result<LoginCaptureSummary, TerminalSessionError> {
        if request.operation == 0
            || !crate::terminal_shell::absolute(&request.environment_program)
            || request.timeout.is_zero()
            || request.timeout > MAX_TIME
        {
            return Err(TerminalSessionError::InvalidCommand);
        }
        let (trust, scope, spec, marker, job) = {
            let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let trust = ready(&state)?.clone();
            if trust.current().cursor.epoch != request.epoch {
                return Err(TerminalSessionError::Stale);
            }
            if let Some(last) = &state.login {
                if last.request.operation == request.operation {
                    return if last.request == request {
                        Ok(last.summary.clone())
                    } else {
                        Err(TerminalSessionError::Conflict)
                    };
                }
                if last.pending() {
                    return Err(TerminalSessionError::Busy);
                }
            }
            if state.shell_sealed {
                return Err(TerminalSessionError::NotReady);
            }
            if state
                .login
                .as_ref()
                .map_or(Some(1), |r| r.request.operation.checked_add(1))
                != Some(request.operation)
            {
                return Err(TerminalSessionError::Conflict);
            }
            let shell = state
                .shell
                .as_ref()
                .ok_or(TerminalSessionError::ShellUnavailable)?;
            let invocation = invocation(shell, &request.environment_program);
            if let Err(reason) = invocation {
                let summary = LoginCaptureSummary {
                    epoch: request.epoch.clone(),
                    operation: request.operation,
                    outcome: LoginCaptureOutcome::Failed { reason },
                };
                state.login = Some(CaptureRecord {
                    request,
                    summary: summary.clone(),
                    lease: None,
                });
                return Ok(summary);
            }
            let (spec, marker) = invocation.expect("validated capture invocation");
            let previous = state.login.take();
            state.login = Some(CaptureRecord {
                request: request.clone(),
                summary: LoginCaptureSummary {
                    epoch: request.epoch.clone(),
                    operation: request.operation,
                    outcome: LoginCaptureOutcome::Pending,
                },
                lease: None,
            });
            let scope = TerminalLaunchScope {
                open: state.open.clone(),
                caller: None,
                authorized_by,
                worktree: None,
            };
            (
                trust,
                scope,
                spec,
                marker,
                Job {
                    sessions: self.clone(),
                    request: request.clone(),
                    previous,
                    committed: false,
                },
            )
        };
        let completing = self.clone();
        let completed_request = request.clone();
        let options = CaptureOptions {
            limit: MAX_BYTES,
            timeout: request.timeout,
            complete: Box::new(move |output| finish(completing, completed_request, marker, output)),
        };
        trust
            .start_capture_owned(spec, options, scope, move |result| job.adopt(result))
            .await
            .map_err(|error| match error {
                TrustedProcessError::Trust(TrustError::Capacity) => TerminalSessionError::Busy,
                error => TerminalSessionError::Native(error),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn marker() -> Marker {
        Marker {
            begin: b"\0BEGIN\0".to_vec(),
            end: b"\0END\0".to_vec(),
        }
    }
    fn framed(payload: &[u8]) -> Vec<u8> {
        let m = marker();
        [
            b"login banner\n".as_slice(),
            &m.begin,
            payload,
            &m.end,
            b"exit banner",
        ]
        .concat()
    }
    #[test]
    fn login_frames_preserve_values_and_reject_partial_duplicate_or_unbounded_environment() {
        let output = framed("PATH=/injected/bin\0VALUE=a=b\nπ\0".as_bytes());
        let env = parse(&output, &marker()).unwrap();
        assert_eq!(env["VALUE"], "a=b\nπ");
        assert_eq!(env["PATH"], "/injected/bin");
        for payload in [
            b"PATH=/bin".as_slice(),
            b"PATH=/bin\0PATH=/other\0",
            b"NO_PATH=value\0",
            b"=value\0",
            b"PATH=/bin\0BAD\0",
            b"PATH=/bin\0VALUE=\xff\0",
        ] {
            assert!(parse(&framed(payload), &marker()).is_err());
        }
        let mut duplicated = output.clone();
        duplicated.extend_from_slice(&marker().begin);
        assert!(parse(&duplicated, &marker()).is_err());
        let mut many = b"PATH=/bin\0".to_vec();
        for n in 0..128 {
            many.extend_from_slice(format!("V{n}=value\0").as_bytes());
        }
        assert!(matches!(
            parse(&framed(&many), &marker()),
            Err(LoginCaptureFailure::Limits)
        ));
    }
}
