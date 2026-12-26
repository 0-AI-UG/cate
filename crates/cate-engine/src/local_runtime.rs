use crate::{
    BulkResources, BulkSession, DocumentGuard, DocumentService, DocumentTask, EngineConfig,
    LocalDeviceRegistry, LocalServeReport, PresenceOwner, RuntimeEndpoint,
};
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::time::{Instant, sleep_until};

/// How long the runtime waits once its last client left on purpose: a beat
/// that lets a window closing with others settle.
const LEFT_GRACE: Duration = Duration::from_secs(2);

/// Explicit local composition. The caller supplies real mutation guards and
/// shutdown; construction alone neither acquires an endpoint nor starts work.
pub struct LocalRuntime {
    resume_stop: Option<cate_model::EpochId>,
    direct: crate::direct_network::DirectNetworkOwner,
    direct_state: crate::direct_network::DirectNetwork,
    document: DocumentTask,
    devices: LocalDeviceRegistry,
    resources: BulkResources,
    presence: PresenceOwner,
    files: Arc<crate::workspace::FileOwner>,
    github_credential: Option<Arc<crate::repository::pull_request::GitHubCredential>>,
    git_identity: Arc<crate::repository::GitIdentity>,
    browser_data: crate::browser_data_rpc::BrowserData,
    browser_passwords: Option<Arc<crate::browser_passwords::PasswordStore>>,
    bundled_skills: Arc<crate::skill_catalog::BundledSkills>,
    lifetime: crate::workspace::LifetimeSettings,
    settings: crate::workspace::WorkspaceSettings,
    terminals: Option<crate::terminal_sessions::TerminalOwner>,
    trust: crate::TrustOwner,
    screens: crate::screen_rpc::ScreenFeeds,
    panel_registry: Option<cate_model::PanelRegistry>,
}
impl EngineConfig {
    /// Compose real terminal panel guards/sessions. Restoration creates idle
    /// metadata only; callers explicitly launch through the native session port.
    pub async fn start_local_terminals(&self) -> io::Result<LocalRuntime> {
        self.start_terminals(None, None).await
    }
    pub async fn start_local_terminals_with_shell(
        &self,
        profile: crate::TerminalShellProfile,
    ) -> io::Result<LocalRuntime> {
        let shell = profile.resolve().map_err(io::Error::other)?;
        self.start_terminals(Some(shell), None).await
    }
    pub async fn start_local_terminals_resuming(
        &self,
        profile: Option<crate::TerminalShellProfile>,
        epoch: cate_model::EpochId,
    ) -> io::Result<LocalRuntime> {
        let shell = profile
            .map(|profile| profile.resolve())
            .transpose()
            .map_err(io::Error::other)?;
        self.start_terminals(shell, Some(epoch)).await
    }

