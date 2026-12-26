use super::{WorkspacesView, bind_button_action, worker::Request};
use cate_client::ReconnectState;
use cate_desktop::{LocalReconnectSession, SkillSourceCommand, SkillSourceResponse};
use cate_model::EpochId;
use cate_protocol::{RpcError, skill_rpc as rpc};
use gpui_kit::{
    AnyElement, Context, Div, Entity, InteractiveElement, IntoElement, Role, Window,
    base::Disableable,
    component::{
        ActiveTheme,
        button::Button,
        input::{Input, InputState},
    },
    div,
    prelude::*,
};
use std::sync::Arc;

#[cfg(test)]
#[path = "phase2_desktop_workspace_skill_sources.rs"]
mod phase2_desktop_workspace_skill_sources;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct SkillSourcesScreen {
    pub open: bool,
    generation: u64,
    sources: Option<Arc<rpc::SkillSources>>,
    busy: Option<&'static str>,
    notice: Option<String>,
    error: Option<String>,
    added: Option<rpc::SkillSourceSpec>,
    removal: Option<rpc::SkillSource>,
}

pub(super) enum SkillSourcesIntent {
    /// Observes for the page, or lets go.
    Show(bool),
    #[cfg_attr(not(test), allow(dead_code, reason = "tests open the page with it"))]
    Toggle,
    Action {
        generation: u64,
        action: Action,
    },
}

#[derive(Clone)]
pub(super) enum Action {
    Command(SkillSourceCommand),
    ConfirmRemoval,
    CancelRemoval,
}

#[derive(Default)]
pub(super) struct SkillSources {
    screen: SkillSourcesScreen,
    epoch: Option<EpochId>,
    pending: Option<Pending>,
    reload: bool,
}

struct Pending {
    generation: u64,
    operation: Operation,
}

enum Operation {
    List,
    Add(rpc::SkillSourceSpec),
    Remove,
    Refresh,
}

impl Operation {
    fn activity(&self) -> &'static str {
        match self {
            Self::List => "Loading skill sources…",
            Self::Add(_) => "Adding skill source…",
            Self::Remove => "Removing skill source…",
            Self::Refresh => "Refreshing skill source…",
        }
    }
}

impl SkillSources {
    pub(super) fn screen(&self) -> &SkillSourcesScreen {
        &self.screen
    }

    pub(super) fn act(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        intent: SkillSourcesIntent,
    ) {
        if let Some(command) = self.prepare(intent)
            && let Some(client) = client
        {
            self.request(client, command);
        }
    }

    fn prepare(&mut self, intent: SkillSourcesIntent) -> Option<SkillSourceCommand> {
        if matches!(intent, SkillSourcesIntent::Show(shown) if shown == self.screen.open) {
            return None;
        }
        let SkillSourcesIntent::Action { generation, action } = intent else {
            self.screen.open = !self.screen.open;
            self.screen.generation = self.screen.generation.wrapping_add(1);
            self.screen.sources = None;
            self.screen.notice = None;
            self.screen.error = None;
            self.screen.added = None;
            self.screen.removal = None;
            self.reload = self.screen.open;
            return None;
        };
        if !self.screen.open || generation != self.screen.generation || self.pending.is_some() {
            return None;
        }
        match action {
            Action::Command(command) if self.screen.removal.is_none() => match command {
                SkillSourceCommand::Remove(request) => {
                    self.screen.removal = Some(self.listed_source(&request.id)?.clone());
                    self.screen.generation = self.screen.generation.wrapping_add(1);
                    self.screen.notice = None;
                    self.screen.error = None;
                    None
                }
                command => Some(command),
            },
            Action::ConfirmRemoval => {
                let source = self.retire_removal()?;
                (self.listed_source(&source.id) == Some(&source)).then_some(
                    SkillSourceCommand::Remove(rpc::RemoveSkillSource { id: source.id }),
                )
            }
            Action::CancelRemoval => {
                let _ = self.retire_removal();
                None
            }
            _ => None,
        }
    }

    fn retire_removal(&mut self) -> Option<rpc::SkillSource> {
        let source = self.screen.removal.take()?;
        self.screen.generation = self.screen.generation.wrapping_add(1);
        Some(source)
    }

    fn request(&mut self, client: &mut LocalReconnectSession, command: SkillSourceCommand) {
        self.screen.notice = None;
        self.screen.error = None;
        self.screen.added = None;
        let (command, operation) = match command {
            SkillSourceCommand::List => (SkillSourceCommand::List, Operation::List),
            SkillSourceCommand::Add(spec) if self.screen.sources.is_some() => {
                let Some(spec) = spec.normalized() else {
                    self.screen.error = Some(
                        "Enter a GitHub repository and a valid optional ref and subdirectory."
                            .into(),
                    );
                    return;
                };
                (SkillSourceCommand::Add(spec.clone()), Operation::Add(spec))
            }
            SkillSourceCommand::Remove(request) => {
                (SkillSourceCommand::Remove(request), Operation::Remove)
            }
            SkillSourceCommand::Refresh(request) if self.listed_source(&request.id).is_some() => {
                (SkillSourceCommand::Refresh(request), Operation::Refresh)
            }
            _ => return,
        };
        self.start(client, command, operation);
    }

