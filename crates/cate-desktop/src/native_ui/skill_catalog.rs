use super::{WorkspacesView, bind_button_action, worker::Request};
use cate_client::{DocumentConnectionId, ReconnectState};
use cate_desktop::{
    DesktopWorkspace, LocalReconnectSession, SkillCatalogCommand, SkillCatalogResponse,
};
use cate_model::{AgentProvider, EpochId};
use cate_protocol::{RpcError, RpcErrorCode, skill_rpc as rpc};
use gpui_kit::{
    AnyElement, Context, Entity, ImageSource, InteractiveElement, IntoElement, Role, Subscription,
    Window,
    base::{Disableable, Selectable},
    component::{
        ActiveTheme,
        button::Button,
        input::{Input, InputEvent, InputState},
        text::{MarkdownExtensions, TextView},
    },
    div,
    prelude::*,
};
use std::sync::Arc;
mod install;
pub(super) use install::Operation as MutationOperation;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct SkillCatalogScreen {
    pub open: bool,
    generation: u64,
    connected: bool,
    page: Option<Arc<rpc::SkillCatalogPage>>,
    later_page: bool,
    loading: bool,
    error: Option<String>,
    preview: Option<PreviewScreen>,
    management: install::Screen,
}

impl SkillCatalogScreen {
    #[cfg(test)]
    pub(super) fn page(&self) -> Option<&rpc::SkillCatalogPage> {
        self.page.as_deref()
    }

    #[cfg(test)]
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(super) fn mutation_outcome(&self) -> Option<&Result<String, String>> {
        self.management.outcome.as_ref()
    }

    #[cfg(test)]
    pub(super) fn managed_installation(&self, id: &str, provider: AgentProvider) -> Option<bool> {
        self.management.installed(id, provider)
    }

    #[cfg(test)]
    pub(super) fn managed_target(
        &self,
        id: &str,
        provider: AgentProvider,
    ) -> Option<Option<rpc::CatalogInstallationTarget>> {
        self.management
            .target(id, provider)
            .map(|target| target.cloned())
    }

