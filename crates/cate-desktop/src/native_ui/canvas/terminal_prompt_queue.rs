use super::WorkspaceCanvas;
use crate::native_ui::{
    terminal_session::{ConversationAction, PromptQueueAction, TerminalPanes},
    worker::Request,
};
use cate_protocol::{
    agent_rpc::{PromptAction, PromptChange, valid_prompt_files, valid_prompt_text},
    external_api::TerminalResource,
};
use gpui_kit::{
    Context, Entity, PathPromptOptions, Window,
    component::input::{InputEvent, TextareaState},
    prelude::*,
};
use std::path::{Path, PathBuf};

pub(super) struct PromptQueueInput {
    pub(super) target: TerminalResource,
    pub(super) draft: Entity<TextareaState>,
    files: Entity<TextareaState>,
    pub(super) editing: Option<(u64, u64)>,
    enqueue_draft: Option<String>,
    submitted: Option<PromptChange>,
    /// A failed prompt's text, back in the composer once its withdrawal is
    /// accepted.
    restore: Option<String>,
    pub(super) picker_open: bool,
    pub(super) picker_error: Option<&'static str>,
}

impl WorkspaceCanvas {
    /// The composer for an agent terminal's chat; the queue it sends to
    /// opens with the conversation.
    pub(super) fn open_prompt_composer(
        &mut self,
        target: TerminalResource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .prompt_queue_input
            .as_ref()
            .is_some_and(|input| input.target == target)
        {
            return;
        }
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Ask for follow-up changes")
        });
        let files = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 4));
        let submit = target.clone();
        cx.subscribe(&draft, move |view, _, event, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                if let Some(revision) = view.prompt_queue_revision(&submit) {
                    view.submit_prompt_draft(&submit, revision, cx);
                }
            }
            _ => {}
        })
        .detach();
        cx.subscribe(&files, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.prompt_queue_input = Some(PromptQueueInput {
            target,
            draft,
            files,
            editing: None,
            enqueue_draft: None,
            submitted: None,
            restore: None,
            picker_open: false,
            picker_error: None,
        });
    }

    pub(super) fn prompt_queue_revision(&self, target: &TerminalResource) -> Option<u64> {
        self.terminals
            .get(&target.session.panel)?
            .prompt_queue
            .as_ref()
            .filter(|pane| &pane.target == target && pane.error.is_none() && !pane.changing)?
            .queue
            .as_ref()
            .map(|queue| queue.revision)
    }

    pub(super) fn send_prompt_queue(
        &self,
        target: &TerminalResource,
        action: PromptQueueAction,
    ) -> bool {
        self.requests
            .try_send(Request::TerminalPromptQueue {
                folder: self.folder.clone(),
                target: target.clone(),
                action,
            })
            .is_ok()
    }

    /// The composer lives as long as its chat. A chat opened before the
    /// catalog showed the resumed agent follows it into its new terminal.
    pub(super) fn prune_prompt_queue_input(&mut self, next: &TerminalPanes) {
        let Some(input) = self.prompt_queue_input.as_mut() else {
            return;
        };
        let panel = &input.target.session.panel;
        let chat_was_open = self
            .terminals
            .get(panel)
            .is_some_and(|pane| pane.conversation.is_some());
        let next = next
            .get(panel)
            .map(|pane| (pane.resource(), pane.conversation.is_some()));
        match prompt_input_fate(&input.target, chat_was_open, next) {
            InputFate::Keep => {}
            InputFate::Drop => self.prompt_queue_input = None,
            InputFate::Follow(target) => {
                input.target = target.clone();
                input.submitted = None;
                input.restore = None;
                let _ = self.requests.try_send(Request::TerminalConversation {
                    folder: self.folder.clone(),
                    target,
                    action: ConversationAction::Open,
                });
            }
        }
    }

    pub(super) fn apply_prompt_queue_receipt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.prompt_queue_input.as_mut() else {
            return;
        };
        let Some(pane) = self
            .terminals
            .get(&input.target.session.panel)
            .and_then(|terminal| terminal.prompt_queue.as_ref())
            .filter(|pane| pane.target == input.target)
        else {
            return;
        };
        let Some(submitted) = input.submitted.as_ref() else {
            return;
        };
        if pane.accepted.as_ref() == Some(submitted) {
            let text = match &submitted.action {
                PromptAction::EnqueueWithFiles { text, files } => {
                    if input.file_paths(cx) == *files {
                        input.files.update(cx, |draft, cx| {
                            draft.set_value(String::new(), window, cx);
                        });
                    }
                    text
                }
                PromptAction::Enqueue { text } | PromptAction::Edit { text, .. } => text,
                PromptAction::Withdraw { .. } => {
                    if let Some(text) = input.restore.take() {
                        let draft = input.draft.read(cx).value().to_string();
                        input.set_draft(restored_draft(text, &draft), window, cx);
                    }
                    input.submitted = None;
                    return;
                }
            };
            if input.draft.read(cx).value().as_ref() == text.as_str() {
                input.reset_edit(window, cx);
            }
            input.submitted = None;
        } else if !pane.changing
            && (pane.error.is_some()
                || pane
                    .queue
                    .as_ref()
                    .is_some_and(|queue| queue.revision != submitted.expected_revision))
        {
            input.submitted = None;
            input.restore = None;
        }
    }

    /// Legacy `FailedBubble` Edit: take the prompt back from the runtime and
    /// put its text in the composer.
    pub(super) fn edit_failed_prompt(
        &mut self,
        target: &TerminalResource,
        revision: u64,
        id: u64,
        text: String,
    ) {
        let action = PromptAction::Withdraw { id };
        if !self.send_prompt_queue(
            target,
            PromptQueueAction::Change {
                revision,
                action: action.clone(),
            },
        ) {
            return;
        }
        if let Some(input) = self
            .prompt_queue_input
            .as_mut()
            .filter(|input| &input.target == target && input.editing.is_none())
        {
            input.restore = Some(text);
            input.submitted = Some(PromptChange {
                session: target.session.clone(),
                expected_revision: revision,
                action,
            });
        }
    }

    pub(super) fn submit_prompt_draft(
        &mut self,
        target: &TerminalResource,
        revision: u64,
        cx: &Context<Self>,
    ) {
        let supports_files = self.supports_prompt_files(target);
        let Some(input) = self
            .prompt_queue_input
            .as_mut()
            .filter(|input| &input.target == target)
        else {
            return;
        };
        let text = input.draft.read(cx).value().to_string();
        if !valid_prompt_text(&text) {
            return;
        }
        let action = match input.editing {
            Some((id, expected)) if expected == revision => PromptAction::Edit { id, text },
            Some(_) => return,
            None if supports_files => {
                let files = input.file_paths(cx);
                if files.is_empty() {
                    PromptAction::Enqueue { text }
                } else if valid_prompt_files(&files) {
                    PromptAction::EnqueueWithFiles { text, files }
                } else {
                    return;
                }
            }
            None => PromptAction::Enqueue { text },
        };
        if self
            .requests
            .try_send(Request::TerminalPromptQueue {
                folder: self.folder.clone(),
                target: target.clone(),
                action: PromptQueueAction::Change {
                    revision,
                    action: action.clone(),
                },
            })
            .is_ok()
        {
            input.submitted = Some(PromptChange {
                session: target.session.clone(),
                expected_revision: revision,
                action,
            });
        }
    }

    pub(super) fn supports_prompt_files(&self, target: &TerminalResource) -> bool {
        self.terminals
            .get(&target.session.panel)
            .and_then(|pane| pane.prompt_queue.as_ref())
            .filter(|pane| &pane.target == target)
            .and_then(|pane| pane.queue.as_ref())
            .is_some_and(|queue| queue.text_files)
    }

    pub(super) fn prompt_attachment_checkout(&self, target: &TerminalResource) -> Option<&Path> {
        if !matches!(self.folder, cate_desktop::DesktopWorkspace::Local(_)) {
            return None;
        }
        let pane = self
            .terminals
            .get(&target.session.panel)?
            .prompt_queue
            .as_ref()?;
        if &pane.target != target || pane.changing || pane.error.is_some() {
            return None;
        }
        pane.queue
            .as_ref()?
            .attachment_checkout
            .as_deref()
            .map(Path::new)
    }

    pub(super) fn choose_prompt_files(
        &mut self,
        target: TerminalResource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(checkout) = self.prompt_attachment_checkout(&target).map(Path::to_owned) else {
            return;
        };
        let Some(input) = self.prompt_queue_input.as_mut().filter(|input| {
            input.target == target && input.editing.is_none() && !input.picker_open
        }) else {
            return;
        };
        input.picker_open = true;
        input.picker_error = None;
        let draft = input.files.entity_id();
        let view = cx.weak_entity();
        let pending = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach Text Files".into()),
        });
        cx.notify();
        window
            .spawn(cx, async move |cx| {
                let result = pending.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    let still_current = view.prompt_attachment_checkout(&target) == Some(&checkout);
                    let Some(input) = view
                        .prompt_queue_input
                        .as_mut()
                        .filter(|input| input.target == target && input.files.entity_id() == draft)
                    else {
                        return;
                    };
                    input.picker_open = false;
                    if still_current && input.editing.is_none() {
                        match result {
                            Ok(Ok(Some(paths))) => {
                                match merge_prompt_selection(&checkout, input.file_paths(cx), paths)
                                {
                                    Ok(files) => input.files.update(cx, |files_draft, cx| {
                                        files_draft.set_value(files.join("\n"), window, cx);
                                    }),
                                    Err(error) => input.picker_error = Some(error),
                                }
                            }
                            Ok(Err(_)) => {
                                input.picker_error = Some("Could not open the file picker.")
                            }
                            Ok(Ok(None)) | Err(_) => {}
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum InputFate {
    Keep,
    Drop,
    /// The chat's session runs a new terminal: a resumed agent.
    Follow(TerminalResource),
}

/// What the composer does when the terminal panes change. `next` is the
/// pane's resource and whether its chat is open; a stopped agent keeps its
/// draft, hidden until the agent runs again.
fn prompt_input_fate(
    target: &TerminalResource,
    chat_was_open: bool,
    next: Option<(Option<TerminalResource>, bool)>,
) -> InputFate {
    let Some((resource, chat_open)) = next else {
        return InputFate::Drop;
    };
    match resource {
        Some(resource) if &resource == target => {
            if chat_was_open && !chat_open {
                InputFate::Drop
            } else {
                InputFate::Keep
            }
        }
        Some(resource) if chat_was_open && resource.session == target.session => {
            InputFate::Follow(resource)
        }
        _ => InputFate::Drop,
    }
}

/// A taken-back prompt goes above what is already typed.
fn restored_draft(prompt: String, draft: &str) -> String {
    if draft.is_empty() {
        prompt
    } else {
        format!("{prompt}\n\n{draft}")
    }
}

fn merge_prompt_selection(
    checkout: &Path,
    mut files: Vec<String>,
    paths: Vec<PathBuf>,
) -> Result<Vec<String>, &'static str> {
    for path in paths {
        let relative = path
            .strip_prefix(checkout)
            .map_err(|_| "Choose files inside this terminal's checkout.")?;
        let name = relative.to_str().ok_or("Choose files with UTF-8 paths.")?;
        if !files.iter().any(|file| file == name) {
            files.push(name.to_owned());
        }
    }
    if files.is_empty() || valid_prompt_files(&files) {
        Ok(files)
    } else {
        Err("Choose up to four files with valid checkout-relative paths.")
    }
}

impl PromptQueueInput {
    pub(super) fn files(&self) -> &Entity<TextareaState> {
        &self.files
    }

    pub(super) fn begin_edit(
        &mut self,
        id: u64,
        revision: u64,
        text: String,
        window: &mut Window,
        cx: &mut Context<WorkspaceCanvas>,
    ) {
        if self.editing.is_none() {
            self.enqueue_draft = Some(self.draft.read(cx).value().to_string());
        }
        self.editing = Some((id, revision));
        self.set_draft(text, window, cx);
    }

    pub(super) fn file_paths(&self, cx: &Context<WorkspaceCanvas>) -> Vec<String> {
        self.files
            .read(cx)
            .value()
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    pub(super) fn set_draft(
        &self,
        text: String,
        window: &mut Window,
        cx: &mut Context<WorkspaceCanvas>,
    ) {
        self.draft
            .update(cx, |draft, cx| draft.set_value(text, window, cx));
    }

    pub(super) fn reset_edit(&mut self, window: &mut Window, cx: &mut Context<WorkspaceCanvas>) {
        self.editing = None;
        self.submitted = None;
        let text = self.enqueue_draft.take().unwrap_or_default();
        self.set_draft(text, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_opened_before_the_resume_showed_keeps_its_composer() {
        use cate_model::{EpochId, PanelId};
        use cate_protocol::terminal_rpc::SessionId;
        let resource = |terminal| TerminalResource {
            session: SessionId {
                epoch: EpochId::new("resume").unwrap(),
                panel: PanelId::new("agent").unwrap(),
                generation: 1,
            },
            terminal,
        };
        let exited = resource(3);
        let resumed = resource(4);
        // Show conversation while the catalog still shows the exited agent:
        // the chat opens on it and the composer waits for the agent to run.
        assert_eq!(
            prompt_input_fate(&exited, false, Some((Some(exited.clone()), false))),
            InputFate::Keep
        );
        assert_eq!(
            prompt_input_fate(&exited, false, Some((Some(exited.clone()), true))),
            InputFate::Keep
        );
        // The catalog shows the resumed terminal and the runtime retires the
        // old chat: the composer follows the agent and reopens its chat.
        assert_eq!(
            prompt_input_fate(&exited, true, Some((Some(resumed.clone()), false))),
            InputFate::Follow(resumed.clone())
        );
        assert_eq!(
            prompt_input_fate(&resumed, false, Some((Some(resumed.clone()), true))),
            InputFate::Keep
        );
        // Show terminal closes the chat and its composer.
        assert_eq!(
            prompt_input_fate(&resumed, true, Some((Some(resumed.clone()), false))),
            InputFate::Drop
        );
        // A new session or a removed panel never inherits the draft.
        let replaced = TerminalResource {
            session: SessionId {
                generation: 2,
                ..resumed.session.clone()
            },
            terminal: 5,
        };
        assert_eq!(
            prompt_input_fate(&resumed, true, Some((Some(replaced), false))),
            InputFate::Drop
        );
        assert_eq!(prompt_input_fate(&resumed, true, None), InputFate::Drop);
    }

    #[test]
    fn a_taken_back_prompt_goes_above_the_typed_draft() {
        assert_eq!(restored_draft("fix it".into(), ""), "fix it");
        assert_eq!(
            restored_draft("fix it".into(), "and test"),
            "fix it\n\nand test"
        );
    }

    #[test]
    fn picked_prompt_files_merge_inside_the_terminal_checkout() {
        let checkout = Path::new("/linked/checkout");
        let existing = vec!["typed.txt".into()];
        let merged = merge_prompt_selection(
            checkout,
            existing.clone(),
            [
                "/linked/checkout/dir/picked.txt",
                "/linked/checkout/typed.txt",
            ]
            .map(PathBuf::from)
            .to_vec(),
        )
        .unwrap();
        assert_eq!(merged, ["typed.txt", "dir/picked.txt"]);
        for outside in ["/linked/checkout-copy/other.txt", "/workspace/file.txt"] {
            assert!(
                merge_prompt_selection(checkout, existing.clone(), vec![outside.into()]).is_err()
            );
        }
        assert!(
            merge_prompt_selection(
                checkout,
                existing,
                [
                    "/linked/checkout/one",
                    "/linked/checkout/two",
                    "/linked/checkout/three",
                    "/linked/checkout/four"
                ]
                .map(PathBuf::from)
                .to_vec(),
            )
            .is_err()
        );
    }
}