    async fn start_terminals(
        &self,
        shell: Option<crate::terminal_shell::ResolvedTerminalShell>,
        resume_stop: Option<cate_model::EpochId>,
    ) -> io::Result<LocalRuntime> {
        let sessions = crate::TerminalSessions::with_shell(shell);
        let editors = crate::panels::EditorFile::default();
        let guard =
            crate::PanelDocumentGuard::with_workspace_panels(sessions.clone(), editors.clone())
                .map_err(io::Error::other)?;
        let registry = guard.definitions().clone();
        let mut runtime = self
            .start_local_for(
                Arc::new(guard),
                crate::TextBufferOptions::default(),
                resume_stop,
            )
            .await?;
        let snapshot = match runtime.document.handle.snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let trust = runtime.trust.shutdown().await;
                let stopped = runtime.document.handle.shutdown().await;
                let joined = runtime.document.task.await;
                trust.map_err(io::Error::other)?;
                stopped.map_err(document_error)?;
                joined.map_err(io::Error::other)?.map_err(document_error)?;
                return Err(document_error(error));
            }
        };
        sessions.bind(runtime.trust(), &snapshot.document);
        editors.bind(
            runtime.text_buffers(),
            runtime.endpoint().paths().workspace().to_owned(),
        );
        sessions.bind_document_handle(runtime.document.handle.clone());
        runtime.terminals = Some(crate::terminal_sessions::TerminalOwner(sessions));
        runtime.panel_registry = Some(registry);
        Ok(runtime)
    }

    /// Restore the document and security records before allowing dispatch.
    pub async fn start_local(&self, guard: Arc<dyn DocumentGuard>) -> io::Result<LocalRuntime> {
        self.start_local_with_text_options(guard, crate::TextBufferOptions::default())
            .await
    }
    pub async fn start_local_with_text_options(
        &self,
        guard: Arc<dyn DocumentGuard>,
        text: crate::TextBufferOptions,
    ) -> io::Result<LocalRuntime> {
        self.start_local_for(guard, text, None).await
    }

    async fn start_local_for(
        &self,
        guard: Arc<dyn DocumentGuard>,
        text: crate::TextBufferOptions,
        resume_stop: Option<cate_model::EpochId>,
    ) -> io::Result<LocalRuntime> {
        if !text.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid text buffer limits",
            ));
        }
        let bundled_skills = Arc::new(
            crate::skill_catalog::BundledSkills::open(self.bundled_skill_root.clone()).await?,
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let endpoint = loop {
            match self.acquire_local_endpoint_for(&crate::OsEpochSource, resume_stop.as_ref()) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(error);
                    }
                    sleep_until(deadline.min(now + Duration::from_millis(25))).await;
                }
                outcome => break outcome?,
            }
        };
        // Hold writer admission through the cleanup, including if startup is canceled.
        let (endpoint, git_identity) = tokio::task::spawn_blocking(move || {
            let directory = endpoint.paths().directory();
            cate_foundation::remove_stale_state_temporaries(directory).map_err(io::Error::other)?;
            crate::repository::cleanup_signing_stages(directory)?;
            let device_directory = endpoint.paths().data_root().join("device");
            let git_identity = Arc::new(crate::repository::GitIdentity::load(&device_directory));
            Ok::<_, io::Error>((endpoint, git_identity))
        })
        .await
        .map_err(io::Error::other)??;
        let document = endpoint
            .start_document(guard)
            .await
            .map_err(io::Error::other)?;
        let startup = async {
            let resources = document.endpoint.clone().open_bulk_resources()?;
            let devices = document
                .endpoint
                .clone()
                .open_local_devices()
                .await
                .map_err(io::Error::other)?;
            let presence = document
                .endpoint
                .clone()
                .open_presence()
                .map_err(io::Error::other)?;
            let files = crate::workspace::FileOwner::open(document.endpoint.clone(), text).await?;
            let lifetime =
                crate::workspace::LifetimeSettings::open(document.endpoint.clone()).await?;
            let settings = crate::workspace::WorkspaceSettings::open_reporting(
                document.endpoint.clone(),
                document.notifications.clone(),
            )
            .await?;
            let trust = document
                .endpoint
                .clone()
                .open_trust(settings.view())
                .await?;
            if let Some(silence) = self.git_silence {
                trust.handle().set_git_silence(silence);
            }
            trust
                .handle()
                .recover_worktree_document(&document.handle)
                .await;
            bundled_skills.reconcile(&trust.handle()).await;
            Ok::<_, io::Error>((
                devices, resources, presence, files, trust, lifetime, settings,
            ))
        }
        .await;
        match startup {
            Ok((devices, resources, presence, files, trust, lifetime, settings)) => {
                let (direct, direct_state) = crate::direct_network::DirectNetworkOwner::open(
                    document.endpoint.clone(),
                    devices.clone(),
                )
                .await;
                Ok(LocalRuntime {
                    resume_stop,
                    direct,
                    direct_state,
                    screens: crate::screen_rpc::ScreenFeeds::new(trust.handle()),
                    terminals: None,
                    panel_registry: None,
                    trust,
                    files,
                    github_credential: self.github_credential.clone(),
                    git_identity,
                    lifetime,
                    settings,
                    browser_data: crate::browser_data_rpc::BrowserData::new(
                        document.endpoint.clone(),
                        document.handle.clone(),
                    ),
                    browser_passwords: self.browser_passwords.clone(),
                    bundled_skills,
                    presence,
                    document,
                    devices,
                    resources,
                })
            }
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
}
impl LocalRuntime {
    /// Bind an explicit direct endpoint with the supplied runtime identity and
    /// this workspace's durable grants for the current process.
    pub async fn configure_direct(
        &mut self,
        address: std::net::SocketAddr,
        identity: &cate_transport::DirectIdentity,
    ) -> io::Result<crate::DirectRuntimeAccess> {
        self.direct.configure_manual(address, Some(identity)).await
    }

    /// Bind a manual listener with the workspace's private, durable identity.
    pub async fn configure_manual_direct(
        &mut self,
        address: std::net::SocketAddr,
    ) -> io::Result<crate::DirectRuntimeAccess> {
        self.direct.configure_manual(address, None).await
    }

    /// Address published in the process readiness record, if Direct is active.
    pub fn direct_address(&self) -> Option<std::net::SocketAddr> {
        self.direct_state.snapshot(false).bound
    }

    /// Bind the provider catalog before handing the runtime to the server.
    pub fn configure_agent_launches(
        &mut self,
        profiles: std::collections::BTreeMap<cate_model::AgentProvider, crate::AgentLaunchProfile>,
    ) -> Result<(), crate::TerminalSessionError> {
        self.terminals
            .as_ref()
            .ok_or(crate::TerminalSessionError::NotReady)?
            .0
            .configure_agent_launches(profiles)
    }
    /// Without a host catalog, offer installed provider CLIs found on the
    /// terminal shell's PATH. `hook_bridge` is the Cate CLI shipped beside the engine.
    pub fn enable_agent_discovery(
        &mut self,
        hook_bridge: Option<std::path::PathBuf>,
    ) -> Result<(), crate::TerminalSessionError> {
        self.terminals
            .as_ref()
            .ok_or(crate::TerminalSessionError::NotReady)?
            .0
            .enable_agent_discovery(hook_bridge)
    }
    /// A shell follows every command and agent that ends, as in Electron.
    pub fn continue_terminals(&self) {
        if let Some(terminals) = &self.terminals {
            terminals.0.continue_automatically();
        }
    }
    /// Price agent usage with public model rates, downloaded once a day.
    pub fn enable_model_rates(&self) {
        self.trust().enable_model_rates();
    }
    /// Clear an exact deliberate stop after restoration and before readiness.
    pub async fn complete_explicit_start(&mut self) -> io::Result<()> {
        let Some(epoch) = self.resume_stop.clone() else {
            return Ok(());
        };
        let endpoint = self.document.endpoint.clone();
        tokio::task::spawn_blocking(move || {
            cate_foundation::clear_workspace_stop(endpoint.paths(), &epoch)
        })
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
        self.resume_stop = None;
        Ok(())
    }

