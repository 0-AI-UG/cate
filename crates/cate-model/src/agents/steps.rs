//! The steps an agent chat shows: tool calls the agent's hooks reported,
//! read the same way for every CLI (legacy `agentStep`).

use super::AgentProvider;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Fields that name what a tool worked on, most telling first.
const SUBJECT_FIELDS: [&str; 11] = [
    "command",
    "cmd",
    "file_path",
    "filePath",
    "path",
    "target_file",
    "pattern",
    "query",
    "url",
    "description",
    "prompt",
];
/// Subject fields that hold a path, shown relative to the agent's checkout.
const PATH_FIELDS: [&str; 4] = ["file_path", "filePath", "path", "target_file"];
pub const MAX_STEP_SUBJECT_CHARS: usize = 160;
pub const MAX_STEP_TOOL_CHARS: usize = 64;

/// One reported tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentStep {
    /// The tool's name as the CLI calls it.
    pub tool: String,
    /// What it worked on (a command, a path, a pattern), one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// When the runtime received it (RFC 3339, UTC).
    pub at: String,
    /// The CLI reported the call as failed (not every CLI can tell).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

impl AgentStep {
    pub fn valid(&self) -> bool {
        let line = |text: &str, max: usize| {
            !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
        };
        line(&self.tool, MAX_STEP_TOOL_CHARS)
            && self
                .subject
                .as_deref()
                .is_none_or(|subject| line(subject, MAX_STEP_SUBJECT_CHARS))
            && line(&self.at, 64)
    }
}

fn one_line(text: &str, max: usize) -> Option<String> {
    let line = text.trim().lines().next()?.trim();
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    if line.is_empty() {
        return None;
    }
    let mut chars = line.chars();
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    Some(out)
}

/// A path inside one of the agent's checkouts, as that checkout names it.
fn relative<'a>(path: &'a str, checkouts: &[&str]) -> &'a str {
    checkouts
        .iter()
        .find_map(|root| {
            let root = root.trim_end_matches('/');
            let rest = path.strip_prefix(root).filter(|_| root.starts_with('/'))?;
            if rest.is_empty() {
                return Some(".");
            }
            rest.strip_prefix('/').filter(|rest| !rest.is_empty())
        })
        .unwrap_or(path)
}

/// The files an `apply_patch` envelope touches, as their checkout names
/// them (legacy steps name an edit by the files it changed).
fn patch_files(input: &Value, checkouts: &[&str]) -> Option<String> {
    let patch = input["command"].as_str().or(input.as_str())?;
    if !patch.trim_start().starts_with("*** Begin Patch") {
        return None;
    }
    let mut files: Vec<&str> = Vec::new();
    for line in patch.lines() {
        let Some(path) = ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
            .iter()
            .find_map(|marker| line.strip_prefix(marker))
        else {
            continue;
        };
        let path = relative(path.trim(), checkouts);
        if !path.is_empty() && !files.contains(&path) {
            files.push(path);
        }
    }
    (!files.is_empty()).then(|| files.join(", "))
}

fn subject_of(input: &Value, checkouts: &[&str]) -> Option<String> {
    if let Some(files) = patch_files(input, checkouts) {
        return one_line(&files, MAX_STEP_SUBJECT_CHARS);
    }
    let text = match input {
        Value::String(text) => text.clone(),
        Value::Object(fields) => SUBJECT_FIELDS.iter().find_map(|field| {
            let text = match &fields.get(*field)? {
                Value::String(text) if !text.trim().is_empty() => text.clone(),
                Value::Array(parts) if !parts.is_empty() => parts
                    .iter()
                    .map(|part| part.as_str())
                    .collect::<Option<Vec<_>>>()?
                    .join(" "),
                _ => return None,
            };
            Some(if PATH_FIELDS.contains(field) {
                relative(text.trim(), checkouts).to_owned()
            } else {
                text
            })
        })?,
        _ => return None,
    };
    one_line(&text, MAX_STEP_SUBJECT_CHARS)
}

/// Whether the CLI marked the call failed, on its output or the payload
/// itself (legacy `reportedToolCall`).
fn marked_failed(payload: &Value, output: &Value) -> bool {
    output["is_error"] == true
        || output["success"] == false
        || payload["success"] == false
        || payload["error_type"]
            .as_str()
            .is_some_and(|kind| !kind.is_empty())
        || matches!(
            output["status"].as_str().or(payload["status"].as_str()),
            Some("error" | "failed" | "declined")
        )
}

