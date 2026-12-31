//! One open workspace: its owners, what serves a connection into it, the
//! drivers that keep it current and its ordered close. It binds no socket.
use crate::{
    BulkResources, BulkSession, DocumentGuard, DocumentService, DocumentTask, LocalClient,
    PresenceOwner, RuntimeEndpoint,
};
use std::{io, sync::Arc};
use tokio::task::JoinError;

type DocumentExit = Result<Result<(), cate_protocol::DocumentCommandError>, JoinError>;

pub(crate) struct Workspace {
    pub(crate) document: DocumentTask,
    pub(crate) resources: BulkResources,
    pub(crate) presence: PresenceOwner,
    pub(crate) files: Arc<crate::workspace::FileOwner>,
    pub(crate) browser_data: crate::browser_data_rpc::BrowserData,
    pub(crate) settings: crate::workspace::MachineSettings,
    /// It warned of the computer's unreadable settings file.
    told_of_settings: bool,
    pub(crate) terminals: Option<crate::terminal_sessions::TerminalOwner>,
    pub(crate) trust: crate::TrustOwner,
    pub(crate) screens: crate::screen_rpc::ScreenFeeds,
    /// The computer this workspace is on, and whether its host gave it, so
    /// that its login environment is the terminals' too.
    pub(crate) computer: crate::computer_agents::ComputerAgentsOwner,
    pub(crate) computer_hosted: bool,
    skills: Arc<crate::skills::Skills>,
    pub(crate) panel_registry: Option<cate_model::PanelRegistry>,
}

/// What the machine lends a workspace while it serves connections.
pub(crate) struct Hosting {
    pub(crate) runtime: crate::runtime_rpc::RuntimeUpdateService,
    pub(crate) direct: crate::direct_access_rpc::DirectAccessService,
    pub(crate) power: crate::workspace::PowerHandle,
    pub(crate) departures: crate::workspace::Departures,
    /// What `runtime.whenLeft` judges by.
    pub(crate) stops_when_idle: bool,
    pub(crate) server: bool,
    /// The machine serves it: stopping and updating are asked of the machine.
    pub(crate) machine_hosted: bool,
    pub(crate) github_credential: Option<Arc<crate::repository::pull_request::GitHubCredential>>,
    pub(crate) git_identity: Arc<crate::repository::GitIdentity>,
    pub(crate) browser_passwords: Option<Arc<crate::browser_passwords::PasswordStore>>,
}

/// Owned handles of the tasks that keep an open workspace current.
pub(crate) struct Drivers {
    text_buffers: crate::TextBuffers,
    files: Arc<crate::workspace::FileOwner>,
    skills: Arc<crate::skills::Skills>,
    trust: crate::TrustHandle,
    repository: Arc<crate::repository::RepositoryMonitor>,
    document: crate::DocumentHandle,
    checkout_clients: tokio::sync::watch::Receiver<usize>,
    sessions: Option<crate::TerminalSessions>,
    settings: crate::workspace::MachineSettings,
    notifications: crate::workspace_notifications::WorkspaceNotifications,
    told_of_settings: bool,
    /// Where pushes to paired devices go, and what they call this workspace.
    network: crate::direct_network::DirectNetwork,
    pushed: cate_protocol::push::PushWorkspace,
}

/// Why the drivers of a workspace ended; a healthy workspace never does.
#[derive(Default)]
pub(crate) struct Driven {
    pub(crate) failure: Option<io::Error>,
    pub(crate) document: Option<DocumentExit>,
}

/// What closing could not finish. Every owner was closed either way.
pub(crate) struct Closed {
    pub(crate) owners: io::Result<()>,
    pub(crate) document: io::Result<()>,
}

impl Workspace {
    /// Skills are read with the GitHub sign-in of this computer too.
    pub(crate) fn set_computer(&mut self, computer: crate::computer_agents::ComputerAgentsOwner) {
        self.skills.use_account(computer.clone());
        self.computer = computer;
    }

