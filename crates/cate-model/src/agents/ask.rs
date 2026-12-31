//! What an agent asks the person, for a client that lets them answer it there,
//! the same for every CLI: to allow a tool call, to approve a plan, or its
//! questions. Each adapter reads its own payload into it (`hooks`), and Cate's
//! code inside the CLI puts the answer in the CLI's terms. What only the
//! terminal can answer has none.

use super::steps::{tool_name, tool_request};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most of what is asked, and of an answer. What is longer is answered in
/// the terminal: nothing is allowed that was not shown whole.
pub const MAX_ASK_BYTES: usize = 32 * 1024;
pub const MAX_ASK_ID_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentAskContent {
    /// To run a tool call.
    Permission {
        /// The whole command, or the tool and what it works on.
        request: String,
        /// The input of a tool Cate knows nothing about, or what else was said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// All that is allowed from now on by allowing it always; none when
        /// the CLI offers no such thing, or Cate cannot say what it covers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always: Option<String>,
    },
    /// To start on a plan, which is Markdown.
    Plan {
        plan: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always: Option<String>,
    },
    Questions {
        questions: Vec<AgentQuestion>,
        /// What it is about, when the questions do not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// The agent works on meanwhile, and they stay open after its turn.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        standing: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentQuestion {
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// None when it is answered in the person's own words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<AgentQuestionOption>,
    /// Several options may be picked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple: bool,
    /// The person's own words are an answer too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentQuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// An open one: an answer names its `id`, so it never goes to a later one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentAsk {
    pub id: String,
    pub content: AgentAskContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentAnswer {
    /// A permission or a plan.
    Allow {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        always: bool,
    },
    /// A permission. Also stops the turn.
    Deny,
    /// A plan: what to change about it. The agent goes on planning.
    Revise { text: String },
    /// The options picked and own words, for each question in turn.
    Answers { answers: Vec<Vec<String>> },
}

impl AgentAnswer {
    pub fn valid(&self) -> bool {
        match self {
            Self::Allow { .. } | Self::Deny => true,
            Self::Revise { text } => !text.trim().is_empty() && text.len() <= MAX_ASK_BYTES,
            Self::Answers { answers } => {
                answers.iter().flatten().map(String::len).sum::<usize>() <= MAX_ASK_BYTES
            }
        }
    }
}

impl AgentAsk {
    pub fn valid(&self) -> bool {
        !self.id.is_empty() && self.id.len() <= MAX_ASK_ID_BYTES && self.content.valid()
    }
}

impl AgentAskContent {
    /// Whether the agent works on without waiting for the answer.
    pub fn standing(&self) -> bool {
        matches!(self, Self::Questions { standing: true, .. })
    }

    /// Whether words typed in one field answer it: one question that takes the
    /// person's own.
    pub fn takes_reply(&self) -> bool {
        matches!(self, Self::Questions { questions, .. }
            if questions.len() == 1 && questions[0].own)
    }

    pub fn valid(&self) -> bool {
        let size = |text: &Option<String>| text.as_ref().map_or(0, String::len);
        let (said, bytes) = match self {
            Self::Permission {
                request,
                detail,
                always,
            } => (
                !request.trim().is_empty(),
                request.len() + size(detail) + size(always),
            ),
            Self::Plan { plan, always } => (!plan.trim().is_empty(), plan.len() + size(always)),
            Self::Questions {
                questions, detail, ..
            } => (
                !questions.is_empty()
                    && questions.iter().all(|asked| {
                        !asked.question.trim().is_empty()
                            && (asked.own || !asked.options.is_empty())
                            && asked.options.iter().all(|option| !option.label.is_empty())
                    }),
                size(detail)
                    + questions
                        .iter()
                        .map(|asked| {
                            let options = asked.options.iter();
                            asked.question.len()
                                + size(&asked.header)
                                + options
                                    .map(|option| option.label.len() + size(&option.description))
                                    .sum::<usize>()
                        })
                        .sum::<usize>(),
            ),
        };
        said && bytes <= MAX_ASK_BYTES
    }

    /// What allowing it always covers.
    pub fn always(&self) -> Option<&str> {
        match self {
            Self::Permission { always, .. } | Self::Plan { always, .. } => always.as_deref(),
            Self::Questions { .. } => None,
        }
    }

    /// Whether `answer`, as a client sent it, is one to this.
    pub fn answered_by(&self, answer: &AgentAnswer) -> bool {
        answer.valid()
            && match (self, answer) {
                (Self::Permission { .. } | Self::Plan { .. }, AgentAnswer::Allow { always }) => {
                    !always || self.always().is_some()
                }
                (Self::Permission { .. }, AgentAnswer::Deny)
                | (Self::Plan { .. }, AgentAnswer::Revise { .. }) => true,
                (Self::Questions { questions, .. }, AgentAnswer::Answers { answers }) => {
                    answers.len() == questions.len()
                        && questions.iter().zip(answers).all(|(asked, given)| {
                            !given.is_empty()
                                && (asked.multiple || given.len() == 1)
                                && given.iter().all(|said| {
                                    let offered =
                                        asked.options.iter().any(|option| option.label == *said);
                                    !said.trim().is_empty() && (asked.own || offered)
                                })
                        })
                }
                _ => false,
            }
    }
}

fn words(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn owned(value: &Value) -> Option<String> {
    words(value).map(str::to_owned)
}

/// What a tool call asks to be allowed.
pub(super) fn permission_ask(
    name: &str,
    input: &Value,
    always: Option<String>,
) -> Option<AgentAskContent> {
    let request = tool_request(name, input)?;
    let unknown = !name.trim().is_empty()
        && tool_name(name) == name.trim()
        && input["command"].as_str().map(str::trim) != Some(request.as_str())
        && input.as_object().is_some_and(|fields| !fields.is_empty());
    let detail = unknown.then(|| serde_json::to_string_pretty(input).unwrap_or_default());
    Some(AgentAskContent::Permission {
        request,
        detail,
        always,
    })
}

pub(super) fn plan_ask(plan: &Value, always: Option<String>) -> Option<AgentAskContent> {
    Some(AgentAskContent::Plan {
        plan: owned(plan)?,
        always,
    })
}

/// What a question tool asks. A CLI that takes no own words says so (`custom`,
/// `isOther`). A secret is typed into the terminal alone.
pub(super) fn questions_ask(input: &Value, standing: bool) -> Option<AgentAskContent> {
    let questions = input["questions"]
        .as_array()?
        .iter()
        .map(|asked| {
            let question = owned(&asked["question"]).filter(|_| asked["isSecret"] != true)?;
            let options: Vec<_> = (asked["options"].as_array().into_iter().flatten())
                .filter_map(|option| {
                    let label = option["label"].as_str().filter(|label| !label.is_empty())?;
                    Some(AgentQuestionOption {
                        label: label.to_owned(),
                        description: owned(&option["description"]),
                    })
                })
                .collect();
            Some(AgentQuestion {
                header: owned(&asked["header"]).filter(|header| *header != question),
                question,
                multiple: asked["multiSelect"] == true || asked["multiple"] == true,
                own: options.is_empty() || (asked["custom"] != false && asked["isOther"] != false),
                options,
            })
        })
        .collect::<Option<Vec<_>>>()
        .filter(|questions| !questions.is_empty())?;
    Some(AgentAskContent::Questions {
        questions,
        detail: None,
        standing,
    })
}

/// Whether `option` begins with one of `with`, as a word of its own.
fn begins(option: &Value, with: &[&str]) -> bool {
    let said = option.as_str().unwrap_or_default().to_ascii_lowercase();
    with.iter().any(|word| {
        said.strip_prefix(word)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    })
}

/// What a prompt of Pi's asks (`prompt`: how an extension asked), `call` being
/// the tool call it interrupts. A yes or no is a permission: its command is
/// shown whole unless the prompt's own words have it.
pub(super) fn prompt_ask(prompt: &Value, call: Option<&Value>) -> Option<AgentAskContent> {
    let about = call
        .and_then(|call| {
            permission_ask(
                words(&call["name"]).unwrap_or_default(),
                &call["input"],
                None,
            )
        })
        .and_then(|about| match about {
            AgentAskContent::Permission {
                request, detail, ..
            } => Some((request, detail)),
            _ => None,
        });
    let yes_or_no = prompt["options"].as_array().is_some_and(|options| {
        matches!(options.as_slice(), [yes, no]
            if begins(yes, &["yes", "allow"]) && begins(no, &["no", "deny", "block", "cancel"]))
    });
    if prompt["kind"] == "confirm" || yes_or_no {
        let said = [&prompt["title"], &prompt["message"]]
            .into_iter()
            .filter_map(words)
            .collect::<Vec<_>>()
            .join("\n");
        let Some((request, detail)) = about else {
            return (!said.is_empty()).then_some(AgentAskContent::Permission {
                request: said,
                detail: None,
                always: None,
            });
        };
        let detail = match detail {
            detail if said.is_empty() || said.contains(&request) => detail,
            Some(detail) => Some(format!("{said}\n{detail}")),
            None => Some(said),
        };
        return Some(AgentAskContent::Permission {
            request,
            detail,
            always: None,
        });
    }
    let question = owned(&prompt["title"])?;
    let options: Vec<_> = (prompt["options"].as_array().into_iter().flatten())
        .filter_map(|option| option.as_str().filter(|option| !option.is_empty()))
        .map(|label| AgentQuestionOption {
            label: label.to_owned(),
            description: None,
        })
        .collect();
    let own = prompt["kind"] == "input";
    if !own && (prompt["kind"] != "select" || options.is_empty()) {
        return None;
    }
    Some(AgentAskContent::Questions {
        detail: about
            .map(|(request, _)| request)
            .filter(|request| !question.contains(request)),
        questions: vec![AgentQuestion {
            question,
            header: None,
            options,
            multiple: false,
            own,
        }],
        standing: false,
    })
}

/// What a rule of a tool covers, `pattern` with a `*` at its end being a start.
pub(super) fn covers(tool: &str, pattern: Option<&str>) -> String {
    let pattern = pattern.unwrap_or_default();
    let start = pattern.strip_suffix('*').map(|start| {
        start
            .strip_suffix(':')
            .or_else(|| start.strip_suffix(' '))
            .unwrap_or(start)
    });
    let tool = tool_name(tool);
    match start {
        _ if pattern.is_empty() || start == Some("") => format!("Every use of {tool}"),
        _ if tool != "Bash" => format!("{tool} {pattern}"),
        None => format!("The command {pattern}"),
        Some(start) => format!("Commands that start with {start}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shown(content: Option<AgentAskContent>) -> Value {
        serde_json::to_value(content.filter(AgentAskContent::valid)).unwrap()
    }

    #[test]
    fn a_permission_shows_the_whole_command_or_is_not_offered() {
        let command = format!("echo {}&& rm -rf build", "long ".repeat(200));
        let input = json!({ "command": command });
        assert_eq!(
            shown(permission_ask("Bash", &input, None)),
            json!({"kind": "permission", "request": command})
        );
        let long = "x".repeat(MAX_ASK_BYTES + 1);
        for (tool, input) in [
            ("Bash", json!({ "command": long })),
            ("mcp__mail__send", json!({ "text": long })),
        ] {
            assert_eq!(shown(permission_ask(tool, &input, None)), Value::Null);
        }
        let unknown = shown(permission_ask("mcp__mail__send", &json!({"to": "a"}), None));
        let detail = unknown["detail"].as_str().unwrap();
        assert!(detail.contains("\"to\": \"a\""));
    }

    #[test]
    fn a_prompt_of_pi_is_a_permission_or_a_question_about_the_call_it_interrupts() {
        let call = json!({"id": "c", "name": "bash", "input": {"command": "rm -rf build"}});
        for (prompt, expected) in [
            (
                json!({"kind": "confirm", "title": "Dangerous!"}),
                json!({"kind": "permission", "request": "rm -rf build", "detail": "Dangerous!"}),
            ),
            (
                json!({"kind": "select", "title": "Run rm -rf build?", "options": ["Yes", "No"]}),
                json!({"kind": "permission", "request": "rm -rf build"}),
            ),
            (
                json!({"kind": "select", "title": "Which?", "options": ["Red", "Blue"]}),
                json!({"kind": "questions", "detail": "rm -rf build", "questions": [
                    {"question": "Which?", "options": [{"label": "Red"}, {"label": "Blue"}]}]}),
            ),
            (
                json!({"kind": "input", "title": "Name?"}),
                json!({"kind": "questions", "detail": "rm -rf build", "questions": [
                    {"question": "Name?", "own": true}]}),
            ),
            (json!({"kind": "custom", "title": "Which?"}), Value::Null),
        ] {
            assert_eq!(shown(prompt_ask(&prompt, Some(&call))), expected);
        }
        assert_eq!(
            shown(prompt_ask(&json!({"kind": "confirm"}), None)),
            Value::Null
        );
    }

    #[test]
    fn an_answer_fits_only_what_was_asked() {
        let answers = |given: &[&[&str]]| AgentAnswer::Answers {
            answers: (given.iter())
                .map(|one| one.iter().map(|said| (*said).to_owned()).collect())
                .collect(),
        };
        let ask = questions_ask(
            &json!({"questions": [
                {"question": "Which?", "custom": false, "options": [{"label": "A"}, {"label": "B"}]},
                {"question": "What?", "multiSelect": true, "options": [{"label": "C"}, {"label": "D"}]},
            ]}),
            false,
        )
        .unwrap();
        assert!(ask.answered_by(&answers(&[&["A"], &["C", "my own"]])));
        for wrong in [
            answers(&[&["A"]]),
            answers(&[&["A", "B"], &["C"]]),
            answers(&[&["own"], &["C"]]),
            answers(&[&["A"], &[" "]]),
            answers(&[&["A"], &[]]),
            AgentAnswer::Allow { always: false },
            AgentAnswer::Deny,
        ] {
            assert!(!ask.answered_by(&wrong), "{wrong:?}");
        }
        let run = permission_ask("Bash", &json!({"command": "ls"}), None).unwrap();
        assert!(run.answered_by(&AgentAnswer::Deny));
        assert!(run.answered_by(&AgentAnswer::Allow { always: false }));
        assert!(!run.answered_by(&AgentAnswer::Allow { always: true }));
        let plan = plan_ask(&json!("# Do it"), Some("Edits".into())).unwrap();
        assert!(plan.answered_by(&AgentAnswer::Allow { always: true }));
        assert!(!plan.answered_by(&AgentAnswer::Deny));
        assert!(!plan.answered_by(&AgentAnswer::Revise { text: " ".into() }));
        let secret = json!({"questions": [{"question": "Token?", "isSecret": true}]});
        assert_eq!(questions_ask(&secret, false), None);
    }

    #[test]
    fn a_rule_says_what_it_covers() {
        for (tool, pattern, expected) in [
            (
                "bash",
                Some("git push:*"),
                "Commands that start with git push",
            ),
            ("bash", Some("git *"), "Commands that start with git"),
            ("bash", Some("git status"), "The command git status"),
            ("bash", Some("*"), "Every use of Bash"),
            ("edit", Some("src/**"), "Edit src/**"),
            ("webfetch", None, "Every use of Web"),
        ] {
            assert_eq!(covers(tool, pattern), expected);
        }
    }
}
