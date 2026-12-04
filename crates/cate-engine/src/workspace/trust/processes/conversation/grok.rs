use super::{
    Code, ConfinedAppendStamp, ConfinedAppendWindow, ConfinedDirectory, HEADER_BYTES, ReadPlan,
    RpcError, Value, WindowPage, error, grok_session_prefix, grok_transcript_path,
    message_timestamp, normalize_title, rpc,
    stream::{Group, RecentPage, Record, ReverseRecords, utc_millis},
    window_bounds,
};
use rpc::ConversationRole;
use std::path::Path;

pub(super) fn title(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    selected: Option<ConfinedAppendStamp>,
) -> Option<String> {
    let source = &plan.source;
    if plan.root.starts_with(&plan.workspace)
        || plan.workspace.starts_with(&plan.root)
        || grok_transcript_path(&plan.workspace, &source.session)? != source.relative
    {
        return None;
    }
    let parent = source.relative.parent()?;
    let identity = directory.unaliased_directory_identity(parent).ok()?;
    let summary = directory
        .read_unaliased(
            &source.relative.with_file_name("summary.json"),
            HEADER_BYTES,
        )
        .ok()?;
    let summary: Value = serde_json::from_slice(&summary).ok()?;
    if let Some(info) = summary.get("info")
        && (!info.is_object()
            || info
                .get("session_id")
                .is_some_and(|value| value.as_str() != Some(source.session.as_str()))
            || info.get("cwd").is_some_and(|value| {
                value.as_str().map(Path::new) != Some(plan.workspace.as_path())
            }))
    {
        return None;
    }
    let title = normalize_title(summary["generated_title"].as_str()?)?;
    let window = directory
        .read_append_window(&source.relative, HEADER_BYTES, 1, None)
        .ok()?;
    if selected.is_some_and(|stamp| stamp.identity != window.stamp.identity)
        || directory.unaliased_directory_identity(parent).ok()? != identity
    {
        return None;
    }
    grok_session_prefix(&window.head, &source.session)?;
    Some(title)
}

fn contains_session(bytes: &[u8], session: &str) -> bool {
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .filter(|line| line.ends_with(b"\n"))
        .any(|line| {
            serde_json::from_slice::<Value>(line)
                .is_ok_and(|record| record["params"]["sessionId"] == session)
        })
}