    fn listed_source(&self, id: &str) -> Option<&rpc::SkillSource> {
        self.screen
            .sources
            .as_ref()
            .and_then(|sources| sources.sources.iter().find(|source| source.id == id))
    }

    fn start(
        &mut self,
        client: &mut LocalReconnectSession,
        command: SkillSourceCommand,
        operation: Operation,
    ) {
        if client.request_skill_sources(command) {
            self.reload = false;
            self.screen.busy = Some(operation.activity());
            self.pending = Some(Pending {
                generation: self.screen.generation,
                operation,
            });
        } else {
            self.screen.error =
                Some("The workspace connection could not start this request.".into());
        }
    }

    pub(super) fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>) {
        let client = client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }));
        let epoch = client.as_ref().and_then(|client| {
            client
                .session()
                .core()
                .projection()
                .map(|p| p.confirmed().epoch.clone())
        });
        if self.epoch != epoch {
            if self.epoch.is_some() {
                self.screen.sources = None;
                self.screen.busy = None;
                self.screen.generation = self.screen.generation.wrapping_add(1);
                self.screen.notice = None;
                self.screen.added = None;
                self.screen.removal = None;
                if self
                    .pending
                    .take()
                    .is_some_and(|pending| !matches!(pending.operation, Operation::List))
                {
                    self.screen.error = Some(
                        "The connection closed before the computer confirmed the operation.".into(),
                    );
                }
            }
            self.epoch = epoch;
            self.reload = self.screen.open;
        }
        let Some(client) = client.filter(|_| self.epoch.is_some()) else {
            return;
        };
        if let Some(result) = client.take_skill_source_reply()
            && let Some(pending) = self.pending.take()
        {
            self.screen.busy = None;
            if self.screen.open && pending.generation == self.screen.generation {
                self.complete(pending.operation, result);
            }
        }
        if self.screen.open && self.reload && self.pending.is_none() {
            self.reload = false;
            self.start(client, SkillSourceCommand::List, Operation::List);
        }
    }

    fn complete(&mut self, operation: Operation, result: Result<SkillSourceResponse, RpcError>) {
        let listing = matches!(operation, Operation::List);
        match (operation, result) {
            (Operation::List, Ok(SkillSourceResponse::List(sources))) => {
                self.screen.sources = Some(Arc::new(sources));
            }
            (Operation::Add(spec), Ok(SkillSourceResponse::Added(source))) => {
                let matches = spec == source.spec();
                self.screen.notice = Some(if matches {
                    "Source registered."
                } else {
                    "This repository and subdirectory are already registered with different settings."
                }.into());
                if matches {
                    self.screen.added = Some(spec);
                }
            }
            (Operation::Remove, Ok(SkillSourceResponse::Removed(removed))) => {
                self.screen.notice = Some(
                    if removed {
                        "Source removed."
                    } else {
                        "Source was already removed."
                    }
                    .into(),
                );
            }
            (Operation::Refresh, Ok(SkillSourceResponse::Refreshed(count))) => {
                self.screen.notice = Some(if count == 1 {
                    "Found 1 skill.".into()
                } else {
                    format!("Found {count} skills.")
                });
            }
            (_, Err(error)) => {
                self.screen.error = Some(error.message);
                if listing {
                    self.screen.sources = None;
                }
            }
            _ => {
                self.screen.error =
                    Some("The computer returned an unexpected skill source result.".into())
            }
        }
        if !listing {
            self.reload = true;
        }
    }
}

pub(super) struct SkillSourceInputs {
    folder: cate_desktop::DesktopWorkspace,
    repo: Entity<InputState>,
    reference: Entity<InputState>,
    path: Entity<InputState>,
    handled_add: Option<rpc::SkillSourceSpec>,
}

impl SkillSourceInputs {
    fn new(
        folder: &cate_desktop::DesktopWorkspace,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        Self {
            folder: folder.to_owned(),
            repo: cx.new(|cx| InputState::new(window, cx).placeholder("owner/repository")),
            reference: cx.new(|cx| InputState::new(window, cx).placeholder("Ref (optional)")),
            path: cx.new(|cx| InputState::new(window, cx).placeholder("Subdirectory (optional)")),
            handled_add: None,
        }
    }

    fn spec(&self, cx: &gpui_kit::App) -> rpc::SkillSourceSpec {
        read_spec(&self.repo, &self.reference, &self.path, cx)
    }
}