    /// Restore the document and security records behind an acquired endpoint.
    pub(crate) async fn open(
        endpoint: RuntimeEndpoint,
        guard: Arc<dyn DocumentGuard>,
        text: crate::TextBufferOptions,
        git_silence: Option<std::time::Duration>,
        bundled_skills: Arc<crate::skills::Bundled>,
        github_stand_in: Option<u16>,
        machine_settings: Option<crate::workspace::MachineSettings>,
    ) -> io::Result<Self> {
        // Hold writer admission through the cleanup, including if startup is canceled.
        let endpoint = tokio::task::spawn_blocking(move || {
            let directory = endpoint.paths().directory();
            cate_foundation::remove_stale_state_temporaries(directory).map_err(io::Error::other)?;
            crate::repository::cleanup_signing_stages(directory)?;
            Ok::<_, io::Error>(endpoint)
        })
        .await
        .map_err(io::Error::other)??;
        let document = endpoint
            .start_document(guard)
            .await
            .map_err(io::Error::other)?;
        let startup = async {
            let resources = document.endpoint.clone().open_bulk_resources()?;
            let presence = document
                .endpoint
                .clone()
                .open_presence()
                .map_err(io::Error::other)?;
            let files = crate::workspace::FileOwner::open(document.endpoint.clone(), text).await?;
            files.tell(&document.notifications);
            // Alone in its process, the workspace's directory is the
            // computer's.
            let settings = match machine_settings {
                Some(settings) => settings,
                None => {
                    let endpoint = &document.endpoint;
                    crate::workspace::MachineSettings::open(
                        endpoint.paths().directory(),
                        endpoint.epoch().clone(),
                    )
                    .await?
                }
            };
            let told = settings.tell(&document.notifications);
            let trust = document
                .endpoint
                .clone()
                .open_trust(settings.view())
                .await?;
            if let Some(silence) = git_silence {
                trust.handle().set_git_silence(silence);
            }
            trust
                .handle()
                .recover_worktree_document(&document.handle)
                .await;
            let skills = crate::skills::Skills::new(
                document.endpoint.epoch().clone(),
                trust.handle(),
                document.handle.clone(),
                settings.view(),
                bundled_skills,
                github_stand_in,
            )?;
            let prompted: std::sync::Weak<crate::skills::Skills> = Arc::downgrade(&skills);
            trust.handle().set_prompt_skills(prompted);
            trust.handle().connect_agents(document.handle.clone());
            Ok::<_, io::Error>((resources, presence, files, trust, (settings, told), skills))
        }
        .await;
        match startup {
            Ok((resources, presence, files, trust, (settings, told), skills)) => Ok(Self {
                computer: crate::computer_agents::ComputerAgentsOwner::of(
                    document.endpoint.epoch().clone(),
                    None,
                    None,
                    None,
                ),
                computer_hosted: false,
                skills,
                screens: crate::screen_rpc::ScreenFeeds::new(trust.handle()),
                terminals: None,
                panel_registry: None,
                trust,
                files,
                settings,
                told_of_settings: told,
                browser_data: crate::browser_data_rpc::BrowserData::new(
                    document.endpoint.clone(),
                    document.handle.clone(),
                ),
                presence,
                document,
                resources,
            }),
            Err(error) => {
                // Even failed security startup must drain the document owner
                // before allowing another process to acquire this endpoint.
                let shutdown = document.handle.shutdown().await;
                let joined = document.task.await;
                shutdown.map_err(document_error)?;
                joined.map_err(io::Error::other)?.map_err(document_error)?;
                Err(error)
            }
        }
    }

    fn sessions(&self) -> Option<crate::TerminalSessions> {
        self.terminals.as_ref().map(|owner| owner.0.clone())
    }

    /// What admits a `cate` caller of this workspace.
    pub(crate) fn callers(&self) -> crate::caller_rpc::CallerAdmission {
        crate::caller_rpc::CallerAdmission::new(
            self.trust.handle(),
            self.document.handle.clone(),
            self.presence.clone(),
            self.sessions(),
            Some(self.browser_data.page_operations()),
            self.files.text_buffers(),
            self.skills.clone(),
            self.document.notifications.clone(),
        )
    }

