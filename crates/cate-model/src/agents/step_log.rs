//! The steps of one terminal's agent, and of the agents it started, from what
//! is said about their tool calls. A call is a step from its start to its
//! end; one that goes on in the background is running until that ends; one
//! the turn left behind was stopped. What a CLI reports twice, or late,
//! changes nothing.

use super::{
    AgentStep, AgentStepState, AgentToolPhase, AgentToolUse, MAX_STEP_ID_BYTES,
    MAX_SUBAGENT_DOING_CHARS,
    steps::{clipped_end, step_words},
};
use serde_json::Value;
use std::collections::VecDeque;

/// Steps kept of one agent, and of all the agents it started together.
const MAX_STEPS: usize = 256;
const MAX_SUBAGENT_STEPS: usize = 1024;

#[derive(Debug, Default)]
pub struct AgentStepLog {
    /// Oldest first; the panel's own agent is `subagent: None`.
    entries: VecDeque<Entry>,
}

#[derive(Debug)]
struct Entry {
    subagent: Option<String>,
    task: Option<String>,
    name: String,
    input: Value,
    result: Value,
    cwd: Option<String>,
    step: AgentStep,
}

impl Entry {
    fn running(&self) -> bool {
        self.step.state == AgentStepState::Running
    }

    fn end(&mut self, state: AgentStepState, at: &str) {
        self.step.state = state;
        self.step.ended_at.get_or_insert_with(|| at.to_owned());
    }
}

/// A call id a step can carry.
fn id(call: &str) -> String {
    let mut end = call.len().min(MAX_STEP_ID_BYTES);
    while !call.is_char_boundary(end) {
        end -= 1;
    }
    call[..end].to_owned()
}

impl AgentStepLog {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Takes what was said of a call at `at`, naming paths as they are inside
    /// `checkouts`; true when a step changed.
    pub fn apply(&mut self, used: AgentToolUse, at: &str, checkouts: &[&str]) -> bool {
        let call = used.call_id.as_deref().map(id);
        let found = self.entries.iter().rposition(|entry| match &call {
            Some(call) => entry.subagent == used.subagent && entry.step.id == *call,
            None => entry.running() && used.task.is_some() && entry.task == used.task,
        });
        let start = used.phase == AgentToolPhase::Start;
        // An id again: some providers count their calls from the start each
        // turn.
        let found = found.filter(|at| !start || self.entries[*at].running());
        if let Some(index) = found {
            let entry = &mut self.entries[index];
            if start {
                return false;
            }
            if !entry.running() {
                // Its end again: what this one knows more (how a command
                // exited).
                if used.phase != AgentToolPhase::End {
                    return false;
                }
                let before = entry.step.clone();
                if used.failed {
                    entry.step.edits.clear();
                }
                let output = used.output.as_deref().and_then(clipped_end);
                if let Some(output) = output.filter(|_| entry.step.edits.is_empty()) {
                    entry.step.output = Some(output);
                }
                if used.failed {
                    entry.step.state = AgentStepState::Failed;
                } else if entry.step.state == AgentStepState::Stopped {
                    entry.step.state = AgentStepState::Done;
                }
                return entry.step != before;
            }
        }
        let cwd = used
            .cwd
            .clone()
            .or_else(|| found.and_then(|at| self.entries[at].cwd.clone()));
        let (name, input) = match found {
            Some(index) => {
                let entry = &self.entries[index];
                (
                    used.name.unwrap_or_else(|| entry.name.clone()),
                    match used.input {
                        Value::Null => entry.input.clone(),
                        input => input,
                    },
                )
            }
            None => match used.name {
                Some(name) => (name, used.input),
                None => return false,
            },
        };
        let result = match used.result {
            Value::Null => found.map_or(Value::Null, |at| self.entries[at].result.clone()),
            result => result,
        };
        let roots: Vec<&str> = cwd
            .as_deref()
            .into_iter()
            .chain(checkouts.iter().copied())
            .collect();
        let words = step_words(&name, &input, &result, &roots);
        let before = found.map(|at| &self.entries[at].step);
        let Some(step_id) = call.or_else(|| before.map(|step| step.id.clone())) else {
            return false;
        };
        let mut step = AgentStep {
            id: step_id,
            state: AgentStepState::Running,
            background: used.phase == AgentToolPhase::Background
                || before.is_some_and(|step| step.background),
            tool: words.tool,
            subject: words.subject,
            description: words.description,
            detail: words.detail,
            output: None,
            edits: words.edits,
            file: words.file,
            at: before.map_or_else(|| at.to_owned(), |step| step.at.clone()),
            ended_at: None,
        };
        if used.phase == AgentToolPhase::End {
            step.state = match used.failed {
                true => AgentStepState::Failed,
                false => AgentStepState::Done,
            };
            step.ended_at = Some(at.to_owned());
            // One that failed changed nothing; of one that was made, its lines
            // say all.
            if used.failed {
                step.edits.clear();
            }
            if step.edits.is_empty() {
                step.output = used.output.as_deref().and_then(clipped_end);
            }
        }
        // Nothing reads them once it ended, and they may hold whole files.
        let (input, result) = match step.state {
            AgentStepState::Running => (input, result),
            _ => (Value::Null, Value::Null),
        };
        let entry = Entry {
            // Said of its task alone, the call stays whose it was.
            subagent: used
                .subagent
                .or_else(|| found.and_then(|at| self.entries[at].subagent.clone())),
            task: used
                .task
                .or_else(|| found.and_then(|at| self.entries[at].task.clone())),
            name,
            input,
            result,
            cwd,
            step,
        };
        match found {
            Some(index) => self.entries[index] = entry,
            None => self.push(entry),
        }
        true
    }