    pub fn panel_definitions(&self) -> Option<&cate_model::PanelRegistry> {
        self.panel_registry.as_ref()
    }

    /// Open a historical reader for the configured Codex store and current
    /// trusted workspace. Provider paths come from the runtime configuration.
    pub async fn historical_codex_usage(
        &self,
    ) -> Result<crate::TrustedHistoricalCodexUsage, cate_protocol::RpcError> {
        self.trust()
            .open_configured_historical_codex_usage(
                &self.document.handle,
                self.terminals.as_ref().map(|owner| &owner.0),
            )
            .await
    }

    pub fn text_buffers(&self) -> crate::TextBuffers {
        self.files.text_buffers()
    }

    pub fn terminal_sessions(&self) -> Option<crate::TerminalSessions> {
        self.terminals.as_ref().map(|owner| owner.0.clone())
    }

    pub fn screen_feed_monitor(&self) -> crate::ScreenFeedMonitor {
        self.screens.monitor()
    }
    pub fn trust(&self) -> crate::TrustHandle {
        self.trust.handle()
    }
    pub fn endpoint(&self) -> &Arc<RuntimeEndpoint> {
        &self.document.endpoint
    }
    pub fn document_handle(&self) -> &crate::DocumentHandle {
        &self.document.handle
    }
    /// Stop peers/admission first, then flush/join the document owner. Owner
    /// failure also stops serving; a live socket must not mask a dead owner.
    pub async fn serve(self, shutdown: impl Future<Output = ()>) -> io::Result<LocalServeReport> {
        self.serve_with_idle(shutdown, None).await
    }
    /// No client plus no retaining work uses a full grace period, or
    /// `LEFT_GRACE` when the last client left on purpose. This local
    /// composition counts registered trusted children and open text buffers as
    /// retaining work. Panel
    /// sessions and other background resource owners still need integration.
    pub async fn serve_with_idle(
        mut self,
        shutdown: impl Future<Output = ()>,
        idle_grace: Option<Duration>,
    ) -> io::Result<LocalServeReport> {
        if idle_grace.is_some_and(|grace| {
            grace.is_zero() || tokio::time::Instant::now().checked_add(grace).is_none()
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid idle grace",
            ));
        }
        self.complete_explicit_start().await?;
        if let Some(terminals) = &self.terminals {
            terminals.0.recover_agents().await;
        }
        let Self {
            document,
            devices,
            resources,
            presence,
            files,
            github_credential,
            git_identity,
            browser_data,
            browser_passwords,
            bundled_skills,
            lifetime,
            settings,
            trust,
            screens,
            terminals,
            panel_registry: _,
            resume_stop: _,
            direct,
            direct_state,
        } = self;
        let text_buffers = files.text_buffers();
        let watched_files = files.clone();
        let watched_skills = bundled_skills.clone();
        let skill_trust = trust.handle();
        let mut text_activity = text_buffers.activity();
        let checkout_clients = resources.session_activity().map_err(io::Error::other)?;
        let mut activity = resources.session_activity().map_err(io::Error::other)?;
        let idle_trust = trust.handle();
        let process_activity = idle_trust.process_activity();
        let mut process_lifetime = idle_trust.process_lifetime();
        let reaper_trust = trust.handle();
        let caption_trust = trust.handle();
        let caption_document = document.handle.clone();
        let context_trust = trust.handle();
        let context_document = document.handle.clone();
        let capture_trust = trust.handle();
        let captured_document = document.handle.clone();
        let admission = crate::runtime_rpc::StopAdmission {
            resources: resources.clone(),
            processes: idle_trust,
            text: text_buffers.clone(),
        };
        let (update_shutdown, mut update_requested) = tokio::sync::watch::channel(None);
        let service_runtime = crate::runtime_rpc::RuntimeUpdateService {
            epoch: document.endpoint.epoch().clone(),
            paths: document.endpoint.paths().clone(),
            connections: activity.clone(),
            processes: process_activity,
            buffers: text_activity.clone(),
            admission: admission.clone(),
            document: document.handle.clone(),
            shutdown: update_shutdown,
        };
        let service_lifetime = lifetime.clone();
        let watched_settings = settings.clone();
        let settings_view = settings.view();
        let policy_trust = trust.handle();
        let policy_skills = bundled_skills.clone();
        let watched_lifetime = lifetime.clone();
        let mut lifetime_state = lifetime.subscribe();
        let power = crate::workspace::PowerOwner::start(
            document.endpoint.epoch().clone(),
            process_lifetime.clone(),
            presence.clone(),
            lifetime_state.clone(),
        );
        let service_power = power.handle();
        let mut power_state = service_power.subscribe();
        let departures = crate::workspace::Departures::new();
        let mut left_on_purpose = departures.left_on_purpose();
        let leaving_lifetime = lifetime.subscribe();
        let leaving_processes = process_lifetime.clone();
        let idle = async move {
            let Some(grace) = idle_grace else {
                return std::future::pending::<io::Result<()>>().await;
            };
            loop {
                let count = *activity.borrow_and_update();
                let left = *left_on_purpose.borrow_and_update();
                // Unsaved texts are recovered on the next start, so they
                // hold only a runtime whose clients dropped.
                let buffers = *text_activity.borrow_and_update() != 0 && !left;
                let grace = if left { grace.min(LEFT_GRACE) } else { grace };
                let (always_available, retained) = {
                    let policy = lifetime_state.borrow_and_update();
                    (policy.always_available, policy.activity)
                };
                let retaining_processes = process_lifetime.borrow_and_update().retains(retained);
                let keep_awake = power_state.borrow_and_update().mode
                    != cate_protocol::runtime_rpc::KeepAwake::Off;
                tokio::select! {
                    biased;
                    result = activity.changed() => { if result.is_err() { return Err(io::Error::other("client activity owner stopped")); } },
                    result = process_lifetime.changed() => { if result.is_err() { return Err(io::Error::other("process activity owner stopped")); } },
                    result = left_on_purpose.changed() => { if result.is_err() { return Err(io::Error::other("client departure owner stopped")); } },
                    result = text_activity.changed() => { if result.is_err() { return Err(io::Error::other("text buffer owner stopped")); } },
                    result = lifetime_state.changed() => { if result.is_err() { return Err(io::Error::other("workspace settings owner stopped")); } },
                        result = power_state.changed() => { if result.is_err() { return Err(io::Error::other("workspace power owner stopped")); } },
                        () = tokio::time::sleep(grace), if count == 0 && !retaining_processes && !buffers && !always_available && !keep_awake => {
                            if lifetime.refresh_external().await?
                                && crate::runtime_rpc::freeze_past_locks(|| {
                                    if power_state.borrow().mode != cate_protocol::runtime_rpc::KeepAwake::Off {
                                        return Ok(crate::runtime_rpc::Freeze::Refused);
                                    }
                                    lifetime.freeze_idle(|activity| if left {
                                        admission.freeze_after_leaving(activity)
                                    } else {
                                        admission.freeze_after_idle_grace(activity)
                                    })
                                }).await? {
                            return Ok(());
                        }
                    },
                }
            }
        };
        let DocumentTask {
            endpoint,
            handle,
            mut task,
            notifications,
            ..
        } = document;
        let repository = Arc::new(
            crate::repository::RepositoryMonitor::new(endpoint.epoch().clone())
                .with_sessions(terminals.as_ref().map(|owner| owner.0.clone())),
        );
        let watched_repository = repository.clone();
        let (checkout_trust, checkout_document) = (trust.handle(), handle.clone());
        let service_document = handle.clone();
        let service_direct = crate::direct_access_rpc::DirectAccessService {
            epoch: endpoint.epoch().clone(),
            network: direct_state,
            host_local: false,
            device: None,
        };
        let service_presence = presence.clone();
        let service_browser_data = browser_data.clone();
        let service_trust = trust.handle();
        let workspace_folder = endpoint
            .paths()
            .workspace()
            .to_str()
            .filter(|path| cate_protocol::machine_folders::canonical_machine_path(path))
            .map(str::to_owned);
        let machine = crate::workspace::this_machine();
        let service_sessions = terminals.as_ref().map(|owner| owner.0.clone());
        let pull_requests = crate::repository::github::PullRequestList::default();
        let mut owner_finished = None;
        let mut idle_failure = None;
        let resource_drain = resources.clone();
        let continued_sessions = service_sessions.clone();
        let captured_sessions = service_sessions.clone();
        let served = endpoint
            .clone()
            .serve_resources(
                devices,
                resources,
                Some(crate::caller_rpc::CallerAdmission::new(trust.handle(), handle.clone(), presence.clone(), service_sessions.clone(), Some(browser_data.page_operations()), text_buffers.clone())),
                Some(direct),
                move |client, scope| {
                    let scope = scope.map(Arc::new);
                    let browser_data = service_browser_data.service(scope.clone(), client.as_ref());
                    let document = match &scope {
                        Some(scope) => DocumentService::with_shared_bulk(service_document.clone(), scope.clone()),
                        None => DocumentService::new(service_document.clone()),
                    }.with_page_titles(browser_data.title_access());
                    Arc::new(WorkspaceService {
                        workspace_folder: workspace_folder.clone(),
                        machine: machine.clone(),
                        tunnel_scope: scope.clone(),
                        direct: crate::direct_access_rpc::DirectAccessService {
                            host_local: client.as_ref().is_some_and(crate::LocalClient::host_local),
                            device: client.as_ref().map(|client| client.device_id().to_owned()),
                            ..service_direct.clone()
                        },
                        runtime: service_runtime.clone(),
                        lifetime: service_lifetime.clone(),
                        leaving: crate::runtime_rpc::LeavingService {
                            client: client.as_ref().map(|client| departures.connected(client)),
                            stops_when_idle: idle_grace.is_some(),
                            trust: service_trust.clone(),
                            document: service_document.clone(),
                            lifetime: leaving_lifetime.clone(),
                            processes: leaving_processes.clone(),
                            power: service_power.subscribe(),
                        },
                        settings: settings.clone(),
                        power: service_power.clone(),
                        screens: screens.service(scope.clone()),
                        terminals: crate::terminal_rpc::TerminalService::with_sessions(service_trust.clone(),client.is_some(),service_sessions.clone(),scope.clone()),
                        trust: crate::trust_rpc::TrustService::new(
                            service_trust.clone(), service_document.clone(), service_sessions.clone(),
                            files.text_buffers(),
                        ),
                        project_trust: service_trust.clone(),
                        github_credential: github_credential.clone(),
                        git_identity: Arc::clone(&git_identity),
                        repository: repository.clone(),
                        github: crate::repository::github::GitHubService::new(
                            service_sessions.clone(), pull_requests.clone(),
                        ),
                        notifications: notifications.service(),
                        browser_data,
                        passwords: crate::browser_passwords::PasswordService::new(
                            browser_passwords.clone(), client.as_ref(),
                        ),
                        bundled_skills: bundled_skills.clone(),
                        files: crate::file_rpc::FileService::new(
                            files.clone(), scope.clone(), client.as_ref(), service_trust.clone(),
                            service_sessions.clone(),
                        ),
                        presence: crate::presence_rpc::PresenceService::new(
                            &service_presence,
                            client,
                        ),
                        document,
                    })
                },
                async {
                    tokio::select! {
                        () = shutdown => {},
                        _ = update_requested.changed() => return update_requested.borrow_and_update().clone(),
                        () = text_buffers.drive_disk() => {},
                        () = watched_files.drive_disk_watches() => {},
                        () = watched_skills.drive_catalog_worktrees(skill_trust) => {},
                        () = async {
                            // Without terminals nothing here could use a checkout.
                            match &continued_sessions {
                                Some(_) => watched_repository
                                    .drive_checkouts(checkout_trust, checkout_document, checkout_clients)
                                    .await,
                                None => std::future::pending().await,
                            }
                        } => {},
                        () = follow_settings(settings_view, policy_trust, policy_skills) => {},
                        result = watched_lifetime.drive_disk() => { idle_failure = result.err(); },
                        result = watched_settings.drive_disk() => { idle_failure = result.err(); },
                        result = idle => { idle_failure = result.err(); },
                        result = reaper_trust.drive_processes() => { idle_failure = result.err().map(io::Error::other); },
                        () = caption_trust.drive_agent_captions(caption_document) => {},
                        () = context_trust.drive_pending_context(context_document.clone()) => {},
                        () = context_trust.drive_connected_editors(context_document.clone(), text_buffers.clone()) => {},
                        () = capture_trust.drive_edit_captures(captured_sessions, captured_document) => {},
                        () = async {
                            match &continued_sessions {
                                Some(sessions) => sessions.drive_continuations().await,
                                None => std::future::pending().await,
                            }
                        } => {},
                        result = &mut task => { owner_finished = Some(result); },
                    }
                    None
                },
            )
            .await;
        let power_stopped = power.shutdown().await;
        drop(terminals);
        browser_data.drain().await;
        text_buffers.shutdown().await;
        let presence_stopped = presence.shutdown();
        let trust_stopped = trust.shutdown().await;
        let resources_stopped = resource_drain.shutdown().await;
        let stopped = if owner_finished.is_none() {
            handle.shutdown().await
        } else {
            Ok(())
        };
        let joined = match owner_finished {
            Some(result) => result,
            None => task.await,
        };
        // All shutdown work has finished even when one result is an error.
        presence_stopped.map_err(io::Error::other)?;
        trust_stopped.map_err(io::Error::other)?;
        resources_stopped.map_err(io::Error::other)?;
        power_stopped?;
        if let Some(error) = idle_failure {
            return Err(error);
        }
        stopped.map_err(document_error)?;
        joined.map_err(io::Error::other)?.map_err(document_error)?;
        served
    }
}