fn read_spec(
    repo: &Entity<InputState>,
    reference: &Entity<InputState>,
    path: &Entity<InputState>,
    cx: &gpui_kit::App,
) -> rpc::SkillSourceSpec {
    rpc::SkillSourceSpec {
        repo: repo.read(cx).value().to_string(),
        reference: Some(reference.read(cx).value().to_string()),
        path: Some(path.read(cx).value().to_string()),
    }
}

pub(super) fn render(
    inputs: &mut Option<SkillSourceInputs>,
    screen: &SkillSourcesScreen,
    folder: &cate_desktop::DesktopWorkspace,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> Option<AnyElement> {
    if !screen.open {
        *inputs = None;
        return None;
    }
    if inputs
        .as_ref()
        .is_none_or(|inputs| &inputs.folder != folder)
    {
        *inputs = Some(SkillSourceInputs::new(folder, window, cx));
    }
    let inputs = inputs.as_mut().expect("open skill source inputs");
    if inputs.handled_add != screen.added {
        if let Some(added) = &screen.added
            && inputs.spec(cx).normalized().as_ref() == Some(added)
        {
            for input in [&inputs.repo, &inputs.reference, &inputs.path] {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        inputs.handled_add.clone_from(&screen.added);
    }

    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let danger = theme.danger;
    let busy = screen.busy.is_some() || screen.removal.is_some();
    let editable = screen.sources.is_some() && !busy;
    let generation = screen.generation;
    let add = {
        let folder = folder.to_owned();
        let repo = inputs.repo.clone();
        let reference = inputs.reference.clone();
        let path = inputs.path.clone();
        bind_button_action(
            Button::new("add-skill-source")
                .label("Add Source")
                .disabled(!editable),
            cx,
            move |view, _, cx| {
                let spec = read_spec(&repo, &reference, &path, cx);
                send(
                    view,
                    &folder,
                    generation,
                    Action::Command(SkillSourceCommand::Add(spec)),
                    cx,
                );
            },
        )
    };
    let reload = {
        let folder = folder.to_owned();
        bind_button_action(
            Button::new("reload-skill-sources")
                .label("Reload Sources")
                .disabled(busy),
            cx,
            move |view, _, cx| {
                send(
                    view,
                    &folder,
                    generation,
                    Action::Command(SkillSourceCommand::List),
                    cx,
                );
            },
        )
    };
    let rows = screen
        .sources
        .iter()
        .flat_map(|sources| &sources.sources)
        .map(|source| source_row(source, folder, generation, editable, cx));
    let status = screen
        .error
        .as_deref()
        .or(screen.busy)
        .or(screen.notice.as_deref())
        .or(match &screen.sources {
            None => Some("Waiting for the workspace connection…"),
            Some(sources) if sources.sources.is_empty() => Some("No skill sources registered."),
            _ => None,
        });
    Some(
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&inputs.repo)
                                .id("skill-source-repo")
                                .aria_label("GitHub repository")
                                .disabled(!editable),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&inputs.reference)
                                .id("skill-source-ref")
                                .aria_label("Git ref")
                                .disabled(!editable),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&inputs.path)
                                .id("skill-source-path")
                                .aria_label("Skill subdirectory")
                                .disabled(!editable),
                        ),
                    )
                    .child(add)
                    .child(reload),
            )
            .when_some(screen.removal.as_ref(), |panel, source| {
                panel.child(removal_confirmation(source, folder, generation, cx))
            })
            .when_some(status.map(str::to_owned), |panel, status| {
                panel.child(
                    div()
                        .id("skill-source-status")
                        .role(Role::Label)
                        .aria_value(status.clone())
                        .text_color(if screen.error.is_some() {
                            danger
                        } else {
                            muted
                        })
                        .child(status),
                )
            })
            .child(
                div()
                    .id("skill-source-list")
                    .max_h(gpui_kit::px(156.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows),
            )
            .into_any_element(),
    )
}

fn removal_confirmation(
    source: &rpc::SkillSource,
    folder: &cate_desktop::DesktopWorkspace,
    generation: u64,
    cx: &Context<WorkspacesView>,
) -> Div {
    let button = |id, label, action: Action| {
        let folder = folder.to_owned();
        bind_button_action(Button::new(id).label(label), cx, move |view, _, cx| {
            send(view, &folder, generation, action.clone(), cx);
        })
    };
    let name = match &source.path {
        Some(path) => format!("{} ({path})", source.repo),
        None => source.repo.clone(),
    };
    let prompt = format!("Remove {name} from skill sources?");
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .id("skill-source-removal-prompt")
                .role(Role::Label)
                .aria_value(prompt.clone())
                .child(prompt),
        )
        .child(button(
            "cancel-skill-source-removal",
            "Cancel Removal",
            Action::CancelRemoval,
        ))
        .child(button(
            "confirm-skill-source-removal",
            "Confirm Removal",
            Action::ConfirmRemoval,
        ))
}

