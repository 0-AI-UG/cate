//! What an agent asks to be allowed, for a client that lets the person answer
//! it there, the same for every CLI. Each adapter names where its payload says
//! it (`hooks`); a question with other answers than yes and no has none, and is
//! answered in the terminal.

use super::steps::{tool_name, tool_request};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most of what is asked, detail included. What is longer is answered in the terminal:
/// nothing is allowed that was not shown whole.
pub const MAX_ASK_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentAskContent {
    /// The whole command, or the tool and what it works on.
    pub request: String,
    /// The input of a tool Cate knows nothing about, or what else was said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// An open one: an answer names its `id`, so it never goes to a later one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentAsk {
    pub id: u64,
    pub content: AgentAskContent,
}

/// A denial also stops the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentAnswer {
    Allow,
    Deny,
}

impl AgentAskContent {
    pub fn valid(&self) -> bool {
        let detail = self.detail.as_ref().map_or(0, String::len);
        !self.request.trim().is_empty() && self.request.len() + detail <= MAX_ASK_BYTES
    }
}

/// Where a hook's payload says what is asked, read once it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAskSource<'a> {
    /// The call that needs a permission: its tool and input.
    Permission(&'a str, &'a Value),
    /// A prompt of Pi's: how an extension asked, and the calls that run.
    Prompt { prompt: &'a Value, calls: &'a Value },
}

impl AgentAskSource<'_> {
    pub(super) fn content(self) -> Option<AgentAskContent> {
        match self {
            Self::Permission(name, input) => permission_ask(name, input),
            Self::Prompt { prompt, calls } => prompt_ask(prompt, last_call(calls)),
        }
        .filter(AgentAskContent::valid)
    }

    /// The CLI's id of the call that asks, when the source knows.
    pub(super) fn call(self) -> Option<String> {
        match self {
            Self::Prompt { calls, .. } => words(&last_call(calls)?["id"]).map(str::to_owned),
            Self::Permission(..) => None,
        }
    }
}

/// The running call a prompt of Pi's is about: the one that started last.
fn last_call(calls: &Value) -> Option<&Value> {
    calls.as_array()?.last()
}

fn words(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// What a tool call asks to be allowed.
fn permission_ask(name: &str, input: &Value) -> Option<AgentAskContent> {
    let request = tool_request(name, input)?;
    let unknown = !name.trim().is_empty()
        && tool_name(name) == name.trim()
        && input["command"].as_str().map(str::trim) != Some(request.as_str())
        && input.as_object().is_some_and(|fields| !fields.is_empty());
    let detail = unknown.then(|| serde_json::to_string_pretty(input).unwrap_or_default());
    Some(AgentAskContent { request, detail })
}

/// What a prompt of Pi's asks, `call` being the tool call it interrupts. Only a
/// yes or no: its command is shown whole unless the prompt's own words have it.
fn prompt_ask(prompt: &Value, call: Option<&Value>) -> Option<AgentAskContent> {
    let begins = |option: &Value, with: &[&str]| {
        let said = option.as_str().unwrap_or_default().to_ascii_lowercase();
        with.iter().any(|word| {
            said.strip_prefix(word)
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        })
    };
    let yes_or_no = prompt["options"].as_array().is_some_and(|options| {
        matches!(options.as_slice(), [yes, no]
            if begins(yes, &["yes", "allow"]) && begins(no, &["no", "deny", "block", "cancel"]))
    });
    if prompt["kind"] != "confirm" && !yes_or_no {
        return None;
    }
    let said = [&prompt["title"], &prompt["message"]]
        .into_iter()
        .filter_map(words)
        .collect::<Vec<_>>()
        .join("\n");
    let about = call
        .and_then(|call| permission_ask(words(&call["name"]).unwrap_or_default(), &call["input"]));
    let Some(AgentAskContent { request, detail }) = about else {
        return (!said.is_empty()).then_some(AgentAskContent {
            request: said,
            detail: None,
        });
    };
    let detail = if said.is_empty() || said.contains(&request) {
        detail
    } else {
        Some(match detail {
            Some(detail) => format!("{said}\n{detail}"),
            None => said,
        })
    };
    Some(AgentAskContent { request, detail })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn content(source: AgentAskSource<'_>) -> Value {
        serde_json::to_value(source.content()).unwrap()
    }

    #[test]
    fn a_permission_shows_the_whole_command_or_is_not_offered() {
        let command = format!("echo {}&& rm -rf build", "long ".repeat(200));
        let input = json!({ "command": command });
        assert_eq!(
            content(AgentAskSource::Permission("Bash", &input)),
            json!({ "request": command })
        );
        let long = "x".repeat(MAX_ASK_BYTES + 1);
        for (tool, input) in [
            ("Bash", json!({ "command": long })),
            ("mcp__mail__send", json!({ "text": long })),
        ] {
            assert_eq!(
                content(AgentAskSource::Permission(tool, &input)),
                Value::Null
            );
        }
        let input = json!({"to": "a"});
        let unknown = content(AgentAskSource::Permission("mcp__mail__send", &input));
        assert!(
            unknown["detail"]
                .as_str()
                .unwrap()
                .contains("\"to\": \"a\"")
        );
    }

    #[test]
    fn only_a_yes_or_no_of_pi_is_answered_and_it_is_about_the_call_it_interrupts() {
        let calls = json!([{"id": "c", "name": "bash", "input": {"command": "rm -rf build"}}]);
        let none = json!([]);
        let ask = |prompt: Value, calls: &Value| {
            content(AgentAskSource::Prompt {
                prompt: &prompt,
                calls,
            })
        };
        assert_eq!(
            ask(json!({"kind": "confirm", "title": "Dangerous!"}), &calls),
            json!({"request": "rm -rf build", "detail": "Dangerous!"})
        );
        assert_eq!(
            ask(
                json!({"kind": "select", "title": "Run rm -rf build?", "options": ["Yes", "No"]}),
                &calls
            ),
            json!({"request": "rm -rf build"})
        );
        for other in [
            json!({"kind": "select", "title": "Which?", "options": ["No", "Yes"]}),
            json!({"kind": "select", "title": "Which?", "options": ["Red", "Blue"]}),
            json!({"kind": "select", "title": "Which?", "options": ["Yes", "No", "Always"]}),
            json!({"kind": "custom"}),
        ] {
            assert_eq!(ask(other, &calls), Value::Null);
        }
        assert_eq!(ask(json!({"kind": "confirm"}), &none), Value::Null);
    }
}