    fn status(&self) -> Option<&str> {
        if !self.connected {
            Some("Waiting for the workspace connection…")
        } else if let Some(error) = self.error.as_deref() {
            Some(error)
        } else if self.loading {
            Some("Loading skills…")
        } else if self
            .page
            .as_ref()
            .is_some_and(|page| page.skills.is_empty())
        {
            Some("No skills found.")
        } else {
            None
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct PreviewScreen {
    id: String,
    title: String,
    content: PreviewContent,
}

#[derive(Clone, PartialEq, Eq)]
enum PreviewContent {
    Loading,
    Ready(Arc<str>),
    Failed(String),
}

pub(super) enum SkillCatalogIntent {
    Toggle,
    Action { generation: u64, action: Action },
}

#[derive(Clone)]
pub(super) enum Action {
    Search(String),
    Refresh,
    First,
    Next(rpc::SkillCatalogCursor),
    Preview(String),
    ClosePreview(String),
    Manage(String),
    CloseManagement,
    RefreshManagement {
        id: String,
    },
    Provider {
        id: String,
        provider: AgentProvider,
    },
    Mutate {
        id: String,
        provider: AgentProvider,
        operation: MutationOperation,
        expected: Option<rpc::CatalogInstallationTarget>,
    },
}

#[derive(Default)]
pub(super) struct SkillCatalog {
    screen: SkillCatalogScreen,
    query: Option<String>,
    epoch: Option<EpochId>,
    trusted_attachment: Option<(DocumentConnectionId, EpochId)>,
    queued: Option<SkillCatalogCommand>,
    pending: Option<SkillCatalogCommand>,
    cancel: bool,
    mutations: install::Mutations,
}

impl SkillCatalog {
    pub(super) fn screen(&self) -> &SkillCatalogScreen {
        &self.screen
    }

    pub(super) fn act(&mut self, intent: SkillCatalogIntent) {
        let SkillCatalogIntent::Action { generation, action } = intent else {
            self.retire();
            self.query = None;
            let mut management = std::mem::take(&mut self.screen.management);
            management.close();
            self.screen = SkillCatalogScreen {
                open: !self.screen.open,
                generation: self.screen.generation.wrapping_add(1),
                connected: self.epoch.is_some(),
                management,
                ..SkillCatalogScreen::default()
            };
            if self.screen.open {
                self.page(None);
            }
            return;
        };
        if !self.screen.open || generation != self.screen.generation {
            return;
        }
        match action {
            Action::Search(query) => {
                let query = query.trim();
                if !rpc::bounded_text(query, 256) {
                    self.screen.error = Some(
                        "Enter a search of at most 256 bytes without control characters.".into(),
                    );
                    return;
                }
                self.query = (!query.is_empty()).then(|| query.to_owned());
                self.page(None);
            }
            Action::Refresh if self.screen.connected && !self.screen.loading => {
                self.retire();
                self.screen.preview = None;
                self.screen.error = None;
                self.screen.loading = true;
                self.queued = Some(SkillCatalogCommand::Refresh);
            }
            Action::First => self.page(None),
            Action::Next(cursor)
                if !self.screen.loading
                    && self
                        .screen
                        .page
                        .as_ref()
                        .and_then(|page| page.next.as_ref())
                        == Some(&cursor) =>
            {
                self.page(Some(cursor));
            }
            Action::Preview(id) if !self.screen.loading && self.screen.connected => {
                let Some(entry) = self
                    .screen
                    .page
                    .as_ref()
                    .and_then(|page| page.skills.iter().find(|entry| entry.id == id))
                else {
                    return;
                };
                self.screen.preview = Some(PreviewScreen {
                    id: id.clone(),
                    title: entry.name.clone(),
                    content: PreviewContent::Loading,
                });
                self.screen.management.close();
                self.retire();
                self.queued = Some(SkillCatalogCommand::Preview(rpc::SkillPreviewRequest {
                    id,
                }));
            }
            Action::ClosePreview(id)
                if self
                    .screen
                    .preview
                    .as_ref()
                    .is_some_and(|preview| preview.id == id) =>
            {
                self.screen.preview = None;
                self.retire();
            }
            Action::Manage(id) => {
                if let Some(entry) = self
                    .screen
                    .page
                    .as_ref()
                    .and_then(|page| page.skills.iter().find(|entry| entry.id == id))
                {
                    self.screen.management.select(entry);
                    self.retire_installations();
                    if self.screen.preview.take().is_some() {
                        self.retire();
                    }
                }
            }
            Action::CloseManagement => {
                self.screen.management.close();
                self.retire_installations();
            }
            Action::RefreshManagement { id }
                if self
                    .screen
                    .management
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected.id == id) =>
            {
                self.retire_installations();
            }
            Action::Provider { id, provider } => {
                if let Some(selection) = &mut self.screen.management.selected
                    && selection.id == id
                {
                    selection.provider = Some(provider);
                }
            }
            Action::Mutate {
                id,
                provider,
                operation,
                expected,
            } => {
                self.mutations.request(
                    &mut self.screen.management,
                    id,
                    provider,
                    operation,
                    expected.as_ref(),
                );
            }
            _ => {}
        }
    }

    fn retire(&mut self) {
        self.queued = None;
        self.cancel |= self.pending.take().is_some();
    }

    fn retire_installations(&mut self) {
        self.screen.management.inventory = None;
        if matches!(self.queued, Some(SkillCatalogCommand::Installations(_))) {
            self.queued = None;
        }
        if matches!(self.pending, Some(SkillCatalogCommand::Installations(_))) {
            self.pending = None;
            self.cancel = true;
        }
    }

    fn page(&mut self, after: Option<rpc::SkillCatalogCursor>) {
        self.retire();
        if after.is_none() {
            self.screen.page = None;
            self.screen.later_page = false;
        }
        self.screen.preview = None;
        self.screen.error = None;
        self.screen.loading = true;
        self.queued = Some(SkillCatalogCommand::Page(rpc::SkillCatalogRequest {
            query: self.query.clone(),
            after,
        }));
    }

    fn observe_connection(&mut self, epoch: Option<EpochId>) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.screen.connected = self.epoch.is_some();
            if self.screen.open {
                self.page(None);
            }
        }
    }

