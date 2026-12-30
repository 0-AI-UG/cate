//! Between what Codex says and how Cate is told: a tool call as Codex's own
//! hooks word it, and Cate's answers in Codex's words.
use serde_json::{Map, Value, json};

pub const REPLY: &str = "<send_user_message_question_reply>";
const REPLY_END: &str = "</send_user_message_question_reply>";

/// Sets a field, or leaves it out when there is nothing to say.
pub fn put(map: &mut Map<String, Value>, name: &str, value: Option<Value>) {
    if let Some(value) = value {
        map.insert(name.into(), value);
    }
}

/// The value unless it is absent or null.
pub fn given(value: &Value) -> Option<&Value> {
    Some(value).filter(|value| !value.is_null())
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// The command itself, which the server gives in one word of its shell's.
pub fn ran(command: &Value) -> String {
    let command = command.as_str().unwrap_or_default();
    let Some(wrapped) = command.split_once(' ').and_then(|(shell, rest)| {
        let known = ["/zsh", "/bash", "/sh"]
            .iter()
            .any(|name| shell.ends_with(name));
        let rest = rest
            .strip_prefix("-lc ")
            .or_else(|| rest.strip_prefix("-c "))?;
        (known && !shell.contains(char::is_whitespace) && !rest.is_empty()).then_some(rest)
    }) else {
        return command.into();
    };
    let word = shell_word(wrapped);
    if word.is_empty() {
        wrapped.into()
    } else {
        word
    }
}

/// The quoted and escaped parts of the first word.
fn shell_word(text: &str) -> String {
    let mut word = String::new();
    let mut at = 0;
    while let Some(next) = text[at..].chars().next() {
        let rest = &text[at + next.len_utf8()..];
        at += next.len_utf8();
        match next {
            '\'' => {
                if let Some(end) = rest.find('\'') {
                    word.push_str(&rest[..end]);
                    at += end + 1;
                }
            }
            '"' => {
                if let Some(end) = closing_quote(rest) {
                    unescape(&rest[..end], &mut word);
                    at += end + 1;
                }
            }
            '\\' => {
                if let Some(escaped) = rest.chars().next() {
                    word.push(escaped);
                    at += escaped.len_utf8();
                }
            }
            next if next.is_whitespace() => break,
            _ => {}
        }
    }
    word
}

fn closing_quote(text: &str) -> Option<usize> {
    let mut escaped = false;
    text.char_indices().find_map(|(at, next)| {
        if escaped {
            escaped = false;
        } else if next == '\\' {
            escaped = true;
        } else if next == '"' {
            return Some(at);
        }
        None
    })
}

fn unescape(quoted: &str, into: &mut String) {
    let mut chars = quoted.chars().peekable();
    while let Some(next) = chars.next() {
        match chars.peek() {
            Some(&escaped @ ('"' | '\\' | '$' | '`')) if next == '\\' => {
                into.push(escaped);
                chars.next();
            }
            _ => into.push(next),
        }
    }
}

/// A tool call as Codex's own hooks word it.
pub struct Tool {
    pub name: String,
    pub input: Option<Value>,
    pub output: Option<Value>,
    pub failed: bool,
}

pub fn tool(item: &Value) -> Option<Tool> {
    let field = |name: &str| item.get(name).cloned();
    let text = |name: &str| item[name].as_str().unwrap_or_default();
    let refused = matches!(text("status"), "failed" | "declined");
    let call = |name: &str, input, output, failed| {
        Some(Tool {
            name: name.into(),
            input,
            output,
            failed,
        })
    };
    let object = |name: &str, value: Option<Value>| {
        let mut map = Map::new();
        put(&mut map, name, value);
        Some(Value::Object(map))
    };
    let nothing = Some(json!(""));
    match text("type") {
        "commandExecution" => call(
            "Bash",
            Some(json!({"command": ran(&item["command"])})),
            given(&item["aggregatedOutput"]).cloned().or(nothing),
            refused || truthy(&item["exitCode"]),
        ),
        "fileChange" => call(
            "apply_patch",
            object("changes", field("changes")),
            nothing,
            refused,
        ),
        "mcpToolCall" => call(
            &format!("mcp__{}__{}", text("server"), text("tool")),
            field("arguments"),
            given(&item["result"]).cloned().or_else(|| field("error")),
            text("status") == "failed",
        ),
        "dynamicToolCall" => call(
            text("tool"),
            field("arguments"),
            field("contentItems"),
            item["success"] == false,
        ),
        "subAgentActivity" if text("kind") == "started" => call(
            "spawn_agent",
            Some(json!({"description": text("agentPath").rsplit('/').next()})),
            nothing,
            false,
        ),
        "webSearch" => call(
            "web_search",
            object("query", field("query")),
            nothing,
            false,
        ),
        _ => None,
    }
}

/// Codex's decision for Cate's answer about a command or a file change.
pub fn decision(answer: &Value, rule: Option<&Value>) -> Value {
    if answer["kind"] != "allow" {
        json!("cancel")
    } else if !truthy(&answer["always"]) {
        json!("accept")
    } else if let Some(rule) = rule {
        json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": rule}})
    } else {
        json!("acceptForSession")
    }
}

/// Cate's answers to Codex's questions, as the terminal gives them: the
/// person's own words are a note.
pub fn answers(answer: &Value, questions: &[Value]) -> Value {
    let mut by_id = Map::new();
    for (index, question) in questions.iter().enumerate() {
        let worded: Vec<String> = chosen(answer, index)
            .into_iter()
            .map(|text| {
                let offered = question["options"].as_array();
                if offered.is_some_and(|all| all.iter().any(|one| one["label"] == text)) {
                    text.into()
                } else {
                    format!("user_note: {text}")
                }
            })
            .collect();
        let id = question["id"].as_str().unwrap_or_default();
        by_id.insert(id.into(), json!({"answers": worded}));
    }
    json!({"answers": by_id})
}

fn chosen(answer: &Value, index: usize) -> Vec<&str> {
    answer["answers"][index]
        .as_array()
        .map(|all| all.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// The message by which the terminal answers questions asked beside a turn,
/// written as it writes it.
pub fn reply(answer: &Value, questions: &[Value]) -> String {
    let each: Vec<String> = questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            format!(
                "{{\"answer\":{},\"question\":{},\"questionItemId\":{}}}",
                Value::from(chosen(answer, index).join(", ")),
                question["title"],
                question["id"],
            )
        })
        .collect();
    format!("{REPLY}\n[{}]\n{REPLY_END}", each.join(","))
}

/// The questions such a message answers; none when it is no such message.
pub fn replied(text: &str) -> Option<Vec<String>> {
    let rest = text.strip_prefix(REPLY)?;
    let body = &rest[..rest.rfind(REPLY_END)?];
    let all: Vec<Value> = serde_json::from_str(body).ok()?;
    Some(
        all.iter()
            .filter_map(|one| one["questionItemId"].as_str().map(str::to_owned))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_taken_out_of_its_shells_word() {
        for (wrapped, command) in [
            (r#"/bin/zsh -lc 'echo "it'"'"'s"'"#, r#"echo "it's""#),
            ("/bin/zsh -lc ls", "ls"),
            (r#"/usr/bin/bash -c "echo \"\$a\" \n""#, r#"echo "$a" \n"#),
            (r"/bin/sh -lc a\ b", " "),
            ("/bin/sh -lc 'a b' trailing", "a b"),
            ("/bin/sh -lc 'line\nnext'", "line\nnext"),
            ("rm -rf build", "rm -rf build"),
            ("/bin/fish -lc 'x'", "/bin/fish -lc 'x'"),
        ] {
            assert_eq!(ran(&json!(wrapped)), command, "{wrapped}");
        }
        assert_eq!(ran(&Value::Null), "");
    }

    #[test]
    fn answers_are_given_in_codexs_words() {
        let allow = json!({"kind": "allow"});
        let always = json!({"kind": "allow", "always": true});
        assert_eq!(decision(&allow, None), "accept");
        assert_eq!(decision(&always, None), "acceptForSession");
        assert_eq!(
            decision(&always, Some(&json!(["rm"]))),
            json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["rm"]}})
        );
        assert_eq!(decision(&json!({"kind": "deny"}), None), "cancel");

        let options = json!([{"label": "Red", "description": ""}]);
        let questions = [
            json!({"id": "a", "question": "Which?", "options": options}),
            json!({"id": "b", "question": "Which?", "options": options}),
        ];
        let answer = json!({"kind": "answers", "answers": [["Red"], ["Sky"]]});
        assert_eq!(
            answers(&answer, &questions),
            json!({"answers": {"a": {"answers": ["Red"]}, "b": {"answers": ["user_note: Sky"]}}})
        );
    }

    #[test]
    fn a_reply_to_questions_beside_a_turn_is_written_and_read_as_the_terminal_does() {
        let questions = [json!({"id": "[\"q\",0]", "title": "Name?"})];
        let text = reply(&json!({"answers": [["Sky \"light\""]]}), &questions);
        assert_eq!(
            text,
            "<send_user_message_question_reply>\n[{\"answer\":\"Sky \\\"light\\\"\",\
             \"question\":\"Name?\",\"questionItemId\":\"[\\\"q\\\",0]\"}]\n\
             </send_user_message_question_reply>"
        );
        assert_eq!(replied(&text).unwrap(), ["[\"q\",0]"]);
        assert_eq!(replied("go on"), None);
    }
}