    /// The service of each connection into this workspace, and the drivers
    /// that keep it current.
    pub(crate) fn serving(
        &self,
        hosting: Hosting,
        checkout_clients: tokio::sync::watch::Receiver<usize>,
    ) -> (
        impl Fn(Option<LocalClient>, Option<BulkSession>) -> Arc<WorkspaceService>
        + Send
        + Sync
        + 'static,
        Drivers,
    ) {
        let endpoint = &self.document.endpoint;
        let service_sessions = self.sessions();
        let repository = Arc::new(
            crate::repository::RepositoryMonitor::new(endpoint.epoch().clone())
                .with_sessions(service_sessions.clone()),
        );
        let drivers = Drivers {
            text_buffers: self.files.text_buffers(),
            files: self.files.clone(),
            skills: self.skills.clone(),
            trust: self.trust.handle(),
            repository: repository.clone(),
            document: self.document.handle.clone(),
            checkout_clients,
            sessions: service_sessions.clone(),
            settings: self.settings.clone(),
            notifications: self.document.notifications.clone(),
            told_of_settings: self.told_of_settings,
            network: hosting.direct.network.clone(),
            pushed: cate_protocol::push::PushWorkspace {
                id: endpoint.paths().runtime_id().to_owned(),
                name: endpoint
                    .paths()
                    .workspace()
                    .file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            },
        };
        let service_computer = self.computer.clone();
        let Hosting {
            runtime: service_runtime,
            direct: service_direct,
            power: service_power,
            departures,
            stops_when_idle,
            server,
            machine_hosted,
            github_credential,
            git_identity,
            browser_passwords,
        } = hosting;
        let skills = self.skills.clone();
        self.browser_data
            .page_operations()
            .keep_passwords(browser_passwords.clone());
        let service_document = self.document.handle.clone();
        let notifications = self.document.notifications.clone();
        let leaving_processes = self.trust.handle().process_lifetime();
        let settings = self.settings.clone();
        let screens = self.screens.clone();
        let service_presence = self.presence.clone();
        let service_browser_data = self.browser_data.clone();
        let service_trust = self.trust.handle();
        let files = self.files.clone();
        let workspace_folder = endpoint
            .paths()
            .workspace()
            .to_str()
            .filter(|path| cate_protocol::machine_folders::canonical_machine_path(path))
            .map(str::to_owned);
        let machine = crate::workspace::this_machine();
        let checkout_root = endpoint.paths().workspace().to_path_buf();
        let factory = move |client: Option<LocalClient>, scope: Option<BulkSession>| {
            let scope = scope.map(Arc::new);
            let viewer_connection = service_trust.holders().connect();
            let browser_data = service_browser_data.service(scope.clone(), client.as_ref());
            let document = match &scope {
                Some(scope) => {
                    DocumentService::with_shared_bulk(service_document.clone(), scope.clone())
                }
                None => DocumentService::new(service_document.clone()),
            }
            .with_page_titles(browser_data.title_access());
            Arc::new(WorkspaceService {
                machine_hosted,
                computer: service_computer.clone(),
                workspace_folder: workspace_folder.clone(),
                machine: machine.clone(),
                tunnel_scope: scope.clone(),
                direct: crate::direct_access_rpc::DirectAccessService {
                    host_local: client.as_ref().is_some_and(crate::LocalClient::host_local),
                    device: client.as_ref().map(|client| client.device_id().to_owned()),
                    ..service_direct.clone()
                },
                runtime: service_runtime.clone(),
                leaving: crate::runtime_rpc::LeavingService {
                    client: client.as_ref().map(|client| departures.connected(client)),
                    stops_when_idle,
                    server,
                    trust: service_trust.clone(),
                    document: service_document.clone(),
                    processes: leaving_processes.clone(),
                    power: service_power.subscribe(),
                },
                settings: settings.clone(),
                power: service_power.clone(),
                screens: screens.service(
                    scope.clone(),
                    viewer_connection,
                    client.as_ref().map(crate::LocalClient::holder),
                ),
                terminals: crate::terminal_rpc::TerminalService::with_sessions(
                    service_trust.clone(),
                    client.is_some(),
                    service_sessions.clone(),
                    scope.clone(),
                    viewer_connection,
                ),
                trust: crate::trust_rpc::TrustService::new(
                    service_trust.clone(),
                    service_document.clone(),
                    service_sessions.clone(),
                    files.text_buffers(),
                ),
                agents: crate::agent_client::AgentClientService::new(
                    service_trust.clone(),
                    service_document.clone(),
                    service_sessions.clone(),
                    scope.clone(),
                    client.is_some(),
                    checkout_root.clone(),
                ),
                project_trust: service_trust.clone(),
                github_credential: github_credential.clone(),
                git_identity: Arc::clone(&git_identity),
                repository: repository.clone(),
                github: crate::repository::github::GitHubService::new(
                    service_sessions.clone(),
                    service_computer.clone(),
                ),
                notifications: notifications.service(),
                browser_data,
                passwords: crate::browser_passwords::PasswordService::new(
                    browser_passwords.clone(),
                    client.as_ref(),
                ),
                skills: skills.clone(),
                files: crate::file_rpc::FileService::new(
                    files.clone(),
                    scope.clone(),
                    client.as_ref(),
                    service_trust.clone(),
                    service_sessions.clone(),
                ),
                presence: crate::presence_rpc::PresenceService::new(&service_presence, client),
                document,
            })
        };
        (factory, drivers)
    }

