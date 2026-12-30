//! The steps an agent chat shows: tool calls the agent's hooks reported,
//! read the same way for every CLI (legacy `agentStep`).

use super::edits::{call_edits, patch_text, reported};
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
/// The most of an unknown tool's input shown.
const MAX_DETAIL_FIELD_CHARS: usize = 400;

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
    /// The end of what it returned; not of an edit that was made. May hold
    /// line breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// What an edit tool changed, by file; none when it failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<super::AgentFileEdit>,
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
            && super::edits::valid(&self.edits)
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
    let patched = patch_text(input)
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| {
            ["*** Update File: ", "*** Add File: "]
                .iter()
                .find_map(|marker| line.strip_prefix(marker))
        });
    let changed = input["changes"].as_array().into_iter().flatten();
    let changed = changed
        .filter(|change| change["kind"]["type"] != "delete")
        .filter_map(|change| {
            let moved = change["kind"]["move_path"].as_str();
            moved.or_else(|| change["path"].as_str())
        });
    let edited = patched
        .chain(changed)
        .map(str::trim)
        .find(|path| preview_type_of(path).is_some());
    let file = edited.or_else(|| {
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
pub(super) fn relative<'a>(path: &'a str, checkouts: &[&str]) -> &'a str {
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

/// The files a patch touches, as their checkout names them.
fn patch_files(input: &Value, checkouts: &[&str]) -> Option<String> {
    if let Some(changes) = reported(input) {
        let files: Vec<&str> = changes
            .iter()
            .map(|(path, _)| relative(path, checkouts))
            .collect();
        return (!files.is_empty()).then(|| files.join(", "));
    }
    let patch = patch_text(input)?;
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
    let mut key = own.to_ascii_lowercase();
    // Codex puts the group before the name of a tool of one.
    if let Some(rest) = key.strip_prefix("collaboration") {
        key = rest.trim_start_matches(['.', '_']).to_owned();
    }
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

/// Whether a chat shows `step`. Any tool not named here is the agent's own
/// business (looking up tools, messages between agents, its to-do list) or
/// shows otherwise (an agent it started has a row of its own), unless it
/// changed a file or made one to look at.
pub fn step_shown(step: &AgentStep) -> bool {
    tool_shown(&step.tool) || !step.edits.is_empty() || step.file.is_some()
}

/// Whether every call of `tool` shows, as a step names it.
pub fn tool_shown(tool: &str) -> bool {
    matches!(
        tool,
        "Bash" | "Read" | "Write" | "Edit" | "Search" | "Web" | "Question"
    )
}

/// Whether a CLI's tool of this name runs a shell command.
pub fn agent_tool_is_command(name: &str) -> bool {
    tool_name(name) == "Bash"
}

/// What a call shows as, whatever became of it.
pub(super) struct StepWords {
    pub tool: String,
    pub subject: Option<String>,
    pub description: Option<String>,
    pub detail: Option<String>,
    pub file: Option<String>,
    pub edits: Vec<super::AgentFileEdit>,
}

/// The words of a call of `name` with `input` and, once it ended, its
/// `result`; paths show relative to the
/// first of `checkouts` they are in.
pub(super) fn step_words(
    name: &str,
    input: &Value,
    result: &Value,
    checkouts: &[&str],
) -> StepWords {
    let tool = tool_name(name);
    let patch = patch_files(input, checkouts).is_some();
    let subject = subject_of(input, checkouts);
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
    let description = command
        .as_ref()
        .filter(|_| !patch)
        .and_then(|_| input["description"].as_str())
        .and_then(|said| one_line(said, MAX_STEP_SUBJECT_CHARS));
    // An edit's files name it, and its patch says nothing more.
    let detail = (!patch)
        .then(|| {
            let task = (tool == "Agent")
                .then(|| {
                    ["prompt", "message", "task"]
                        .into_iter()
                        .find_map(|field| input[field].as_str())
                })
                .flatten()
                .map(|task| task.trim().to_owned());
            let fields = (subject.is_none()
                && input.as_object().is_some_and(|input| !input.is_empty()))
            .then(|| clipped(&input.to_string(), MAX_DETAIL_FIELD_CHARS));
            command.or(task).or(fields)
        })
        .flatten()
        .map(|whole| clipped(&plain(&whole), MAX_STEP_DETAIL_CHARS))
        .filter(|whole| !whole.is_empty() && Some(whole) != subject.as_ref());
    StepWords {
        file: preview_of(&tool, input, checkouts),
        edits: call_edits(name, input, result, checkouts),
        tool,
        subject,
        description,
        detail,
    }
}

/// The start of a long text.
fn clipped(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_owned(),
        Some(_) => {
            let mut kept: String = text.chars().take(max - 1).collect();
            kept.push('…');
            kept
        }
    }
}

/// Text without terminal escapes and other control characters.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // A control sequence ends in a letter or symbol.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // An operating system command ends in BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next().is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' | '\t' => out.push(c),
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A result as a chat shows it: its end, where the outcome is.
pub(super) fn clipped_end(output: &str) -> Option<String> {
    let text = plain(output);
    let text = text.trim();
    let chars = text.chars().count();
    if chars <= MAX_STEP_OUTPUT_CHARS {
        return (!text.is_empty()).then(|| text.to_owned());
    }
    let mut kept = String::from("…");
    kept.extend(text.chars().skip(chars + 1 - MAX_STEP_OUTPUT_CHARS));
    Some(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentProvider;
    use serde_json::json;

    fn step(provider: AgentProvider, payload: Value) -> Option<AgentStep> {
        let mut log = crate::AgentStepLog::default();
        for used in crate::agent_tool_uses(provider, &payload) {
            log.apply(used, "2026-11-30T10:00:00.000Z", &["/repo"]);
        }
        log.steps(None, usize::MAX)
            .pop()
            .filter(|step| step.state != AgentStepState::Running)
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
            "part": {"type": "tool", "tool": "bash", "callID": "c", "state": {"status": "running", "input": {}}}});
        assert_eq!(step(AgentProvider::OpenCode, running), None);
        let skipped = json!({"type": "tool_execution_end", "toolCallId": "c", "toolName": "bash", "executed": false});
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
                "sessionID": "ses_1", "part": {"type": "tool", "tool": "grep", "callID": "c",
                "state": {"status": "completed", "input": {"pattern": "fn main"}}}})
            ),
            expect("Search", "fn main")
        );
        assert_eq!(
            named(
                AgentProvider::Pi,
                json!({"type": "tool_execution_end", "toolCallId": "c",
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
            json!({"type": "message.part.updated", "part": {"type": "tool", "tool": "bash", "callID": "c",
                   "state": {"status": "error", "input": {"command": "false"}}}})
        ));
        assert!(failed(
            AgentProvider::Pi,
            json!({"type": "tool_execution_end", "toolCallId": "c", "toolName": "bash",
                   "input": {"command": "false"}, "isError": true})
        ));
        let ok = step(
            AgentProvider::Pi,
            json!({"type": "tool_execution_end", "toolCallId": "c", "toolName": "bash", "input": {}, "isError": false}),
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