/// Act on changed settings: terminals adopt a new scrollback, agents observe
/// the Cate API policy and the bundled skills follow the skill install
/// permission. Admission reads the policy on demand, so other policy changes
/// take no trust worker.
async fn follow_settings(
    mut settings: crate::workspace::SettingsView,
    trust: crate::TrustHandle,
    skills: Arc<crate::skill_catalog::BundledSkills>,
) {
    let mut policy = settings.cli_policy();
    let mut scrollback = settings.terminal_scrollback();
    while settings.changed().await.is_ok() {
        let lines = settings.terminal_scrollback();
        if lines != scrollback {
            scrollback = lines;
            trust.apply_workspace_scrollback(lines).await;
        }
        let next = settings.cli_policy();
        if next != policy {
            let skills_changed = next.skills != policy.skills;
            policy = next;
            trust.cli_policy_changed();
            if skills_changed {
                skills.reconcile(&trust).await;
            }
        }
    }
    std::future::pending().await
}

fn document_error(error: cate_protocol::DocumentCommandError) -> io::Error {
    io::Error::other(format!("document owner failed: {error:?}"))
}

struct WorkspaceService {
    workspace_folder: Option<String>,
    machine: cate_protocol::runtime_rpc::RuntimeMachine,
    tunnel_scope: Option<Arc<BulkSession>>,
    direct: crate::direct_access_rpc::DirectAccessService,
    runtime: crate::runtime_rpc::RuntimeUpdateService,
    lifetime: crate::workspace::LifetimeSettings,
    leaving: crate::runtime_rpc::LeavingService,
    settings: crate::workspace::WorkspaceSettings,
    power: crate::workspace::PowerHandle,
    terminals: crate::terminal_rpc::TerminalService,
    screens: crate::screen_rpc::ScreenService,
    trust: crate::trust_rpc::TrustService,
    project_trust: crate::TrustHandle,
    github_credential: Option<Arc<crate::repository::pull_request::GitHubCredential>>,
    git_identity: Arc<crate::repository::GitIdentity>,
    repository: Arc<crate::repository::RepositoryMonitor>,
    github: crate::repository::github::GitHubService,
    notifications: crate::workspace_notifications::NotificationService,
    browser_data: crate::browser_data_rpc::BrowserDataService,
    passwords: crate::browser_passwords::PasswordService,
    bundled_skills: Arc<crate::skill_catalog::BundledSkills>,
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
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::POWER_STATUS
                | cate_protocol::runtime_rpc::POLL_POWER_STATUS
                | cate_protocol::runtime_rpc::SET_KEEP_AWAKE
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
            cate_protocol::runtime_rpc::LIFETIME_POLICY
                | cate_protocol::runtime_rpc::SET_ALWAYS_AVAILABLE
                | cate_protocol::runtime_rpc::SET_LIFETIME_ACTIVITY
                | cate_protocol::runtime_rpc::POLL_LIFETIME_POLICY
        ) {
            return self.lifetime.call(request).await;
        }
        if matches!(
            request.method,
            cate_protocol::runtime_rpc::WORKSPACE_SETTINGS
                | cate_protocol::runtime_rpc::SET_WORKSPACE_SETTING
                | cate_protocol::runtime_rpc::POLL_WORKSPACE_SETTINGS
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
            let changed = request.method == cate_protocol::trust_rpc::CHANGE;
            let reply = self.trust.call(request).await;
            if changed && matches!(reply, cate_protocol::Reply::Ok(_)) {
                self.bundled_skills.reconcile(&self.project_trust).await;
            }
            reply
        } else if cate_protocol::agent_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.trust.agent_policy(request).await
        } else if cate_protocol::skill_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.bundled_skills.call(&self.project_trust, request).await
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
                    close_worktree_panels: self.settings.view().close_worktree_panels(),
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