    /// End every session and process of this workspace and write its state.
    /// Call once no connection serves it; the process may live on. One owner
    /// that fails to close never keeps the next one open.
    pub(crate) async fn close(self, finished: Option<DocumentExit>) -> Closed {
        let Self {
            document,
            resources,
            presence,
            files,
            browser_data,
            settings: _,
            told_of_settings: _,
            terminals,
            trust,
            screens: _,
            computer: _,
            computer_hosted: _,
            skills: _,
            panel_registry: _,
        } = self;
        let DocumentTask { handle, task, .. } = document;
        drop(terminals);
        browser_data.drain().await;
        files.text_buffers().shutdown().await;
        let presence_stopped = presence.shutdown();
        let trust_stopped = trust.shutdown().await;
        let resources_stopped = resources.shutdown().await;
        let stopped = if finished.is_none() {
            handle.shutdown().await
        } else {
            Ok(())
        };
        let joined = match finished {
            Some(result) => result,
            None => task.await,
        };
        Closed {
            owners: presence_stopped
                .map_err(io::Error::other)
                .and(trust_stopped.map_err(io::Error::other))
                .and(resources_stopped.map_err(io::Error::other)),
            document: stopped
                .map_err(document_error)
                .and_then(|()| joined.map_err(io::Error::other)?.map_err(document_error)),
        }
    }
}

impl Drivers {
    /// Run until a driver or the document owner ends.
    pub(crate) async fn run(
        self,
        task: &mut tokio::task::JoinHandle<Result<(), cate_protocol::DocumentCommandError>>,
    ) -> Driven {
        let Self {
            text_buffers,
            files,
            skills,
            trust,
            repository,
            document,
            checkout_clients,
            sessions,
            settings,
            notifications,
            told_of_settings,
            network,
            pushed,
        } = self;
        let settings_view = settings.view();
        let warned = notifications.watch();
        let mut driven = Driven::default();
        tokio::select! {
            () = text_buffers.drive_disk() => {},
            () = files.drive_disk_watches() => {},
            () = skills.drive() => {},
            () = files.drive_pages(trust.clone()) => {},
            () = async {
                // Without terminals nothing here could use a checkout.
                match &sessions {
                    Some(_) => repository
                        .drive_checkouts(trust.clone(), document.clone(), checkout_clients)
                        .await,
                    None => std::future::pending().await,
                }
            } => {},
            () = follow_settings(settings_view, trust.clone()) => {},
            () = settings.follow_unreadable(notifications, told_of_settings) => {},
            result = trust.drive_processes() => { driven.failure = result.err().map(io::Error::other); },
            () = trust.drive_agent_captions(document.clone()) => {},
            () = trust.drive_pending_context(document.clone()) => {},
            () = trust.drive_connected_editors(document.clone(), text_buffers.clone()) => {},
            () = crate::editor_drafts::drive(
                trust.workspace_root().to_owned(),
                document.clone(),
                text_buffers.clone(),
            ) => {},
            () = trust.drive_edit_captures(sessions.clone(), document.clone()) => {},
            () = async {
                match &sessions {
                    Some(sessions) => sessions.drive_continuations().await,
                    None => std::future::pending().await,
                }
            } => {},
            () = crate::push::follow_warnings(warned, network.clone(), pushed.clone()) => {},
            () = async {
                match &sessions {
                    Some(sessions) => {
                        crate::push::follow_agents(
                            trust.clone(),
                            sessions.clone(),
                            network,
                            pushed,
                        )
                        .await;
                        // Nothing more to push; the workspace goes on.
                        std::future::pending().await
                    }
                    None => std::future::pending().await,
                }
            } => {},
            result = task => { driven.document = Some(result); },
        }
        driven
    }
}