    pub(super) fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>) {
        let mut client = client;
        let current = client
            .as_deref()
            .filter(|client| matches!(client.state(), ReconnectState::Live { .. }));
        let epoch = current.and_then(|client| {
            client
                .session()
                .core()
                .projection()
                .map(|p| p.confirmed().epoch.clone())
        });
        let trusted_attachment =
            current.and_then(LocalReconnectSession::agent_notification_connection);
        if self.trusted_attachment != trusted_attachment {
            self.retire_installations();
            self.trusted_attachment = trusted_attachment;
        }
        let trusted = self.trusted_attachment.is_some();
        self.mutations
            .observe(&mut self.screen.management, epoch.as_ref(), trusted);
        if let Some(client) = client.as_deref_mut() {
            self.mutations.step(&mut self.screen.management, client);
        }
        self.observe_connection(epoch);
        let Some(client) = client.filter(|_| self.screen.connected) else {
            return;
        };
        if std::mem::take(&mut self.cancel) {
            client.cancel_skill_catalog();
        }
        if let Some(result) = client.take_skill_catalog_reply()
            && let Some(work) = self.pending.take()
        {
            self.complete(work, result);
        }
        if self.queued.is_none()
            && self.pending.is_none()
            && self.screen.management.trusted
            && self.screen.management.inventory.is_none()
            && self.screen.management.busy.is_none()
            && let Some(selected) = &self.screen.management.selected
        {
            self.queued = Some(SkillCatalogCommand::Installations(
                rpc::CatalogInstallationsRequest {
                    id: selected.id.clone(),
                },
            ));
        }
        if let Some(work) = self.queued.take() {
            if client.request_skill_catalog(work.clone()) {
                self.pending = Some(work);
            } else {
                self.complete(
                    work,
                    Err(RpcError {
                        code: RpcErrorCode::Internal,
                        message: "The workspace connection could not start this request.".into(),
                    }),
                );
            }
        }
    }

    fn complete(
        &mut self,
        command: SkillCatalogCommand,
        result: Result<SkillCatalogResponse, RpcError>,
    ) {
        match command {
            SkillCatalogCommand::Refresh => {
                use rpc::CatalogRefreshStatus as Status;
                self.screen.loading = false;
                self.screen.error = Some(match result {
                    Ok(SkillCatalogResponse::Refresh(Status::Refreshed | Status::Unchanged)) => {
                        self.page(None);
                        return;
                    }
                    Ok(SkillCatalogResponse::Refresh(Status::Unavailable)) => {
                        "Could not refresh the skills catalog.".into()
                    }
                    Ok(SkillCatalogResponse::Refresh(Status::Busy)) => {
                        "The skills catalog is already refreshing.".into()
                    }
                    Err(error) => error.message,
                    _ => "The runtime returned an unexpected catalog refresh result.".into(),
                });
            }
            SkillCatalogCommand::Page(request) => {
                self.screen.loading = false;
                match result {
                    Ok(SkillCatalogResponse::Page(page)) => {
                        self.screen.later_page = request.after.is_some();
                        self.screen.page = Some(Arc::new(page));
                    }
                    Err(error)
                        if error.code == RpcErrorCode::Conflict && request.after.is_some() =>
                    {
                        self.page(None);
                    }
                    Err(error) => self.screen.error = Some(error.message),
                    _ => {
                        self.screen.error =
                            Some("The runtime returned an unexpected catalog result.".into())
                    }
                }
            }
            SkillCatalogCommand::Preview(request) => {
                if let Some(preview) = &mut self.screen.preview
                    && request.id == preview.id
                {
                    preview.content = match result {
                        Ok(SkillCatalogResponse::Preview(result)) if result.id == preview.id => {
                            PreviewContent::Ready(Arc::from(result.markdown))
                        }
                        Err(error) => PreviewContent::Failed(error.message),
                        _ => PreviewContent::Failed(
                            "The runtime returned an unexpected preview.".into(),
                        ),
                    };
                }
            }
            SkillCatalogCommand::Installations(request) => {
                let management = &mut self.screen.management;
                if management.trusted
                    && management.busy.is_none()
                    && management
                        .selected
                        .as_ref()
                        .is_some_and(|selected| selected.id == request.id)
                {
                    management.inventory = Some(match result {
                        Ok(SkillCatalogResponse::Installations(snapshot))
                            if snapshot.id == request.id =>
                        {
                            Ok(snapshot)
                        }
                        Err(error) => Err(error.message),
                        _ => {
                            Err("The runtime returned an unexpected installation inventory.".into())
                        }
                    });
                }
            }
        }
    }
}

pub(super) struct SkillCatalogInput {
    folder: DesktopWorkspace,
    generation: u64,
    query: Entity<InputState>,
    _events: Subscription,
}

impl SkillCatalogInput {
    fn new(
        folder: &DesktopWorkspace,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search skills"));
        let selected = folder.clone();
        let events = cx.subscribe(&query, move |view, query, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = query.read(cx).value().to_string();
                send(view, &selected, generation, Action::Search(text), cx);
            }
        });
        Self {
            folder: folder.clone(),
            generation,
            query,
            _events: events,
        }
    }
}

