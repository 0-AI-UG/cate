//! The steps an agent chat shows: tool calls the agent's hooks reported,
//! read the same way for every CLI (legacy `agentStep`).

use super::AgentProvider;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Fields that name what a tool worked on, most telling first.
const SUBJECT_FIELDS: [&str; 12] = [
    "command",
    "cmd",
    "file_path",
    "filePath",
    "filepath",
    "path",
    "target_file",
    "pattern",
    "query",
    "url",
    "description",
    "prompt",
];
/// Subject fields that hold a path, shown relative to the agent's checkout.
const PATH_FIELDS: [&str; 5] = ["file_path", "filePath", "filepath", "path", "target_file"];
pub const MAX_STEP_SUBJECT_CHARS: usize = 160;
pub const MAX_STEP_TOOL_CHARS: usize = 64;
pub const MAX_STEP_ID_BYTES: usize = 256;
pub const MAX_STEP_DETAIL_CHARS: usize = 2000;
pub const MAX_STEP_OUTPUT_CHARS: usize = 1200;

/// A tool call of the agent, from its start on, as its hooks reported it.
/// Kept only in the runtime's memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentStep {
    /// The CLI's id for the call. With `at` it names the step: some CLIs
    /// count their calls from the start each turn.
    pub id: String,
    pub state: AgentStepState,
    /// It runs, or ran, on beside the turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// The tool's name as the CLI calls it.
    pub tool: String,
    /// What it worked on (a command, a path, a pattern), one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// What for, in the agent's words, one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// All of what it was asked (a script, a task) when that is more. May
    /// hold line breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The end of what it returned. May hold line breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The file it made or looked at that a chat previews: an absolute path,
    /// as in a message's files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// When it started (RFC 3339, UTC).
    pub at: String,
    /// When it ended; absent while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentStepState {
    /// Its end was not reported, also while it goes on in the background.
    Running,
    Done,
    Failed,
    /// The turn or the agent ended first.
    Stopped,
}

impl AgentStep {
    pub fn valid(&self) -> bool {
        let line = |text: &str, max: usize| {
            !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
        };
        let block = |text: &str, max: usize| {
            text.chars().count() <= max
                && !text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        };
        !self.id.is_empty()
            && self.id.len() <= MAX_STEP_ID_BYTES
            && line(&self.tool, MAX_STEP_TOOL_CHARS)
            && [&self.subject, &self.description]
                .into_iter()
                .flatten()
                .all(|text| line(text, MAX_STEP_SUBJECT_CHARS))
            && self
                .detail
                .as_deref()
                .is_none_or(|text| block(text, MAX_STEP_DETAIL_CHARS))
            && self
                .output
                .as_deref()
                .is_none_or(|text| block(text, MAX_STEP_OUTPUT_CHARS))
            && self.file.as_deref().is_none_or(valid_file_id)
            && line(&self.at, 64)
            && self.ended_at.as_deref().is_none_or(|at| line(at, 64))
    }
}

/// The most one id of a file a chat previews may hold.
pub const MAX_FILE_ID_BYTES: usize = 1024;

/// Whether `id` can name a file a chat previews.
pub fn valid_file_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_FILE_ID_BYTES && !id.chars().any(char::is_control)
}

/// The media type of a file a chat previews (an image, Markdown, HTML) by its
/// name; none for any other file.
pub fn preview_type_of(path: &str) -> Option<&'static str> {
    let (_, extension) = path.rsplit_once('.')?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "bmp" => "image/bmp",
        "md" | "markdown" | "mdx" => "text/markdown",
        "html" | "htm" => "text/html",
        _ => return None,
    })
}

/// The file a finished call worked on that a chat previews: one it edited, or
/// an image its input names (a text it only read is no result to show).
fn preview_of(tool: &str, input: &Value, checkouts: &[&str]) -> Option<String> {
    let named = || {
        ["file_path", "filePath", "filepath", "path", "absolute_path"]
            .into_iter()
            .find_map(|field| input[field].as_str())
    };
    let patched = input["command"]
        .as_str()
        .or(input.as_str())
        .filter(|patch| patch.trim_start().starts_with("*** Begin Patch"))
        .into_iter()
        .flat_map(str::lines)
        .find_map(|line| {
            ["*** Update File: ", "*** Add File: "]
                .iter()
                .find_map(|marker| line.strip_prefix(marker))
                .map(str::trim)
                .filter(|path| preview_type_of(path).is_some())
        });
    let file = patched.or_else(|| {
        let path = named()?;
        let kind = preview_type_of(path)?;
        (matches!(tool, "Edit" | "Write") || kind.starts_with("image/")).then_some(path)
    })?;
    let file = if file.starts_with('/') {
        file.to_owned()
    } else {
        let root = checkouts.iter().find(|root| root.starts_with('/'))?;
        format!(
            "{}/{}",
            root.trim_end_matches('/'),
            file.trim_start_matches("./")
        )
    };
    valid_file_id(&file).then_some(file)
}