/// The step a finished tool call hook reports, if this provider's hook is
/// one. `at` is the runtime's clock; paths show relative to the checkout the
/// hook names, else to `workspace`.
pub fn agent_step_of_hook(
    provider: AgentProvider,
    payload: &Value,
    at: String,
    workspace: Option<&str>,
) -> Option<AgentStep> {
    let null = Value::Null;
    // Each CLI's finished tool call, as its hook reports it (legacy
    // `AgentHookSpec.toolCall`): name, input, output and failure.
    let (name, input, output, failed) = match provider {
        AgentProvider::ClaudeCode => {
            // A call that failed has its own event.
            let failed = match payload["hook_event_name"].as_str()? {
                "PostToolUse" => false,
                "PostToolUseFailure" => true,
                _ => return None,
            };
            let name = payload["tool_name"].as_str()?;
            (
                name,
                &payload["tool_input"],
                &payload["tool_response"],
                failed,
            )
        }
        AgentProvider::Codex => {
            (payload["hook_event_name"] == "PostToolUse").then_some(())?;
            let name = payload["tool_name"].as_str()?;
            (
                name,
                &payload["tool_input"],
                &payload["tool_response"],
                false,
            )
        }
        AgentProvider::Kiro => {
            matches!(
                payload["hook_event_name"].as_str(),
                Some("PostToolUse" | "postToolUse")
            )
            .then_some(())?;
            let name = payload["tool_name"].as_str()?;
            (
                name,
                &payload["tool_input"],
                &payload["tool_response"],
                false,
            )
        }
        AgentProvider::Cursor => match payload["hook_event_name"].as_str()? {
            // The edit hook carries the file on the payload itself.
            "afterFileEdit" => ("Edit", payload, &null, false),
            // Cursor also reports a generic Write for the same edit;
            // afterFileEdit is authoritative.
            "postToolUse" if payload["tool_name"] != "Write" => {
                let name = payload["tool_name"].as_str()?;
                (name, &payload["tool_input"], &payload["tool_output"], false)
            }
            _ => return None,
        },
        AgentProvider::Grok => {
            (payload["hookEventName"] == "post_tool_use").then_some(())?;
            let name = payload["toolName"].as_str()?;
            (name, &payload["toolInput"], &payload["toolResponse"], false)
        }
        AgentProvider::OpenCode => {
            let part = &payload["part"];
            let failed = match part["state"]["status"].as_str() {
                Some("completed") => false,
                Some("error") => true,
                _ => return None,
            };
            (payload["type"] == "message.part.updated" && part["type"] == "tool").then_some(())?;
            let name = part["tool"].as_str()?;
            (name, &part["state"]["input"], &null, failed)
        }
        AgentProvider::Pi => {
            (payload["type"] == "tool_execution_end" && payload["executed"] != false)
                .then_some(())?;
            let name = payload["toolName"].as_str()?;
            (!name.trim().is_empty()).then_some(())?;
            (name, &payload["input"], &null, payload["isError"] == true)
        }
    };
    let tool = one_line(name, MAX_STEP_TOOL_CHARS).unwrap_or_else(|| "Tool".into());
    // The checkout the hook ran in, then the workspace.
    let checkouts: Vec<&str> = [&payload["cwd"], &payload["directory"]]
        .into_iter()
        .chain(payload["workspace_roots"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .chain(workspace)
        .collect();
    Some(AgentStep {
        tool,
        subject: subject_of(input, &checkouts),
        at,
        failed: failed || marked_failed(payload, output),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(provider: AgentProvider, payload: Value) -> Option<AgentStep> {
        agent_step_of_hook(
            provider,
            &payload,
            "2026-11-30T10:00:00.000Z".into(),
            Some("/repo"),
        )
    }

    #[test]
    fn claude_and_codex_tool_calls_name_what_they_worked_on() {
        let bash = step(
            AgentProvider::ClaudeCode,
            json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
                   "tool_input": {"command": "cargo test\nmore", "description": "run"}}),
        )
        .unwrap();
        assert_eq!(bash.tool, "Bash");
        assert_eq!(bash.subject.as_deref(), Some("cargo test"));
        assert!(bash.valid());
        let edit = step(
            AgentProvider::ClaudeCode,
            json!({"hook_event_name": "PostToolUse", "tool_name": "Edit",
                   "tool_input": {"file_path": "src/lib.rs", "old_string": "a"}}),
        )
        .unwrap();
        assert_eq!(edit.subject.as_deref(), Some("src/lib.rs"));
        let shell = step(
            AgentProvider::Codex,
            json!({"hook_event_name": "PostToolUse", "tool_name": "shell",
                   "tool_input": {"command": ["bash", "-lc", "ls"]}}),
        )
        .unwrap();
        assert_eq!(shell.subject.as_deref(), Some("bash -lc ls"));
        let bare = step(
            AgentProvider::Codex,
            json!({"hook_event_name": "PostToolUse", "tool_name": "  ", "tool_input": {}}),
        )
        .unwrap();
        assert_eq!((bare.tool.as_str(), bare.subject), ("Tool", None));
    }

    #[test]
    fn only_completed_tool_calls_are_steps() {
        let pre = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {}});
        assert_eq!(step(AgentProvider::ClaudeCode, pre), None);
        // Another CLI's field names are not this CLI's tool call.
        let post = json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": {}});
        assert_eq!(step(AgentProvider::Pi, post.clone()), None);
        assert_eq!(step(AgentProvider::Grok, post), None);
        let running = json!({"type": "message.part.updated",
            "part": {"type": "tool", "tool": "bash", "state": {"status": "running", "input": {}}}});
        assert_eq!(step(AgentProvider::OpenCode, running), None);
        let skipped = json!({"type": "tool_execution_end", "toolName": "bash", "executed": false});
        assert_eq!(step(AgentProvider::Pi, skipped), None);
        let write = json!({"hook_event_name": "postToolUse", "tool_name": "Write",
            "tool_input": {"file_path": "a.rs"}});
        assert_eq!(step(AgentProvider::Cursor, write), None);
    }

    #[test]
    fn every_cli_reports_steps_with_its_own_field_names() {
        let named = |provider, payload| {
            let step = step(provider, payload).unwrap();
            assert!(step.valid());
            (step.tool, step.subject)
        };
        let expect = |tool: &str, subject: &str| (tool.to_owned(), Some(subject.to_owned()));
        assert_eq!(
            named(
                AgentProvider::Cursor,
                json!({"hook_event_name": "postToolUse",
                "tool_name": "Shell", "tool_input": {"command": "ls -la"}})
            ),
            expect("Shell", "ls -la")
        );
        assert_eq!(
            named(
                AgentProvider::Cursor,
                json!({"hook_event_name": "afterFileEdit",
                "file_path": "/repo/src/main.rs", "edits": []})
            ),
            expect("Edit", "src/main.rs")
        );
        for event in ["PostToolUse", "postToolUse"] {
            assert_eq!(
                named(
                    AgentProvider::Kiro,
                    json!({"hook_event_name": event,
                    "tool_name": "fs_read", "tool_input": {"path": "README.md"}})
                ),
                expect("fs_read", "README.md")
            );
        }
        assert_eq!(
            named(
                AgentProvider::Grok,
                json!({"hookEventName": "post_tool_use",
                "toolName": "run_terminal_cmd", "toolInput": {"command": "cargo build"}})
            ),
            expect("run_terminal_cmd", "cargo build")
        );
        assert_eq!(
            named(
                AgentProvider::OpenCode,
                json!({"type": "message.part.updated",
                "sessionID": "ses_1", "part": {"type": "tool", "tool": "grep",
                "state": {"status": "completed", "input": {"pattern": "fn main"}}}})
            ),
            expect("grep", "fn main")
        );
        assert_eq!(
            named(
                AgentProvider::Pi,
                json!({"type": "tool_execution_end",
                "toolName": "read", "input": {"path": "Cargo.toml"}})
            ),
            expect("read", "Cargo.toml")
        );
    }

    #[test]
    fn legacy_tool_subjects_normalize_commands_paths_and_bounds() {
        let cases = [
            (
                "Bash",
                json!({"command": "npm test\nmore"}),
                "Bash",
                Some("npm test"),
            ),
            (
                "shell",
                json!({"command": ["git", "status"]}),
                "shell",
                Some("git status"),
            ),
            (
                "read_file",
                json!({"filePath": "/fixture/a.ts"}),
                "read_file",
                Some("/fixture/a.ts"),
            ),
            (" ", json!(42), "Tool", None),
        ];
        let describe = |name, input| {
            step(
                AgentProvider::ClaudeCode,
                json!({"hook_event_name": "PostToolUse", "tool_name": name, "tool_input": input}),
            )
            .unwrap()
        };
        for (name, input, tool, subject) in cases {
            let observed = describe(name, input);
            assert_eq!(observed.tool, tool);
            assert_eq!(observed.subject.as_deref(), subject);
            assert!(observed.valid());
        }
        let subject = describe("Grep", json!({"pattern": "x".repeat(300)}))
            .subject
            .unwrap();
        assert_eq!(subject.chars().count(), 160);
        assert!(subject.ends_with('…'));
    }

    #[test]
    fn failed_calls_are_marked_for_every_way_a_cli_reports_them() {
        let failed = |provider, payload| step(provider, payload).unwrap().failed;
        assert!(failed(
            AgentProvider::ClaudeCode,
            json!({"hook_event_name": "PostToolUseFailure", "tool_name": "Bash",
                   "tool_input": {"command": "false"}, "error": "exit 1"})
        ));
        assert!(!failed(
            AgentProvider::ClaudeCode,
            json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
                   "tool_input": {"command": "true"}, "tool_response": {"stdout": ""}})
        ));
        assert!(failed(
            AgentProvider::Codex,
            json!({"hook_event_name": "PostToolUse", "tool_name": "apply_patch",
                   "tool_input": {}, "tool_response": {"success": false}})
        ));
        assert!(failed(
            AgentProvider::Kiro,
            json!({"hook_event_name": "postToolUse", "tool_name": "fs_write",
                   "tool_input": {}, "tool_response": {"is_error": true}})
        ));
        assert!(failed(
            AgentProvider::Cursor,
            json!({"hook_event_name": "postToolUse", "tool_name": "Shell",
                   "tool_input": {}, "tool_output": {"status": "error"}})
        ));
        assert!(failed(
            AgentProvider::Grok,
            json!({"hookEventName": "post_tool_use", "toolName": "edit",
                   "toolInput": {}, "error_type": "tool_error"})
        ));
        assert!(failed(
            AgentProvider::OpenCode,
            json!({"type": "message.part.updated", "part": {"type": "tool", "tool": "bash",
                   "state": {"status": "error", "input": {"command": "false"}}}})
        ));
        assert!(failed(
            AgentProvider::Pi,
            json!({"type": "tool_execution_end", "toolName": "bash",
                   "input": {"command": "false"}, "isError": true})
        ));
        let ok = step(
            AgentProvider::Pi,
            json!({"type": "tool_execution_end", "toolName": "bash", "input": {}, "isError": false}),
        )
        .unwrap();
        assert!(!ok.failed);
        // Old peers' steps carry no flag.
        let encoded = serde_json::to_value(&ok).unwrap();
        assert!(encoded.get("failed").is_none());
    }

    #[test]
    fn paths_show_relative_to_the_checkout() {
        let subject = |payload| step(AgentProvider::ClaudeCode, payload).unwrap().subject;
        // The hook's own checkout (a worktree) wins over the workspace.
        assert_eq!(
            subject(
                json!({"hook_event_name": "PostToolUse", "tool_name": "Read",
                "cwd": "/repo/.worktrees/fix/",
                "tool_input": {"file_path": "/repo/.worktrees/fix/src/lib.rs"}})
            ),
            Some("src/lib.rs".into())
        );
        assert_eq!(
            subject(
                json!({"hook_event_name": "PostToolUse", "tool_name": "Read",
                "tool_input": {"file_path": "/repo/README.md"}})
            ),
            Some("README.md".into())
        );
        // A sibling directory sharing the prefix is not inside the checkout.
        assert_eq!(
            subject(
                json!({"hook_event_name": "PostToolUse", "tool_name": "Read",
                "tool_input": {"file_path": "/repository/a.rs"}})
            ),
            Some("/repository/a.rs".into())
        );
        assert_eq!(
            subject(json!({"hook_event_name": "PostToolUse", "tool_name": "LS",
                "tool_input": {"path": "/repo"}})),
            Some(".".into())
        );
        // Commands are left as typed.
        assert_eq!(
            subject(
                json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
                "tool_input": {"command": "cat /repo/a.rs"}})
            ),
            Some("cat /repo/a.rs".into())
        );
    }

    #[test]
    fn long_subjects_are_shortened_to_one_line() {
        let long = "x".repeat(400);
        let step = step(
            AgentProvider::ClaudeCode,
            json!({"hook_event_name": "PostToolUse", "tool_name": "Read",
                   "tool_input": {"path": long}}),
        )
        .unwrap();
        let subject = step.subject.unwrap();
        assert_eq!(subject.chars().count(), MAX_STEP_SUBJECT_CHARS);
        assert!(subject.ends_with('…'));
    }
}
