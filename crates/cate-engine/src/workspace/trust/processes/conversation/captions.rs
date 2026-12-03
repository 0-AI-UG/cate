use super::{
    ConfinedAppendStamp, ReadPlan, TrustHandle, api, claude, codex, grok, kiro, opencode, pi, plan,
    prompts, transcript_directory, transcript_window,
};
use crate::{DocumentHandle, TrustError, workspace::document::AgentCaptionScope};
use cate_model::AgentProvider;
use cate_protocol::trust_rpc::TrustHealth;
use std::{collections::BTreeMap, ops::Bound, sync::atomic::Ordering, time::Duration};

const CHECK_INTERVAL: Duration = Duration::from_millis(400);

struct TitleObservation {
    title: Option<String>,
    append_stamp: Option<AppendStamp>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AppendStamp {
    transcript: ConfinedAppendStamp,
    index: Option<ConfinedAppendStamp>,
}

impl TrustHandle {
    pub(crate) async fn drive_agent_captions(&self, document: DocumentHandle) {
        let mut changes = self.agent_changes();
        let activity = self.process_activity();
        let mut last = super::super::TrustedProcessId::from_number(0);
        let mut append_observed = BTreeMap::new();
        loop {
            changes.borrow_and_update();
            if *activity.borrow() == 0 {
                if changes.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let observed = self
                .process_work(move |inner, state| {
                    if !inner.process_admission.load(Ordering::Acquire) {
                        return None;
                    }
                    let trust = inner.verify(state).ok()?;
                    if !trust.trusted || trust.health != TrustHealth::Ready {
                        return None;
                    }
                    inner.verify_process_root(state).ok()?;
                    // Each pass checks one terminal. Continue through the bounded
                    // process registry before returning to the first active one.
                    state
                        .processes
                        .entries
                        .range((Bound::Excluded(last), Bound::Unbounded))
                        .chain(state.processes.entries.range(..=last))
                        .find_map(|(&id, entry)| {
                            let credential = entry.credential.as_ref()?;
                            let incarnation = credential.scope.durable_incarnation?;
                            let transcript = entry.agent.as_ref()?.transcript.as_ref()?;
                            if !matches!(
                                transcript.provider,
                                AgentProvider::Kiro
                                    | AgentProvider::OpenCode
                                    | AgentProvider::Pi
                                    | AgentProvider::ClaudeCode
                                    | AgentProvider::Codex
                                    | AgentProvider::Grok
                            ) || entry.child.is_none()
                                || entry.stop.load(Ordering::Acquire)
                                || transcript
                                    .codex_archive
                                    .as_ref()
                                    .is_some_and(codex::ArchiveProof::reverted)
                            {
                                return None;
                            }
                            let session = credential.session()?;
                            let (read, _) = plan(
                                entry,
                                api::TerminalResource {
                                    session: session.clone(),
                                    terminal: id.number(),
                                },
                            )
                            .ok()?;
                            Some((
                                id,
                                read,
                                AgentCaptionScope {
                                    session,
                                    incarnation,
                                    open: credential.scope.open.clone(),
                                    stopping: entry.stop.clone(),
                                    current_conversation: transcript.caption_current.clone(),
                                    trust: inner.changed.subscribe(),
                                    expected_trust: trust.cursor.clone(),
                                },
                            ))
                        })
                })
                .await;
            let retry = match observed {
                Ok(Some((id, read, scope))) => {
                    last = id;
                    let generation = read.generation;
                    let append_stamp = append_observed
                        .get(&id)
                        .and_then(|&(observed, stamp)| (observed == generation).then_some(stamp));
                    if let Ok(permit) = self.inner.conversation_readers.clone().try_acquire_owned()
                        && let Ok(Some(observation)) = tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            read_title(&read, append_stamp)
                        })
                        .await
                    {
                        let accepted = if let Some(title) = observation.title {
                            let session = scope.session.clone();
                            let live = self
                                .process_work(move |inner, state| {
                                    prompts::live_agent(inner, state, &session, Some(id.number()))
                                        .is_ok()
                                })
                                .await
                                .unwrap_or(false);
                            // No process lock or worker permit is held while the
                            // document owner checks the captured scope and commits.
                            live && document.publish_agent_caption(scope, title).await.is_ok()
                        } else {
                            true
                        };
                        if accepted && let Some(stamp) = observation.append_stamp {
                            append_observed.insert(id, (generation, stamp));
                            if append_observed.len() > crate::MAX_TRUSTED_PROCESSES {
                                append_observed.pop_first();
                            }
                        }
                    }
                    true
                }
                Ok(None) => false,
                Err(TrustError::Stopped) => return,
                Err(_) => true,
            };
            tokio::select! {
                change = changes.changed() => if change.is_err() { return; },
                () = tokio::time::sleep(CHECK_INTERVAL), if retry => {},
            }
        }
    }
}

fn read_title(read: &ReadPlan, previous_append: Option<AppendStamp>) -> Option<TitleObservation> {
    let directory = transcript_directory(read).ok()?;
    let title = match read.provider {
        AgentProvider::Kiro => {
            kiro::resolve_source(&directory, &read.root, &read.source, &read.workspace)
                .ok()?
                .title
        }
        AgentProvider::OpenCode => {
            opencode::title(&directory, &read.root, &read.source, &read.workspace)
                .ok()
                .flatten()
        }
        AgentProvider::Grok => grok::title(&directory, read, None),
        AgentProvider::Codex => {
            let index = codex::TitleIndex::open(&directory, read)?;
            let transcript = directory.append_stamp(&read.source.relative).ok()?;
            let stamp = AppendStamp {
                transcript,
                index: Some(index.stamp),
            };
            if previous_append == Some(stamp) {
                return None;
            }
            return Some(TitleObservation {
                title: index.title(&directory, read, transcript).ok()?,
                append_stamp: Some(stamp),
            });
        }
        provider @ (AgentProvider::Pi | AgentProvider::ClaudeCode) => {
            let stamp = directory.append_stamp(&read.source.relative).ok()?;
            if previous_append
                == Some(AppendStamp {
                    transcript: stamp,
                    index: None,
                })
            {
                return None;
            }
            let window = transcript_window(&directory, read, None).ok()?;
            let title = if provider == AgentProvider::Pi {
                pi::title(&directory, read, &window).ok()?
            } else {
                claude::title(&directory, read, &window).ok()?
            };
            return Some(TitleObservation {
                title,
                append_stamp: Some(AppendStamp {
                    transcript: window.stamp,
                    index: None,
                }),
            });
        }
        _ => return None,
    };
    Some(TitleObservation {
        title,
        append_stamp: None,
    })
}