#[cfg(test)]
#[path = "local_runtime/historical_usage_tests.rs"]
mod historical_usage_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn trusted_boot_replays_durable_worktree_create_archive_and_restore() {
        use crate::repository::worktrees;
        use cate_protocol::repository_rpc::{RemoveWorktreeRequest, RestoreWorktreeRequest};
        use cate_protocol::trust_rpc::TrustChange;
        use std::{
            fs, os::unix::fs::MetadataExt, path::Path, process::Command, sync::atomic::AtomicBool,
        };

        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let fixture_root = fixture.root().canonicalize().unwrap();
        let root = fixture_root.join("repo");
        fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("/usr/bin/git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-b", "main"]);
        fs::write(root.join("note"), "tracked contents\n").unwrap();
        git(&["add", "--", "note"]);
        git(&["commit", "-m", "initial"]);
        let head = git(&["rev-parse", "HEAD"]);
        git(&[
            "worktree",
            "add",
            "--detach",
            fixture_root.join("unowned").to_str().unwrap(),
        ]);
        let config = EngineConfig::new(&root, &fixture_root.join("d")).unwrap();
        let metadata = fs::metadata(&root).unwrap();
        let identity = (metadata.dev(), metadata.ino());
        let start =
            || config.start_local(Arc::new(crate::PanelDocumentGuard::stateless().unwrap()));
        let cancelled = AtomicBool::new(false);

        let runtime = start().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let storage = runtime.endpoint().paths().directory().to_owned();
        // Leave the same durable state as process death after the native
        // worker returns and before its document continuation runs.
        let (linked, proof) = worktrees::create_with_document_record(
            &root, &storage, "replay", &head, &cancelled, identity,
        )
        .unwrap();
        let (id, record, archived) = proof
            .unwrap()
            .into_document_record(&cate_model::Document::default());
        assert!(!archived);
        assert!(
            runtime
                .document
                .handle
                .snapshot()
                .await
                .unwrap()
                .document
                .worktrees
                .is_empty()
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        drop(trust);
        runtime.serve(std::future::ready(())).await.unwrap();

        let runtime = start().await.unwrap();
        assert!(
            runtime
                .document
                .handle
                .snapshot()
                .await
                .unwrap()
                .document
                .worktrees
                .is_empty()
        );
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        drop(trust);
        runtime.serve(std::future::ready(())).await.unwrap();

        let runtime = start().await.unwrap();
        let created = runtime.document.handle.snapshot().await.unwrap();
        assert_eq!(created.sequence, 1);
        assert_eq!(created.durable_through, created.sequence);
        assert_eq!(created.document.worktrees.len(), 1);
        assert_eq!(created.document.worktrees.get(&id), Some(&record));
        let reservation = runtime
            .document
            .handle
            .reserve_worktree_bindings()
            .await
            .unwrap();
        let (archive, _) = worktrees::remove(
            &root,
            &storage,
            RemoveWorktreeRequest {
                registration: linked.registration,
                observation: linked.observation.unwrap(),
            },
            &reservation,
            &cancelled,
            identity,
        )
        .unwrap();
        drop(reservation);
        assert_eq!(
            runtime
                .document
                .handle
                .snapshot()
                .await
                .unwrap()
                .document
                .worktrees
                .get(&id),
            Some(&record)
        );
        runtime.serve(std::future::ready(())).await.unwrap();

        let runtime = start().await.unwrap();
        let archived = runtime.document.handle.snapshot().await.unwrap();
        assert!(archived.document.worktrees.is_empty());
        assert_eq!(archived.sequence, created.sequence + 1);
        assert_eq!(archived.durable_through, archived.sequence);
        let reservation = runtime
            .document
            .handle
            .reserve_worktree_bindings()
            .await
            .unwrap();
        worktrees::restore(
            &root,
            &storage,
            RestoreWorktreeRequest {
                registration: archive.registration,
                observation: archive.observation.unwrap(),
            },
            &reservation,
            &cancelled,
            identity,
        )
        .unwrap();
        drop(reservation);
        runtime.serve(std::future::ready(())).await.unwrap();

        let runtime = start().await.unwrap();
        let restored = runtime.document.handle.snapshot().await.unwrap();
        assert_eq!(restored.document.worktrees, created.document.worktrees);
        assert_eq!(restored.sequence, archived.sequence + 1);
        assert_eq!(restored.durable_through, restored.sequence);
        runtime.serve(std::future::ready(())).await.unwrap();

        let runtime = start().await.unwrap();
        assert_eq!(
            runtime.document.handle.snapshot().await.unwrap().sequence,
            restored.sequence
        );
        runtime.serve(std::future::ready(())).await.unwrap();
    }

    #[test]
    fn dropping_unserved_runtime_stops_terminal_ports_and_releases_the_endpoint_with_observers_alive()
     {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    let fixture =
                        cate_test_support::TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("p");
                    std::fs::create_dir(&root).unwrap();
                    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let runtime = config.start_local_terminals().await.unwrap();
                    let sessions = runtime.terminal_sessions().unwrap();
                    drop(runtime);
                    assert!(matches!(
                        sessions.snapshot(),
                        Err(crate::TerminalSessionError::Stopped)
                    ));
                    loop {
                        match config.acquire_local_endpoint() {
                            Ok(endpoint) => {
                                drop(endpoint);
                                break;
                            }
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    io::ErrorKind::AddrInUse | io::ErrorKind::WouldBlock
                                ) =>
                            {
                                tokio::time::sleep(Duration::from_millis(2)).await
                            }
                            Err(error) => panic!("endpoint release failed: {error}"),
                        }
                    }
                })
                .await
                .unwrap();
            });
    }

    #[tokio::test]
    async fn adopting_a_worktree_publishes_one_ready_document_record() {
        use cate_model::{Batch, ClientId, Operation, Panel, PanelId, PanelKind};
        use cate_model::{PlacementTarget, WindowId};
        use cate_protocol::repository_rpc::{
            AdoptWorktreeRequest, ForgetWorktreeRequest, LinkedCheckout, WorktreeRecord,
        };
        use cate_protocol::{DocumentMutation, OperationKey, RpcErrorCode};
        use cate_protocol::{file_rpc::FilePath, trust_rpc::TrustChange};
        use std::{fs, path::Path, process::Command};

        // Admits the bound terminal panel without panel resource guards.
        struct AnyPanels;
        impl crate::DocumentGuard for AnyPanels {
            fn check(&self, _: cate_model::Change<'_>) -> Result<(), cate_model::DocumentError> {
                Ok(())
            }
        }

        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let fixture_root = fixture.root().canonicalize().unwrap();
        let root = fixture_root.join("repo");
        let checkout = fixture_root.join("external");
        fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("/usr/bin/git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}");
        };
        git(&["init", "-b", "main"]);
        git(&["commit", "--allow-empty", "-m", "initial"]);
        git(&["worktree", "add", "--detach", checkout.to_str().unwrap()]);
        let config = EngineConfig::new(&root, &fixture_root.join("d")).unwrap();
        let runtime = config.start_local(Arc::new(AnyPanels)).await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let linked = trust.repository_worktrees().await.unwrap().linked.remove(0);
        assert!(matches!(&linked.checkout,
            LinkedCheckout::Ready { path: FilePath::Utf8(path) } if Path::new(path) == checkout));
        let request = AdoptWorktreeRequest {
            registration: linked.registration.clone(),
            observation: linked.observation.clone().unwrap(),
        };
        let handle = &runtime.document.handle;
        assert!(
            handle
                .snapshot()
                .await
                .unwrap()
                .document
                .worktrees
                .is_empty()
        );

        trust.adopt_worktree(handle, request.clone()).await.unwrap();
        let first = handle.snapshot().await.unwrap();
        let records: Vec<_> = first.document.worktrees.iter().collect();
        assert_eq!(records.len(), 1);
        let (id, record) = records[0];
        assert!(id.as_str().starts_with("adopted-"));
        assert_eq!(Path::new(&record.path), checkout);
        assert_eq!(record.status, cate_model::WorktreeStatus::Ready);

        // The primary checkout holds green; the first record takes the next
        // palette color (legacy `pickWorktreeColor`).
        assert_eq!(record.color, "magenta");
        let adopted = id.clone();

        // Adopting again is idempotent and publishes nothing new.
        trust.adopt_worktree(handle, request).await.unwrap();
        let second = handle.snapshot().await.unwrap();
        assert_eq!(second.sequence, first.sequence);
        assert_eq!(second.document.worktrees, first.document.worktrees);

        // A second adoption gets its own color.
        let other = fixture_root.join("other");
        git(&["worktree", "add", "--detach", other.to_str().unwrap()]);
        let linked = trust
            .repository_worktrees()
            .await
            .unwrap()
            .linked
            .into_iter()
            .find(|linked| {
                matches!(&linked.checkout,
                    LinkedCheckout::Ready { path: FilePath::Utf8(path) } if Path::new(path) == other)
            })
            .unwrap();
        trust
            .adopt_worktree(
                handle,
                AdoptWorktreeRequest {
                    registration: linked.registration,
                    observation: linked.observation.unwrap(),
                },
            )
            .await
            .unwrap();
        let colors: Vec<_> = handle
            .snapshot()
            .await
            .unwrap()
            .document
            .worktrees
            .values()
            .map(|record| (record.path.clone(), record.color.clone()))
            .collect();
        assert_eq!(colors.len(), 2);
        assert!(colors.contains(&(checkout.to_str().unwrap().into(), "magenta".into())));
        assert!(colors.contains(&(other.to_str().unwrap().into(), "blue".into())));

        // Forgetting the stale adoption retires its record, but not while a
        // panel is still bound to it.
        let epoch = runtime.endpoint().epoch().clone();
        let mutate = |counter, base_sequence, operations| DocumentMutation {
            epoch: epoch.clone(),
            base_sequence,
            key: OperationKey {
                client: ClientId::new("worktree-fixture").unwrap(),
                counter,
            },
            batch: Batch {
                operations,
                discard: Default::default(),
            },
        };
        let panel = PanelId::new("bound-terminal").unwrap();
        let sequence = handle.snapshot().await.unwrap().sequence;
        handle
            .apply(mutate(
                1,
                sequence,
                vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "bound".into(),
                        canvas: None,
                        worktree: Some(adopted.clone()),
                        fields: Default::default(),
                    },
                    target: PlacementTarget::window(WindowId::main()),
                }],
            ))
            .await
            .unwrap();
        fs::remove_dir_all(&checkout).unwrap();
        let records = trust.repository_worktrees().await.unwrap().records;
        let forget = records
            .iter()
            .find_map(|record| match record {
                WorktreeRecord::StaleAdoption {
                    registration,
                    observation,
                } => Some(ForgetWorktreeRequest {
                    registration: registration.clone(),
                    observation: observation.clone(),
                }),
                _ => None,
            })
            .expect("a stale adoption");
        assert_eq!(
            trust
                .forget_worktree(handle, forget.clone())
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::Conflict
        );
        assert!(
            handle
                .snapshot()
                .await
                .unwrap()
                .document
                .worktrees
                .contains_key(&adopted)
        );
        let sequence = handle.snapshot().await.unwrap().sequence;
        handle
            .apply(mutate(
                2,
                sequence,
                vec![Operation::SetPanelWorktree {
                    id: panel,
                    worktree: None,
                }],
            ))
            .await
            .unwrap();
        trust.forget_worktree(handle, forget).await.unwrap();
        let remaining = handle.snapshot().await.unwrap().document.worktrees.clone();
        assert_eq!(remaining.len(), 1);
        assert!(!remaining.contains_key(&adopted));
        let records = trust.repository_worktrees().await.unwrap().records;
        assert!(
            matches!(records.as_slice(), [WorktreeRecord::Adopted { .. }]),
            "{records:?}"
        );

        drop(trust);
        runtime.serve(std::future::ready(())).await.unwrap();
    }
}