    fn push(&mut self, entry: Entry) {
        let own = entry.subagent.is_none();
        let limit = if own { MAX_STEPS } else { MAX_SUBAGENT_STEPS };
        let kind = |entry: &Entry| entry.subagent.is_none() == own;
        if self.entries.iter().filter(|entry| kind(entry)).count() == limit
            && let Some(oldest) = self.entries.iter().position(kind)
        {
            self.entries.remove(oldest);
        }
        self.entries.push_back(entry);
    }

    fn stop_where(&mut self, at: &str, stops: impl Fn(&Entry) -> bool) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            if entry.running() && stops(entry) {
                entry.end(AgentStepState::Stopped, at);
                changed = true;
            }
        }
        changed
    }

    /// Of the panel's own agent only `running` calls still run, each with
    /// whether it does so in the background.
    pub fn settle(&mut self, running: &[(String, bool)], at: &str) -> bool {
        let found = |entry: &Entry| {
            running
                .iter()
                .find(|(call, _)| id(call) == entry.step.id)
                .map(|(_, background)| *background)
        };
        let mut changed = self.stop_where(at, |entry| {
            entry.subagent.is_none() && found(entry).is_none()
        });
        for entry in &mut self.entries {
            if entry.subagent.is_none()
                && entry.running()
                && !entry.step.background
                && found(entry) == Some(true)
            {
                entry.step.background = true;
                changed = true;
            }
        }
        changed
    }

    /// An agent it started ended, and what that one had running.
    pub fn settle_subagent(&mut self, subagent: &str, at: &str) -> bool {
        self.stop_where(at, |entry| entry.subagent.as_deref() == Some(subagent))
    }

    /// The steps of the panel's agent, or of `subagent`, oldest first, whose
    /// details, outputs and edits take at most `bytes`: older ones lose
    /// theirs.
    pub fn steps(&self, subagent: Option<&str>, bytes: usize) -> Vec<AgentStep> {
        let mut steps: Vec<AgentStep> = self
            .entries
            .iter()
            .rev()
            .filter(|entry| entry.subagent.as_deref() == subagent)
            .take(MAX_STEPS)
            .map(|entry| entry.step.clone())
            .collect();
        let mut left = bytes;
        for step in &mut steps {
            let edits = step.edits.iter().map(|edit| &edit.diff);
            let size = [&step.detail, &step.output]
                .into_iter()
                .flatten()
                .chain(edits)
                .map(String::len)
                .sum();
            match left.checked_sub(size) {
                Some(rest) => left = rest,
                None => {
                    left = 0;
                    step.detail = None;
                    step.output = None;
                    for edit in &mut step.edits {
                        edit.cut |= !edit.diff.is_empty();
                        edit.diff.clear();
                    }
                }
            }
        }
        steps.reverse();
        steps
    }

    /// Whether a step of any agent shows the file.
    pub fn shows_file(&self, file: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.step.file.as_deref() == Some(file))
    }

    /// The call `subagent` runs: its tool and what it works on.
    pub fn running_call(&self, subagent: &str) -> Option<(String, Option<String>)> {
        let step = &self
            .entries
            .iter()
            .rev()
            .find(|entry| {
                entry.subagent.as_deref() == Some(subagent)
                    && entry.running()
                    && !entry.step.background
            })?
            .step;
        Some((step.tool.clone(), step.subject.clone()))
    }

    /// The same on one line.
    pub fn doing(&self, subagent: &str) -> Option<String> {
        let (tool, subject) = self.running_call(subagent)?;
        let line = match subject {
            Some(subject) => format!("{tool} · {subject}"),
            None => tool,
        };
        Some(line.chars().take(MAX_SUBAGENT_DOING_CHARS).collect())
    }
}
