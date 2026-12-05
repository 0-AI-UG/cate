use super::design::{self, Glyph};
use super::{WorkspacesView, bind_button_action, shell::SettingsPage, worker::Request};
use cate_client::{DocumentConnectionId, ReconnectState};
use cate_desktop::{
    DesktopWorkspace, LocalReconnectSession, SkillCatalogCommand, SkillCatalogResponse,
};
use cate_model::{AgentProvider, EpochId};
use cate_protocol::{RpcError, RpcErrorCode, skill_rpc as rpc};
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, Role, Subscription, Window,
    anchored,
    base::{Disableable, Selectable, StyledExt},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    deferred, div,
    prelude::*,
    px,
};
use std::sync::Arc;
mod install;
pub(super) use install::Operation as MutationOperation;

/// The repositories the curated catalog is crawled from (Electron
/// `SKILL_SOURCES_URL`): anyone can propose a missing skill's source there.
const SKILL_SOURCES_URL: &str = "https://github.com/0-AI-UG/cate/blob/main/registry/sources.json";

/// The most catalog pages one list loads (each holds at most
/// `rpc::MAX_SKILL_CATALOG_PAGE` skills).
const MAX_CATALOG_PAGES: usize = 64;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct SkillCatalogScreen {
    pub open: bool,
    generation: u64,
    connected: bool,
    /// Every loaded page of the current search, joined in catalog order.
    page: Option<Arc<rpc::SkillCatalogPage>>,
    searching: bool,
    loading: bool,
    error: Option<String>,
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

    /// Electron's caption under the search row while the list is empty.
    fn status(&self) -> Option<&str> {
        let empty = self.page.as_ref().is_none_or(|page| page.skills.is_empty());
        if !empty {
            None
        } else if !self.connected || self.loading {
            Some("Loading skills")
        } else if self.error.is_some() {
            None
        } else if self.page.is_none() {
            None
        } else if self.searching {
            Some("No matches.")
        } else {
            Some("No catalog yet. Add a repo in Settings → Skills.")
        }
    }

    /// The failure Electron's error notice shows: the catalog's, else the
    /// last skill operation's.
    fn notice(&self) -> Option<&str> {
        self.error.as_deref().or(match &self.management.outcome {
            Some(Err(message)) => Some(message.as_str()),
            _ => None,
        })
    }
}

pub(super) enum SkillCatalogIntent {
    Toggle,
    Action { generation: u64, action: Action },
}

#[derive(Clone)]
pub(super) enum Action {
    Search(String),
    Refresh,
    /// Opens a skill's "Install for" list and reads its installations.
    Manage(String),
    Mutate {
        id: String,
        provider: AgentProvider,
        operation: MutationOperation,
        expected: Option<rpc::CatalogInstallationTarget>,
    },
    /// Electron "Update installed copies from source".
    UpdateAll {
        id: String,
    },
    DismissError,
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
    pages: usize,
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
                let query = (!query.is_empty()).then(|| query.to_owned());
                if query != self.query {
                    self.query = query;
                    self.page(None);
                }
            }
            Action::Refresh if self.screen.connected && !self.screen.loading => {
                self.retire();
                self.screen.error = None;
                self.screen.loading = true;
                self.queued = Some(SkillCatalogCommand::Refresh);
            }
            Action::Manage(id) => {
                if self
                    .screen
                    .management
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected.id == id)
                {
                    return;
                }
                if let Some(entry) = self
                    .screen
                    .page
                    .as_ref()
                    .and_then(|page| page.skills.iter().find(|entry| entry.id == id))
                {
                    self.screen.management.select(entry);
                    self.retire_installations();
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
            Action::UpdateAll { id } => {
                self.mutations.update_all(&mut self.screen.management, &id);
            }
            Action::DismissError => {
                self.screen.error = None;
                if matches!(self.screen.management.outcome, Some(Err(_))) {
                    self.screen.management.outcome = None;
                }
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
            self.pages = 0;
        }
        self.screen.searching = self.query.is_some();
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
                        let page = match (request.after.is_some(), self.screen.page.take()) {
                            (true, Some(loaded)) => {
                                let mut joined = Arc::unwrap_or_clone(loaded);
                                joined.skills.extend(page.skills);
                                joined.next = page.next;
                                joined
                            }
                            _ => page,
                        };
                        self.pages += 1;
                        let next = page.next.clone().filter(|_| self.pages < MAX_CATALOG_PAGES);
                        self.screen.page = Some(Arc::new(page));
                        // Electron lists the whole catalog: read on to its end.
                        if let Some(next) = next {
                            self.screen.loading = true;
                            self.queued =
                                Some(SkillCatalogCommand::Page(rpc::SkillCatalogRequest {
                                    query: self.query.clone(),
                                    after: Some(next),
                                }));
                        }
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
    /// The skill whose "Install for" list is open.
    menu: Option<String>,
    _events: Subscription,
}

