use cate_protocol::{CallerToken, terminal_rpc::SessionId};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct CallerScope {
    pub session: SessionId,
    pub open: Arc<AtomicBool>,
    pub screen_open: Option<tokio::sync::watch::Receiver<bool>>,
    pub durable_incarnation: Option<[u8; 16]>,
}
pub(super) struct Credential {
    pub digest: [u8; 32],
    pub scope: CallerScope,
    pub target: cate_protocol::external_api::TargetState,
    pub target_receipt: Option<(
        cate_protocol::external_api::TargetChange,
        cate_protocol::external_api::TargetChanged,
    )>,
    pub control_sequence: u64,
    pub control_receipt: Option<(
        cate_protocol::external_api::ControlRequest,
        cate_protocol::external_api::ControlReply,
    )>,
    /// `cate` on this terminal's PATH, for as long as its token lives.
    pub launcher: Option<super::cli_launcher::Launcher>,
}
impl Credential {
    pub fn change_target(
        &mut self,
        request: cate_protocol::external_api::TargetChange,
        resolved: Result<Option<cate_model::PanelId>, cate_protocol::external_api::TargetRejection>,
    ) -> Result<cate_protocol::external_api::TargetChanged, super::CallerTargetError> {
        use cate_protocol::external_api::*;
        if let Some((last, reply)) = &self.target_receipt
            && last == &request
        {
            return Ok(reply.clone());
        }
        if !request.valid() || request.expected != self.target.cursor {
            return Err(super::CallerTargetError::Conflict);
        }
        let valid_resolution = match &resolved {
            Ok(Some(id)) => request
                .selector
                .as_ref()
                .is_some_and(|s| id.as_str().starts_with(s)),
            Ok(None) => request.selector.is_none(),
            Err(rejection) => request.selector.is_some() && rejection.valid(),
        };
        if !valid_resolution {
            return Err(super::CallerTargetError::Conflict);
        }
        let revision = self
            .target
            .cursor
            .revision
            .checked_add(1)
            .ok_or(super::CallerTargetError::Exhausted)?;
        let outcome = match resolved {
            Ok(target) => {
                self.target.target = target;
                if self.target.target.is_some() {
                    TargetOutcome::Set
                } else {
                    TargetOutcome::Cleared
                }
            }
            Err(rejection) => TargetOutcome::Rejected { rejection },
        };
        self.target.cursor.revision = revision;
        let reply = TargetChanged {
            state: self.target.clone(),
            outcome,
        };
        self.target_receipt = Some((request, reply.clone()));
        Ok(reply)
    }
    pub fn mint(workspace: &str, scope: CallerScope) -> std::io::Result<(CallerToken, Self)> {
        let mut bytes = [0; 32];
        cate_foundation::fill_random(&mut bytes)?;
        let token = CallerToken::new(workspace, bytes)
            .ok_or_else(|| std::io::Error::other("invalid workspace ID"))?;
        let digest = digest(&token);
        let target = cate_protocol::external_api::TargetState {
            cursor: cate_protocol::external_api::TargetCursor {
                caller: scope.session.clone(),
                revision: 0,
            },
            target: None,
        };
        Ok((
            token,
            Self {
                digest,
                scope,
                target,
                target_receipt: None,
                control_sequence: 0,
                control_receipt: None,
                launcher: None,
            },
        ))
    }
    pub fn session(&self) -> Option<SessionId> {
        self.scope
            .open
            .load(Ordering::Acquire)
            .then(|| self.scope.session.clone())
    }
}
pub(super) fn digest(token: &CallerToken) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"cate-terminal-caller-v1\0");
    digest.update(token.as_str().as_bytes());
    digest.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::external_api::*;
    fn credential() -> Credential {
        let session = SessionId {
            epoch: cate_model::EpochId::new("e").unwrap(),
            panel: cate_model::PanelId::new("caller").unwrap(),
            generation: 1,
        };
        Credential {
            digest: [0; 32],
            scope: CallerScope {
                session: session.clone(),
                open: Arc::new(AtomicBool::new(true)),
                screen_open: None,
                durable_incarnation: None,
            },
            target: TargetState {
                cursor: TargetCursor {
                    caller: session,
                    revision: 0,
                },
                target: None,
            },
            target_receipt: None,
            control_sequence: 0,
            control_receipt: None,
            launcher: None,
        }
    }
    #[test]
    fn target_changes_cache_exact_results_even_when_later_resolution_disappears() {
        let mut credential = credential();
        let request = TargetChange {
            expected: credential.target.cursor.clone(),
            selector: Some("chosen".into()),
        };
        let selected = cate_model::PanelId::new("chosen-panel").unwrap();
        let result = credential
            .change_target(request.clone(), Ok(Some(selected)))
            .unwrap();
        assert!(result.matches(&request));
        let missing = TargetRejection {
            reason: TargetFailure::Missing,
            candidates: vec![],
            more: false,
            message: "no panel matching 'chosen'".into(),
        };
        assert_eq!(
            credential
                .change_target(request.clone(), Err(missing))
                .unwrap(),
            result
        );
        assert_eq!(credential.target.cursor.revision, 1);
        let mut changed = request.clone();
        changed.selector = None;
        assert!(matches!(
            credential.change_target(changed, Ok(None)),
            Err(super::super::CallerTargetError::Conflict)
        ));
        let clear = TargetChange {
            expected: credential.target.cursor.clone(),
            selector: None,
        };
        let cleared = credential.change_target(clear.clone(), Ok(None)).unwrap();
        assert!(cleared.matches(&clear));
        assert!(cleared.state.target.is_none());
        assert!(matches!(
            credential.change_target(request, Ok(None)),
            Err(super::super::CallerTargetError::Conflict)
        ));
    }
    #[test]
    fn rejected_selections_consume_one_receipt_and_exhaustion_never_wraps_or_changes_selection() {
        let mut credential = credential();
        let request = TargetChange {
            expected: credential.target.cursor.clone(),
            selector: Some("absent".into()),
        };
        let result = credential
            .change_target(
                request.clone(),
                Err(TargetRejection {
                    reason: TargetFailure::Missing,
                    candidates: vec![],
                    more: false,
                    message: "no panel matching 'absent'".into(),
                }),
            )
            .unwrap();
        assert!(result.matches(&request));
        assert!(credential.target.target.is_none());
        assert_eq!(credential.target.cursor.revision, 1);
        credential.target.cursor.revision = u64::MAX;
        let request = TargetChange {
            expected: credential.target.cursor.clone(),
            selector: None,
        };
        assert!(matches!(
            credential.change_target(request, Ok(None)),
            Err(super::super::CallerTargetError::Exhausted)
        ));
        assert_eq!(credential.target.cursor.revision, u64::MAX);
        assert!(credential.target.target.is_none());
    }

    /// Other work on the trust worker, such as another agent's command, made
    /// `cate panel list` fail as "API operation unavailable" now and then.
    #[tokio::test]
    async fn a_cate_command_waits_for_a_busy_worker() {
        let fixture = cate_test_support::TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        std::fs::create_dir(&root).unwrap();
        let runtime = crate::EngineConfig::new(&root, &fixture.root().join("d"))
            .unwrap()
            .start_local_terminals()
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(cate_protocol::trust_rpc::TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (entered, entry) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let worker = trust.clone();
        let blocking = tokio::spawn(async move {
            worker
                .process_work(move |_, _| {
                    entered.send(()).unwrap();
                    released
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .unwrap();
                })
                .await
        });
        tokio::task::spawn_blocking(move || {
            entry
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
        })
        .await
        .unwrap();
        let token = CallerToken::new(&"0".repeat(32), [7; 32]).unwrap();
        let mut listing = std::pin::pin!(trust.authorize_cli_caller(&token, Some(PANEL_LIST)));
        let early = tokio::time::timeout(std::time::Duration::from_millis(100), &mut listing).await;
        assert!(early.is_err(), "gave up on a busy worker: {early:?}");
        release.send(()).unwrap();
        blocking.await.unwrap().unwrap();
        // Answered now: nobody has this token.
        assert!(matches!(
            listing.await,
            Err(crate::workspace::trust::processes::TrustedProcessError::Unknown)
        ));
    }
}