pub(super) fn read_windows(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    window: &ConfinedAppendWindow,
) -> Result<WindowPage, RpcError> {
    let (first, end, _) = window_bounds(window);
    if !window.head.is_empty()
        && !contains_session(&window.head, &plan.source.session)
        && !contains_session(&window.bytes[first..end], &plan.source.session)
    {
        return Err(error(
            Code::Gone,
            "transcript session does not match the agent",
        ));
    }
    let mut records = ReverseRecords::new(directory, plan, window);
    let mut pending: Option<(Option<String>, Group)> = None;
    let mut page = RecentPage::default();
    while let Some(Record {
        boundary,
        line,
        skipped_bytes,
    }) = records.next()?
    {
        // An oversized record can hide a provider boundary. Do not join a
        // streamed message across bytes that could not be decoded.
        if skipped_bytes
            && let Some((_, group)) = pending.take()
            && !page.push(group, true)
        {
            break;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let params = &record["params"];
        let bound = params["sessionId"] == plan.source.session;
        // Grok can emit sessionless control markers, but another session's
        // updates cannot delimit the authenticated session's replies.
        if !bound && !params["sessionId"].is_null() {
            continue;
        }
        let update = &params["update"];
        let Some(kind) = update["sessionUpdate"].as_str() else {
            continue;
        };
        let role = match kind {
            "user_message_chunk" => Some(ConversationRole::User),
            "agent_message_chunk" => Some(ConversationRole::Assistant),
            _ => None,
        };
        let Some(role) = role else {
            if let Some((_, group)) = pending.take()
                && !page.push(group, false)
            {
                break;
            }
            continue;
        };
        if !bound {
            continue;
        }
        let content = &update["content"];
        let Some(text) = content["text"]
            .as_str()
            .filter(|text| !text.is_empty() && content["type"] == "text")
        else {
            continue;
        };
        let prompt = params["_meta"]["promptId"].as_str();
        if pending
            .as_ref()
            .is_some_and(|(current, group)| group.role != role || current.as_deref() != prompt)
            && let Some((_, group)) = pending.take()
            && !page.push(group, false)
        {
            break;
        }
        let (_, group) =
            pending.get_or_insert_with(|| (prompt.map(str::to_owned), Group::new(role, boundary)));
        group.prepend(text, "", timestamp(&record));
    }
    if let Some((_, group)) = pending {
        page.push(group, records.before > 0);
    }
    Ok(page.finish(records.before))
}

fn timestamp(record: &Value) -> Option<String> {
    let millis = record["params"]["_meta"]["agentTimestampMs"]
        .as_f64()
        .and_then(utc_millis)
        .or_else(|| {
            record["timestamp"]
                .as_f64()
                .and_then(|value| utc_millis(if value > 1e12 { value } else { value * 1_000.0 }))
        });
    millis.or_else(|| message_timestamp(record))
}

#[cfg(test)]
mod tests {
    use super::super::{Transcript, grok_transcript_path};
    use crate::TrustedProcessSpec;
    use cate_model::{AgentHookKind, AgentProvider};
    use serde_json::json;
    use std::{collections::BTreeMap, ffi::OsString, fs, os::unix::fs::symlink};

    #[test]
    fn grok_resume_binds_authenticated_stop_and_companion_replay_history() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("project");
        fs::create_dir(&workspace).unwrap();
        let home = root.join("grok");
        let session = "native-session";
        let updates = home
            .join("sessions")
            .join(grok_transcript_path(&workspace, session).unwrap());
        fs::create_dir_all(updates.parent().unwrap()).unwrap();
        fs::write(
            &updates,
            b"{\"params\":{\"sessionId\":\"native-session\"}}\n",
        )
        .unwrap();
        let history = updates.with_file_name("chat_history.jsonl");
        fs::write(
            &history,
            b"{\"type\":\"user\",\"content\":\"first turn\"}\n",
        )
        .unwrap();
        let spec = TrustedProcessSpec {
            program: "/unused/grok".into(),
            args: Vec::new(),
            environment: BTreeMap::from([("GROK_HOME".into(), home.into_os_string())]),
        };
        let provider = AgentProvider::Grok;
        let mut transcript = Transcript::configured(provider, &spec, &workspace).unwrap();
        let mut stop = json!({
            "hookEventName": "stop_cancelled",
            "sessionId": session,
            "cwd": workspace,
            "workspaceRoot": workspace,
            "transcriptPath": updates,
        });
        transcript.observe(AgentHookKind::TurnEnd, Some(session), false, &stop);
        assert!(!transcript.has_resume());
        stop["hookEventName"] = json!("stop");
        stop["workspaceRoot"] = json!(root);
        transcript.observe(AgentHookKind::TurnEnd, Some(session), false, &stop);
        assert!(!transcript.has_resume());
        stop["workspaceRoot"] = json!(workspace);
        transcript.observe(AgentHookKind::TurnEnd, Some(session), false, &stop);
        let first = transcript.resume_evidence().unwrap();
        let restored = first.recover(provider, &spec, &workspace).unwrap();
        assert_eq!(
            restored.resume_args(&spec).unwrap(),
            [OsString::from("--resume"), OsString::from(session)]
        );
        assert!(first.recover(provider, &spec, &root).is_none());

        fs::write(
            &history,
            b"{\"type\":\"user\",\"content\":\"second turn\"}\n",
        )
        .unwrap();
        assert!(restored.resume_args(&spec).is_none());
        assert!(first.recover(provider, &spec, &workspace).is_none());
        transcript.observe(AgentHookKind::TurnEnd, Some(session), false, &stop);
        let second = transcript.resume_evidence().unwrap();
        assert!(second.recover(provider, &spec, &workspace).is_some());

        let preserved = history.with_file_name("saved-history.jsonl");
        fs::rename(&history, &preserved).unwrap();
        symlink(&preserved, &history).unwrap();
        assert!(second.recover(provider, &spec, &workspace).is_none());
    }
}

#[cfg(test)]
#[path = "grok/phase2_legacy_metadata.rs"]
mod phase2_legacy_metadata;