impl SkillCatalogInput {
    fn new(
        folder: &DesktopWorkspace,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search skills…"));
        let selected = folder.clone();
        // Electron filters as the reader types.
        let events = cx.subscribe(&query, move |view, query, event, cx| {
            if matches!(event, InputEvent::Change) {
                let text = query.read(cx).value().to_string();
                send(view, &selected, generation, Action::Search(text), cx);
            }
        });
        Self {
            folder: folder.clone(),
            generation,
            query,
            menu: None,
            _events: events,
        }
    }
}

/// GitHub URL of a skill's source folder (Electron `sourceUrl`).
fn source_url(source: &rpc::SkillSourceSpec) -> String {
    let branch = source.reference.as_deref().unwrap_or("main");
    match source.path.as_deref() {
        Some(path) => format!("https://github.com/{}/tree/{branch}/{path}", source.repo),
        None => format!("https://github.com/{}/tree/{branch}", source.repo),
    }
}

fn set_menu(view: &mut WorkspacesView, menu: Option<String>, cx: &mut Context<WorkspacesView>) {
    if let Some(input) = view.skill_catalog_input.as_mut()
        && input.menu != menu
    {
        input.menu = menu;
        cx.notify();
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
    let input = input.as_ref().expect("open skill catalog input");
    let (query, menu) = (&input.query, input.menu.as_deref());
    let theme = cx.theme();
    let (foreground, muted, danger) = (theme.foreground, theme.muted_foreground, theme.danger);
    let (border, popover) = (theme.border, theme.popover);
    let viewport = window.viewport_size();
    let action = |button: Button, action: Action| {
        let folder = folder.clone();
        bind_button_action(button, cx, move |view, _, cx| {
            send(view, &folder, generation, action.clone(), cx)
        })
    };
    let management = &screen.management;
    let rows = screen
        .page
        .iter()
        .flat_map(|page| &page.skills)
        .map(|entry| {
            let selected = management
                .selected
                .as_ref()
                .filter(|selected| selected.id == entry.id);
            let installed = selected.is_some()
                && AgentProvider::ALL
                    .into_iter()
                    .any(|provider| management.target(&entry.id, provider).flatten().is_some());
            let updatable = selected.is_some_and(|selected| {
                AgentProvider::ALL
                    .into_iter()
                    .any(|provider| management.can_update(selected, provider))
            });
            let open = menu == Some(entry.id.as_str());
            let opening = {
                let (folder, id) = (folder.clone(), entry.id.clone());
                bind_button_action(
                    Button::new(format!("install-skill-{}", entry.id))
                        .small()
                        .label(if installed { "Agents" } else { "Install" })
                        .dropdown_caret(true)
                        .accessibility_label(format!(
                            "{} {}",
                            if installed { "Agents for" } else { "Install" },
                            entry.name
                        ))
                        .tooltip("Install for an agent in this workspace")
                        .selected(open)
                        .disabled(!screen.connected),
                    cx,
                    move |view, _, cx| {
                        let shown = view
                            .skill_catalog_input
                            .as_ref()
                            .and_then(|input| input.menu.as_deref())
                            == Some(id.as_str());
                        set_menu(view, (!shown).then(|| id.clone()), cx);
                        if !shown {
                            send(view, &folder, generation, Action::Manage(id.clone()), cx);
                        }
                    },
                )
            };
            let checklist = open.then(|| {
                let targets = AgentProvider::ALL.into_iter().map(|provider| {
                    let target = management.target(&entry.id, provider);
                    let on = target.flatten().is_some();
                    let working = management.busy.is_some()
                        && selected.is_some_and(|selected| selected.provider == Some(provider));
                    let row = Button::new(format!("skill-target-{}", provider.as_str()))
                        .ghost()
                        .small()
                        .w_full()
                        .justify_start()
                        .toggled(on)
                        .accessibility_label(provider.definition().display_name)
                        .tooltip(if on {
                            "Uninstall skill"
                        } else {
                            "Install skill"
                        })
                        .disabled(target.is_none() || working)
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(14.)).flex_none().when(on, |mark| {
                                    mark.child(design::icon(Glyph::Check).xsmall())
                                }))
                                .child(provider.definition().display_name),
                        );
                    match target {
                        Some(expected) => action(
                            row,
                            Action::Mutate {
                                id: entry.id.clone(),
                                provider,
                                operation: if on {
                                    MutationOperation::Remove
                                } else {
                                    MutationOperation::Install
                                },
                                expected: expected.cloned(),
                            },
                        ),
                        None => row,
                    }
                });
                let closing = cx.entity().downgrade();
                // A window-wide layer under the list closes it on any outside press.
                let backdrop = deferred(
                    anchored().position(gpui_kit::point(px(0.), px(0.))).child(
                        div()
                            .id("skill-install-for-backdrop")
                            .w(viewport.width)
                            .h(viewport.height)
                            .occlude()
                            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = closing.update(cx, |view, cx| set_menu(view, None, cx));
                            }),
                    ),
                )
                .with_priority(1);
                let list = deferred(
                    anchored().snap_to_window_with_margin(px(8.)).child(
                        div()
                            .id("skill-install-for")
                            .role(Role::Menu)
                            .aria_label("Install for")
                            .occlude()
                            .w(px(200.))
                            .p_1()
                            .flex()
                            .flex_col()
                            .rounded_md()
                            .border_1()
                            .border_color(border)
                            .bg(popover)
                            .shadow_md()
                            .text_xs()
                            .child(
                                div()
                                    .px_2()
                                    .pb_1()
                                    .text_color(muted)
                                    .font_medium()
                                    .child("Install for"),
                            )
                            .when(!management.trusted, |menu| {
                                menu.child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .text_color(muted)
                                        .child("Trust this workspace to install skills."),
                                )
                            })
                            .children(targets),
                    ),
                )
                .with_priority(2);
                [backdrop, list]
            });
            div()
                .id(format!("skill-{}", entry.id))
                .group("skill-row")
                .flex()
                .items_center()
                .gap_3()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .hover(|row| row.bg(theme.secondary))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap_1p5()
                        .child(
                            div()
                                .truncate()
                                .text_color(foreground)
                                .child(entry.name.clone()),
                        )
                        .when_some(entry.source.as_ref(), |row, source| {
                            row.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(source.repo.clone()),
                            )
                        })
                        .when_some(entry.stars.filter(|stars| *stars > 0), |row, stars| {
                            let shown = if stars > 999 {
                                format!("{}k★", (stars + 500) / 1000)
                            } else {
                                format!("{stars}★")
                            };
                            row.child(div().flex_none().text_xs().text_color(muted).child(shown))
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .when(updatable, |row| {
                            row.child(action(
                                design::icon_button(
                                    format!("update-skill-{}", entry.id),
                                    Glyph::RefreshCw,
                                    "Update installed copies from source",
                                )
                                .xsmall()
                                .disabled(management.busy.is_some()),
                                Action::UpdateAll {
                                    id: entry.id.clone(),
                                },
                            ))
                        })
                        .when_some(entry.source.as_ref(), |row, source| {
                            let url = source_url(source);
                            row.child(
                                design::icon_button(
                                    format!("github-skill-{}", entry.id),
                                    Glyph::ExternalLink,
                                    "Open skill on GitHub",
                                )
                                .xsmall()
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(opening)
                                .children(checklist.into_iter().flatten()),
                        ),
                )
        });
    let status = screen.status();
    // The footer belongs to the overlay (Electron `ListDialog` footer),
    // beside the catalog rather than in it.
    let footer = div()
        .flex_none()
        .flex()
        .justify_end()
        .px_2()
        .pt_2()
        .border_t_1()
        .border_color(border)
        .child(
            Button::new("add-skill-source")
                .ghost()
                .xsmall()
                .label("Add a skill source")
                .icon(design::icon(Glyph::ExternalLink))
                .tooltip("Suggest a missing skill for the catalog")
                .on_click(|_, _, cx| cx.open_url(SKILL_SOURCES_URL)),
        );
    let catalog = div()
        .id("workspace-skill-catalog")
        .aria_label("Skills catalog")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap_1()
        .text_sm()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_1()
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(query)
                            .id("skill-catalog-query")
                            .aria_label("Search skills"),
                    ),
                )
                .child(action(
                    design::icon_button(
                        "refresh-skill-catalog",
                        Glyph::RefreshCw,
                        "Refresh catalog",
                    )
                    .loading(screen.loading)
                    .disabled(!screen.connected || screen.loading),
                    Action::Refresh,
                ))
                .child({
                    let folder = folder.clone();
                    bind_button_action(
                        design::icon_button(
                            "skill-sources-settings",
                            Glyph::Settings2,
                            "Skill sources & settings",
                        ),
                        cx,
                        move |view, _, cx| {
                            view.toggle_skill_catalog(&folder, cx);
                            view.show_settings(&folder, Some(SettingsPage::Skills), cx);
                        },
                    )
                }),
        )
        .when_some(screen.notice().map(str::to_owned), |panel, notice| {
            panel.child(
                div()
                    .id("skill-catalog-error")
                    .role(Role::Alert)
                    .mx_2()
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_xs()
                    .text_color(danger)
                    .child(div().flex_1().child(notice))
                    .child(action(
                        design::icon_button(
                            "dismiss-skill-catalog-error",
                            Glyph::Close,
                            "Dismiss error",
                        )
                        .xsmall(),
                        Action::DismissError,
                    )),
            )
        })
        .child(
            div()
                .id("skill-catalog-results")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap_1()
                .pt_1()
                .pb_3()
                .overflow_y_scroll()
                .when_some(status, |list, status| {
                    list.child(
                        div()
                            .id("skill-catalog-status")
                            .role(Role::Label)
                            .aria_value(status.to_owned())
                            .px_4()
                            .py_6()
                            .text_center()
                            .text_color(muted)
                            .child(status.to_owned()),
                    )
                })
                .children(rows),
        );
    Some(
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(catalog)
            .child(footer)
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