/// Act on changed settings: agents observe the Cate API policy. Admission
/// reads the policy on demand, so other policy changes take no trust worker.
async fn follow_settings(mut settings: crate::workspace::SettingsView, trust: crate::TrustHandle) {
    let mut policy = settings.cli_policy();
    while settings.changed().await.is_ok() {
        let next = settings.cli_policy();
        if next != policy {
            policy = next;
            trust.cli_policy_changed();
        }
    }
    std::future::pending().await
}

pub(crate) fn document_error(error: cate_protocol::DocumentCommandError) -> io::Error {
    io::Error::other(format!("document owner failed: {error:?}"))
}

pub(crate) struct WorkspaceService {
    machine_hosted: bool,
    workspace_folder: Option<String>,
    machine: cate_protocol::runtime_rpc::RuntimeMachine,
    tunnel_scope: Option<Arc<BulkSession>>,
    direct: crate::direct_access_rpc::DirectAccessService,
    runtime: crate::runtime_rpc::RuntimeUpdateService,
    leaving: crate::runtime_rpc::LeavingService,
    settings: crate::workspace::MachineSettings,
    computer: crate::computer_agents::ComputerAgentsOwner,
    power: crate::workspace::PowerHandle,
    terminals: crate::terminal_rpc::TerminalService,
    screens: crate::screen_rpc::ScreenService,
    trust: crate::trust_rpc::TrustService,
    agents: crate::agent_client::AgentClientService,
    project_trust: crate::TrustHandle,
    github_credential: Option<Arc<crate::repository::pull_request::GitHubCredential>>,
    git_identity: Arc<crate::repository::GitIdentity>,
    repository: Arc<crate::repository::RepositoryMonitor>,
    github: crate::repository::github::GitHubService,
    notifications: crate::workspace_notifications::NotificationService,
    browser_data: crate::browser_data_rpc::BrowserDataService,
    passwords: crate::browser_passwords::PasswordService,
    skills: Arc<crate::skills::Skills>,
    document: DocumentService,
    presence: crate::presence_rpc::PresenceService,
    files: crate::file_rpc::FileService,
}
impl cate_transport::RpcService for WorkspaceService {
    fn methods(&self) -> &'static [cate_protocol::MethodSpec] {
        cate_protocol::workspace_rpc::METHODS
    }
    async fn respond(&self, request: cate_transport::RpcRequest) -> cate_transport::RpcResponse {
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::COMMIT_IDLE_UPDATE
                | cate_protocol::runtime_rpc::COMMIT_CONFIRMED_UPDATE
                | cate_protocol::runtime_rpc::COMMIT_IDLE_STOP
                | cate_protocol::runtime_rpc::COMMIT_CONFIRMED_STOP
                | cate_protocol::runtime_rpc::COMMIT_IDLE_REPAIR
                | cate_protocol::runtime_rpc::COMMIT_CONFIRMED_REPAIR
        ) {
            if self.machine_hosted {
                return cate_protocol::Reply::Error(cate_protocol::RpcError {
                    code: cate_protocol::RpcErrorCode::Unauthorized,
                    message: "stopping and updating are asked of the machine".into(),
                })
                .into();
            }
            self.runtime.commit(request).await
        } else {
            self.call(request).await.into()
        }
    }
    async fn call(&self, request: cate_transport::RpcRequest) -> cate_protocol::Reply {
        if request.method == cate_protocol::tunnel_rpc::OPEN {
            return crate::server::open_tunnel(self.tunnel_scope.as_deref(), request.params);
        }
        if request.method == cate_protocol::runtime_rpc::WORKSPACE_LOCATION {
            use cate_protocol::{
                Reply, RpcError, RpcErrorCode, RpcMethod, runtime_rpc::WorkspaceLocation,
            };
            return match WorkspaceLocation::decode_params(request.params) {
                Ok(()) => WorkspaceLocation::reply(&self.workspace_folder)
                    .expect("workspace location serializes"),
                Err(_) => Reply::Error(RpcError {
                    code: RpcErrorCode::InvalidRequest,
                    message: "invalid RPC parameters".into(),
                }),
            };
        }
        if request.method == cate_protocol::runtime_rpc::MACHINE {
            use cate_protocol::{RpcMethod, runtime_rpc::Machine};
            return match cate_protocol::runtime_rpc::Call::decode(request.method, request.params) {
                Ok(_) => Machine::reply(&self.machine).expect("machine serializes"),
                Err(error) => cate_protocol::Reply::Error(error),
            };
        }
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::DIRECT_NETWORK
                | cate_protocol::runtime_rpc::SET_DIRECT_NETWORK
                | cate_protocol::runtime_rpc::DIRECT_ACCESS
                | cate_protocol::runtime_rpc::INVITE_DIRECT_DEVICE
                | cate_protocol::runtime_rpc::CANCEL_DIRECT_INVITATION
                | cate_protocol::runtime_rpc::REVOKE_DIRECT_DEVICE
                | cate_protocol::runtime_rpc::DEVICE_PUSH_STATUS
                | cate_protocol::runtime_rpc::REGISTER_DEVICE_PUSH
                | cate_protocol::runtime_rpc::UNREGISTER_DEVICE_PUSH
        ) {
            return self.direct.call(request).await;
        }
        if crate::computer_agents::serves(request.method) {
            // An install or sign-in that just ended here counts for the answer.
            if let Some(sessions) = self.github.sessions() {
                let _ = sessions.settle_setups();
            }
            return self.computer.call(request).await;
        }
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::POWER_STATUS
                | cate_protocol::runtime_rpc::POLL_POWER_STATUS
                | cate_protocol::runtime_rpc::SET_KEEP_AWAKE
                | cate_protocol::runtime_rpc::SET_KEEP_SCREEN_ON
                | cate_protocol::runtime_rpc::SET_LID
        ) {
            return self.power.call(request).await;
        }
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::WHEN_LEFT | cate_protocol::runtime_rpc::LEAVE
        ) {
            return self.leaving.call(request).await;
        }
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::MACHINE_SETTINGS
                | cate_protocol::runtime_rpc::SET_MACHINE_SETTING
                | cate_protocol::runtime_rpc::POLL_MACHINE_SETTINGS
        ) {
            return self.settings.call(request).await;
        }
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::UPDATE_READINESS
                | cate_protocol::runtime_rpc::REPAIR_READINESS
                | cate_protocol::runtime_rpc::STOP_READINESS
        ) {
            self.runtime.call(request)
        } else if cate_protocol::terminal_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.terminals.call(request).await
        } else if cate_protocol::screen_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.screens.call(request).await
        } else if cate_protocol::presence_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.presence.call(request).await
        } else if cate_protocol::file_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.files.call(request).await
        } else if cate_protocol::trust_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            // On the heap, as the next one: their states are too large to
            // lie in every request's future.
            Box::pin(self.trust.call(request)).await
        } else if crate::agent_client::AgentClientService::serves(request.method) {
            self.agents.call(request.method, request.params).await
        } else if cate_protocol::agent_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            Box::pin(self.trust.agent_policy(request)).await
        } else if cate_protocol::skill_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.skills.call(request).await
        } else if cate_protocol::repository_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            crate::repository::call(
                &self.project_trust,
                self.document.handle(),
                &self.repository,
                crate::repository::HostGit {
                    credential: self.github_credential.as_ref(),
                    identity: &self.git_identity,
                    sessions: self.github.sessions(),
                },
                self.files.text_buffers(),
                request,
            )
            .await
        } else if cate_protocol::github_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.github.call(request).await
        } else if cate_protocol::notification_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.notifications.call(request).await
        } else if cate_protocol::browser_data_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.browser_data.call(request).await
        } else if cate_protocol::browser_history_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.browser_data.history(request).await
        } else if cate_protocol::browser_password_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.passwords.call(request).await
        } else {
            self.document.call(request).await
        }
    }
}