pub(super) fn render(
    input: &mut Option<SkillCatalogInput>,
    screen: &SkillCatalogScreen,
    folder: &DesktopWorkspace,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> Option<AnyElement> {
    if !screen.open {
        *input = None;
        return None;
    }
    let generation = screen.generation;
    if input
        .as_ref()
        .is_none_or(|input| &input.folder != folder || input.generation != generation)
    {
        *input = Some(SkillCatalogInput::new(folder, generation, window, cx));
    }
    let query = &input.as_ref().expect("open skill catalog input").query;
    let search = {
        let folder = folder.clone();
        let query = query.clone();
        bind_button_action(
            Button::new("search-skill-catalog").label("Search"),
            cx,
            move |view, _, cx| {
                let text = query.read(cx).value().to_string();
                send(view, &folder, generation, Action::Search(text), cx);
            },
        )
    };
    let theme = cx.theme();
    let foreground = theme.foreground;
    let muted = theme.muted_foreground;
    let danger = theme.danger;
    let action = |button, action: Action| {
        let folder = folder.clone();
        bind_button_action(button, cx, move |view, _, cx| {
            send(view, &folder, generation, action.clone(), cx)
        })
    };
    let status = screen.status();
    let rows = screen
        .page
        .iter()
        .flat_map(|page| &page.skills)
        .map(|entry| {
            let origin = match entry.origin {
                rpc::SkillCatalogOrigin::Bundled => "Bundled",
                rpc::SkillCatalogOrigin::Registered => "Registered",
                rpc::SkillCatalogOrigin::Curated => "Curated",
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(foreground)
                        .child(entry.name.clone())
                        .when_some(entry.source.as_ref(), |row, source| {
                            row.child(
                                div()
                                    .text_color(muted)
                                    .truncate()
                                    .child(source.repo.clone()),
                            )
                        }),
                )
                .child(div().text_color(muted).child(origin))
                .child(action(
                    Button::new(format!("manage-skill-{}", entry.id))
                        .label("Manage")
                        .accessibility_label(format!("Manage {}", entry.name))
                        .disabled(screen.loading || !screen.connected),
                    Action::Manage(entry.id.clone()),
                ))
                .child(action(
                    Button::new(format!("preview-skill-{}", entry.id))
                        .label("Preview")
                        .accessibility_label(format!("Preview {}", entry.name))
                        .disabled(screen.loading || !screen.connected),
                    Action::Preview(entry.id.clone()),
                ))
        });
    let next = screen
        .page
        .as_ref()
        .and_then(|page| page.next.clone())
        .map(|cursor| {
            action(
                Button::new("skill-catalog-next")
                    .label("Next page")
                    .disabled(screen.loading),
                Action::Next(cursor),
            )
        });
    let first = (screen.later_page || screen.error.is_some()).then(|| {
        action(
            Button::new("skill-catalog-first")
                .label(if screen.later_page {
                    "First page"
                } else {
                    "Reload"
                })
                .disabled(screen.loading),
            Action::First,
        )
    });
    let management =
        screen.management.selected.as_ref().map(|selected| {
            let provider = selected.provider;
            let disabled = !screen.management.trusted || screen.management.busy.is_some();
            let operation_button = |operation, label, provider, expected| {
                action(
                    Button::new(label).label(label).disabled(disabled),
                    Action::Mutate {
                        id: selected.id.clone(),
                        provider,
                        operation,
                        expected,
                    },
                )
            };
            div()
                .id("skill-management")
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().child(selected.title.clone()))
                        .child(action(
                            Button::new("close-skill-management").label("Close"),
                            Action::CloseManagement,
                        )),
                )
                .child(div().flex().flex_wrap().gap_1().children(
                    AgentProvider::ALL.into_iter().map(|candidate| {
                        let label = candidate.definition().display_name;
                        action(
                            Button::new(format!("skill-provider-{}", candidate.as_str()))
                                .label(label)
                                .selected(provider == Some(candidate)),
                            Action::Provider {
                                id: selected.id.clone(),
                                provider: candidate,
                            },
                        )
                    }),
                ))
                .when(!screen.management.trusted, |panel| {
                    panel.child(
                        div()
                            .text_color(muted)
                            .child("Trust this workspace to manage installed skills."),
                    )
                })
                .when(
                    screen.management.trusted
                        && screen.management.busy.is_none()
                        && screen.management.inventory.is_none(),
                    |panel| {
                        panel.child(div().text_color(muted).child("Checking installed skills…"))
                    },
                )
                .when_some(
                    screen
                        .management
                        .inventory
                        .as_ref()
                        .and_then(|inventory| inventory.as_ref().err()),
                    |panel, message| panel.child(div().text_color(danger).child(message.clone())),
                )
                .when(
                    screen.management.trusted && screen.management.inventory.is_some(),
                    |panel| {
                        panel.child(action(
                            Button::new("refresh-skill-management")
                                .label("Refresh installed status")
                                .disabled(disabled),
                            Action::RefreshManagement {
                                id: selected.id.clone(),
                            },
                        ))
                    },
                )
                .when_some(
                    provider.and_then(|provider| {
                        screen
                            .management
                            .target(&selected.id, provider)
                            .map(|target| (provider, target))
                    }),
                    |panel, (provider, target)| {
                        let row = div().flex().gap_2();
                        let row = match target {
                            None => row.child(operation_button(
                                MutationOperation::Install,
                                "Install",
                                provider,
                                None,
                            )),
                            Some(target) => row
                                .when(screen.management.can_update(selected, provider), |row| {
                                    row.child(operation_button(
                                        MutationOperation::Update,
                                        "Update",
                                        provider,
                                        Some(target.clone()),
                                    ))
                                })
                                .child(operation_button(
                                    MutationOperation::Remove,
                                    "Remove",
                                    provider,
                                    Some(target.clone()),
                                )),
                        };
                        panel.child(row)
                    },
                )
        });
    Some(
        div()
            .id("workspace-skill-catalog")
            .aria_label("Skills catalog")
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
                            Input::new(query)
                                .id("skill-catalog-query")
                                .aria_label("Search skills"),
                        ),
                    )
                    .child(search)
                    .child(action(
                        Button::new("refresh-skill-catalog")
                            .label("Refresh catalog")
                            .disabled(!screen.connected || screen.loading),
                        Action::Refresh,
                    )),
            )
            .when_some(status.map(str::to_owned), |panel, status| {
                panel.child(
                    div()
                        .id("skill-catalog-status")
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
                    .id("skill-catalog-results")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_h(gpui_kit::px(176.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .when(first.is_some() || next.is_some(), |panel| {
                panel.child(
                    div()
                        .flex()
                        .gap_2()
                        .when_some(first, |row, button| row.child(button))
                        .when_some(next, |row, button| row.child(button)),
                )
            })
            .when_some(management, |panel, management| panel.child(management))
            .when_some(screen.management.busy, |panel, busy| {
                panel.child(div().text_color(muted).child(busy))
            })
            .when_some(screen.management.outcome.as_ref(), |panel, outcome| {
                let (text, color) = match outcome {
                    Ok(text) => (text, muted),
                    Err(text) => (text, danger),
                };
                panel.child(
                    div()
                        .id("skill-mutation-outcome")
                        .text_color(color)
                        .child(text.clone()),
                )
            })
            .when_some(screen.preview.as_ref(), |panel, preview| {
                panel.child(
                    div()
                        .id("skill-catalog-preview")
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(preview.title.clone())
                                .child(action(
                                    Button::new("close-skill-preview").label("Close preview"),
                                    Action::ClosePreview(preview.id.clone()),
                                )),
                        )
                        .child(match &preview.content {
                            PreviewContent::Loading => div()
                                .text_color(muted)
                                .child("Loading preview…")
                                .into_any_element(),
                            PreviewContent::Failed(error) => div()
                                .text_color(danger)
                                .child(error.clone())
                                .into_any_element(),
                            PreviewContent::Ready(markdown) => {
                                TextView::markdown("skill-preview-content", markdown)
                                    .max_h(gpui_kit::px(208.))
                                    .scrollable(true)
                                    .markdown_extensions(
                                        MarkdownExtensions::default().raw_html(false),
                                    )
                                    .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
                                    .link(|_, _| None)
                                    .on_link_click(|_, _, _, _| {})
                                    .into_any_element()
                            }
                        }),
                )
            })
            .into_any_element(),
    )
}

fn send(
    view: &mut WorkspacesView,
    folder: &DesktopWorkspace,
    generation: u64,
    action: Action,
    cx: &mut Context<WorkspacesView>,
) {
    view.request(
        Request::SkillCatalog {
            folder: folder.clone(),
            intent: SkillCatalogIntent::Action { generation, action },
        },
        cx,
    );
}

#[cfg(test)]
mod tests;