pub(super) fn one_line(text: &str, max: usize) -> Option<String> {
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

/// The CLIs' own names (lower case) for the tools they share.
const SHARED_TOOLS: [(&str, &[&str]); 8] = [
    (
        "Bash",
        &[
            "bash",
            "shell",
            "shell_command",
            "local_shell",
            "exec_command",
            "powershell",
        ],
    ),
    (
        "Edit",
        &["edit", "multiedit", "apply_patch", "patch", "edit_file"],
    ),
    ("Write", &["write", "write_file"]),
    ("Read", &["read", "read_file"]),
    ("Search", &["grep", "glob", "find", "ls", "list"]),
    ("Web", &["webfetch", "websearch", "web_search", "fetch"]),
    ("Agent", &["task", "agent", "subagent", "spawn_agent"]),
    (
        "Plan",
        &["todowrite", "update_plan", "exitplanmode", "plan_exit"],
    ),
];
const QUESTION_TOOLS: [&str; 3] = ["askuserquestion", "request_user_input", "question"];

/// What a tool call reads as, the same for every CLI. Any other tool (an MCP
/// server's, an extension's) keeps its name.
pub fn tool_name(name: &str) -> String {
    let own = name.trim();
    let key = own.to_ascii_lowercase();
    if QUESTION_TOOLS.contains(&key.as_str()) {
        return "Question".into();
    }
    SHARED_TOOLS
        .iter()
        .find(|(_, names)| names.contains(&key.as_str()))
        .map(|(shared, _)| (*shared).to_owned())
        .or_else(|| one_line(own, MAX_STEP_TOOL_CHARS))
        .unwrap_or_else(|| "Tool".into())
}

/// What a call works on, on one line.
pub(super) fn tool_subject(input: &Value) -> Option<String> {
    subject_of(input, &[])
}

/// `subject` as a checkout names it, when it is a path inside one.
pub(super) fn relative_subject(subject: &str, checkouts: &[&str]) -> String {
    relative(subject, checkouts).to_owned()
}

/// What an agent asks to do: the command it wants to run, else the tool and
/// what it works on.
pub(super) fn tool_request(name: &str, input: &Value) -> Option<String> {
    let command = ["command", "cmd"]
        .into_iter()
        .find_map(|field| match &input[field] {
            Value::String(text) => Some(text.trim().to_owned()),
            Value::Array(parts) => parts
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.join(" ")),
            _ => None,
        })
        .filter(|command| !command.is_empty());
    if let Some(files) = patch_files(input, &[]) {
        return Some(format!("Edit {files}"));
    }
    if command.is_some() {
        return command;
    }
    (!name.trim().is_empty()).then(|| match tool_subject(input) {
        Some(subject) => format!("{} {subject}", tool_name(name)),
        None => tool_name(name),
    })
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
    let tool = tool_name(name);
    // The checkout the hook ran in, then the workspace.
    let checkouts: Vec<&str> = [&payload["cwd"], &payload["directory"]]
        .into_iter()
        .chain(payload["workspace_roots"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .chain(workspace)
        .collect();
    let failed = failed || marked_failed(payload, output);
    let id = super::agent_tool_call(provider, payload)
        .and_then(|call| call.call_id)
        .unwrap_or(name);
    Some(AgentStep {
        id: id.chars().take(MAX_STEP_ID_BYTES / 4).collect(),
        state: if failed {
            AgentStepState::Failed
        } else {
            AgentStepState::Done
        },
        background: false,
        description: None,
        detail: None,
        output: None,
        ended_at: Some(at.clone()),
        file: preview_of(&tool, input, &checkouts),
        tool,
        subject: subject_of(input, &checkouts),
        at,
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
        assert_eq!(step(AgentProvider::Pi, post), None);
        let running = json!({"type": "message.part.updated",
            "part": {"type": "tool", "tool": "bash", "state": {"status": "running", "input": {}}}});
        assert_eq!(step(AgentProvider::OpenCode, running), None);
        let skipped = json!({"type": "tool_execution_end", "toolName": "bash", "executed": false});
        assert_eq!(step(AgentProvider::Pi, skipped), None);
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
                AgentProvider::OpenCode,
                json!({"type": "message.part.updated",
                "sessionID": "ses_1", "part": {"type": "tool", "tool": "grep",
                "state": {"status": "completed", "input": {"pattern": "fn main"}}}})
            ),
            expect("Search", "fn main")
        );
        assert_eq!(
            named(
                AgentProvider::Pi,
                json!({"type": "tool_execution_end",
                "toolName": "read", "input": {"path": "Cargo.toml"}})
            ),
            expect("Read", "Cargo.toml")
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
                "Bash",
                Some("git status"),
            ),
            (
                "read_file",
                json!({"filePath": "/fixture/a.ts"}),
                "Read",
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
        let failed =
            |provider, payload| step(provider, payload).unwrap().state == AgentStepState::Failed;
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
        assert!(ok.state == AgentStepState::Done);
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