fn source_row(
    source: &rpc::SkillSource,
    folder: &cate_desktop::DesktopWorkspace,
    generation: u64,
    enabled: bool,
    cx: &Context<WorkspacesView>,
) -> Div {
    let button = |id: &'static str, label, command: SkillSourceCommand| {
        let folder = folder.to_owned();
        bind_button_action(
            Button::new(format!("{id}-{}", source.id))
                .label(label)
                .disabled(!enabled),
            cx,
            move |view, _, cx| {
                send(
                    view,
                    &folder,
                    generation,
                    Action::Command(command.clone()),
                    cx,
                )
            },
        )
    };
    let refresh = button(
        "refresh-skill-source",
        "Refresh Source",
        SkillSourceCommand::Refresh(rpc::RefreshSkillSource {
            id: source.id.clone(),
        }),
    );
    let remove = button(
        "remove-skill-source",
        "Remove Source",
        SkillSourceCommand::Remove(rpc::RemoveSkillSource {
            id: source.id.clone(),
        }),
    );
    let repo = source.repo.clone();
    let details = [source.reference.as_deref(), source.path.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id(format!("skill-source-{}", source.id))
                        .role(Role::Label)
                        .aria_value(repo.clone())
                        .truncate()
                        .child(repo),
                )
                .when(!details.is_empty(), |row| {
                    row.child(
                        div()
                            .id(format!("skill-source-details-{}", source.id))
                            .role(Role::Label)
                            .aria_value(details.clone())
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(details),
                    )
                }),
        )
        .child(refresh)
        .child(remove)
}

fn send(
    view: &mut WorkspacesView,
    folder: &cate_desktop::DesktopWorkspace,
    generation: u64,
    action: Action,
    cx: &mut Context<WorkspacesView>,
) {
    view.request(
        Request::SkillSources {
            folder: folder.to_owned(),
            intent: SkillSourcesIntent::Action { generation, action },
        },
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_removal_requires_current_confirmation_and_cancel_retires_it() {
        let source = rpc::SkillSource {
            id: "00000000-0000-4000-8000-000000000001".into(),
            repo: "example/fixture".into(),
            path: Some("skills".into()),
            reference: None,
        };
        let sibling = rpc::SkillSource {
            id: "00000000-0000-4000-8000-000000000002".into(),
            path: Some("other-skills".into()),
            ..source.clone()
        };
        let mut skills = SkillSources::default();
        assert!(skills.prepare(SkillSourcesIntent::Toggle).is_none());
        skills.complete(
            Operation::List,
            Ok(SkillSourceResponse::List(rpc::SkillSources {
                sources: vec![source.clone(), sibling.clone()],
            })),
        );
        let action = |generation, action| SkillSourcesIntent::Action { generation, action };
        let remove = |source: &rpc::SkillSource| {
            Action::Command(SkillSourceCommand::Remove(rpc::RemoveSkillSource {
                id: source.id.clone(),
            }))
        };

        let generation = skills.screen.generation;
        assert!(
            skills
                .prepare(action(generation, remove(&source)))
                .is_none()
        );
        assert_eq!(skills.screen.removal.as_ref(), Some(&source));
        let canceled = skills.screen.generation;
        assert!(
            skills
                .prepare(action(canceled, Action::CancelRemoval))
                .is_none()
        );
        assert!(skills.screen.removal.is_none());
        assert_eq!(skills.listed_source(&source.id), Some(&source));

        let generation = skills.screen.generation;
        assert!(
            skills
                .prepare(action(generation, remove(&sibling)))
                .is_none()
        );
        assert!(
            skills
                .prepare(action(canceled, Action::ConfirmRemoval))
                .is_none()
        );
        assert_eq!(skills.screen.removal.as_ref(), Some(&sibling));
        let current = skills.screen.generation;
        assert!(matches!(
            skills.prepare(action(current, Action::ConfirmRemoval)),
            Some(SkillSourceCommand::Remove(request)) if request.id == sibling.id
        ));
        assert!(
            skills
                .prepare(action(current, Action::ConfirmRemoval))
                .is_none()
        );
    }

    #[test]
    fn confirmed_refresh_result_survives_the_follow_up_list() {
        let mut skills = SkillSources::default();
        skills.complete(Operation::Refresh, Ok(SkillSourceResponse::Refreshed(2)));
        assert!(skills.reload);
        let sources = rpc::SkillSources::default();
        skills.complete(
            Operation::List,
            Ok(SkillSourceResponse::List(sources.clone())),
        );
        assert_eq!(skills.screen.notice.as_deref(), Some("Found 2 skills."));
        assert_eq!(skills.screen.sources.as_deref(), Some(&sources));
    }
}
