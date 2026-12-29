use crate::{
    DocumentGuard, EngineConfig, LocalServeReport, RuntimeEndpoint,
    machine_runtime::Machine,
    server::Arrivals,
    workspace_runtime::{Workspace, document_error},
};
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::time::{Instant, sleep_until};

/// Explicit local composition of the machine and its one workspace. The caller
/// supplies real mutation guards and shutdown; construction alone neither
/// acquires an endpoint nor starts work.
pub struct LocalRuntime {
    resume_stop: Option<cate_model::EpochId>,
    machine: Machine,
    workspace: Workspace,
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
        let computer_shell = shell.clone();
        let sessions = crate::TerminalSessions::with_shell(shell);
        let editors = crate::panels::EditorFile::default();
        let guard =
            crate::PanelDocumentGuard::with_workspace_panels(sessions.clone(), editors.clone())
                .map_err(io::Error::other)?;
        let registry = guard.definitions().clone();
        // On the heap: its state is too large for the stack of a small thread.
        let mut runtime = Box::pin(self.start_local_for(
            Arc::new(guard),
            crate::TextBufferOptions::default(),
            resume_stop,
        ))
        .await?;
        let snapshot = match runtime.workspace.document.handle.snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let trust = runtime.workspace.trust.shutdown().await;
                let stopped = runtime.workspace.document.handle.shutdown().await;
                let joined = runtime.workspace.document.task.await;
                trust.map_err(io::Error::other)?;
                stopped.map_err(document_error)?;
                joined.map_err(io::Error::other)?.map_err(document_error)?;
                return Err(document_error(error));
            }
        };
        runtime
            .workspace
            .set_computer(crate::computer_agents::ComputerAgentsOwner::of(
                runtime.endpoint().epoch().clone(),
                computer_shell,
                None,
                None,
            ));
        sessions.bind(runtime.trust(), &snapshot.document);
        editors.bind(
            runtime.text_buffers(),
            runtime.endpoint().paths().workspace().to_owned(),
        );
        sessions.bind_document_handle(runtime.workspace.document.handle.clone());
        sessions.report_to(runtime.workspace.document.notifications.clone());
        runtime.workspace.terminals = Some(crate::terminal_sessions::TerminalOwner(sessions));
        runtime.workspace.panel_registry = Some(registry);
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
        Box::pin(self.start_local_for(guard, text, None)).await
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
        let bundled_skills =
            Arc::new(crate::skills::Bundled::open(self.bundled_skill_root.clone()).await?);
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
        let workspace = Workspace::open(
            endpoint,
            guard,
            text,
            self.git_silence,
            bundled_skills,
            self.github_stand_in,
            self.machine.as_ref().map(|link| link.settings.clone()),
        )
        .await?;
        match Machine::open(self, &workspace.document.endpoint, &workspace.settings).await {
            Ok(machine) => Ok(LocalRuntime {
                resume_stop,
                machine,
                workspace,
            }),
            Err(error) => {
                let closed = workspace.close(None).await;
                closed.owners?;
                closed.document?;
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
        self.own_network()?
            .configure_manual(address, Some(identity))
            .await
    }

    /// Bind a manual listener with the workspace's private, durable identity.
    pub async fn configure_manual_direct(
        &mut self,
        address: std::net::SocketAddr,
    ) -> io::Result<crate::DirectRuntimeAccess> {
        self.own_network()?.configure_manual(address, None).await
    }

    fn own_network(&mut self) -> io::Result<&mut crate::direct_network::DirectNetworkOwner> {
        self.machine.direct.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "the machine listens for its workspaces",
            )
        })
    }

    /// Address published in the process readiness record, if Direct is active.
    pub fn direct_address(&self) -> Option<std::net::SocketAddr> {
        self.machine.direct_state.snapshot(false).bound
    }

    /// Bind the provider catalog before handing the runtime to the server.
    pub fn configure_agent_launches(
        &mut self,
        profiles: std::collections::BTreeMap<cate_model::AgentProvider, crate::AgentLaunchProfile>,
    ) -> Result<(), crate::TerminalSessionError> {
        self.workspace
            .terminals
            .as_ref()
            .ok_or(crate::TerminalSessionError::NotReady)?
            .0
            .configure_agent_launches(profiles.clone())?;
        self.workspace.computer.set_profiles(profiles);
        Ok(())
    }
    /// Without a host catalog, offer installed provider CLIs found on the
    /// terminal shell's PATH. `hook_bridge` is the Cate CLI shipped beside the engine.
    pub fn enable_agent_discovery(
        &mut self,
        hook_bridge: Option<std::path::PathBuf>,
    ) -> Result<(), crate::TerminalSessionError> {
        self.workspace
            .terminals
            .as_ref()
            .ok_or(crate::TerminalSessionError::NotReady)?
            .0
            .enable_agent_discovery(hook_bridge)
    }
    /// Put `cli`, the `cate` of this install, on the PATH of every terminal.
    pub fn use_cli(&self, cli: std::path::PathBuf) {
        self.workspace.trust.handle().use_cli(cli);
    }
    /// A shell follows every command and agent that ends, as in Electron.
    pub fn continue_terminals(&self) {
        if let Some(terminals) = &self.workspace.terminals {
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
        let endpoint = self.workspace.document.endpoint.clone();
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
        self.workspace.panel_registry.as_ref()
    }

    /// Open a historical reader for the configured Codex store and current
    /// trusted workspace. Provider paths come from the runtime configuration.
    pub async fn historical_codex_usage(
        &self,
    ) -> Result<crate::TrustedHistoricalCodexUsage, cate_protocol::RpcError> {
        self.trust()
            .open_configured_historical_codex_usage(
                &self.workspace.document.handle,
                self.workspace.terminals.as_ref().map(|owner| &owner.0),
            )
            .await
    }

    pub fn text_buffers(&self) -> crate::TextBuffers {
        self.workspace.files.text_buffers()
    }

    pub fn terminal_sessions(&self) -> Option<crate::TerminalSessions> {
        self.workspace
            .terminals
            .as_ref()
            .map(|owner| owner.0.clone())
    }

    pub fn screen_feed_monitor(&self) -> crate::ScreenFeedMonitor {
        self.workspace.screens.monitor()
    }
    pub fn trust(&self) -> crate::TrustHandle {
        self.workspace.trust.handle()
    }
    pub fn endpoint(&self) -> &Arc<RuntimeEndpoint> {
        &self.workspace.document.endpoint
    }
    pub fn document_handle(&self) -> &crate::DocumentHandle {
        &self.workspace.document.handle
    }
    /// Stop peers/admission first, then flush/join the document owner. Owner
    /// failure also stops serving; a live socket must not mask a dead owner.
    /// The computer this runtime is on: its login environment and agent CLIs.
    pub fn use_computer(&mut self, config: crate::ComputerConfig) {
        let rates = config.model_rates;
        let mut computer = crate::computer_agents::ComputerAgentsOwner::new(
            self.endpoint().epoch().clone(),
            config,
        );
        if rates {
            computer = computer.with_model_rates(self.endpoint().paths().directory());
        }
        self.workspace.set_computer(computer);
        self.workspace.computer_hosted = true;
    }

    fn join_computer(&self) {
        if let Some(rates) = self.workspace.computer.model_rates() {
            self.trust().share_model_rates(rates);
        }
        if let Some(terminals) = &self.workspace.terminals {
            terminals.0.record_setups(self.workspace.computer.clone());
            if self.workspace.computer_hosted {
                terminals.0.use_computer(self.workspace.computer.clone());
            }
        }
    }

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
        self.join_computer();
        if let Some(terminals) = &self.workspace.terminals {
            terminals.0.recover_agents().await;
        }
        let Self {
            machine,
            workspace,
            resume_stop: _,
        } = self;
        let shutdown = async {
            shutdown.await;
            None
        };
        // On the heap, as the start is: it carries every request's state.
        Box::pin(machine.serve(
            workspace,
            Arrivals::Socket,
            None,
            shutdown,
            idle_grace,
            None,
        ))
        .await
    }

    pub(crate) fn door(&self) -> crate::bulk_resources::Door {
        self.workspace.resources.door()
    }

    /// Serve the connections the machine hands over, until it closes this
    /// workspace or nothing keeps it.
    pub(crate) async fn serve_machine(
        self,
        handed: tokio::sync::mpsc::Receiver<crate::server::Handover>,
        listing: crate::machine_runtime::Listing,
        link: crate::machine_runtime::MachineLink,
        shutdown: impl Future<Output = Option<cate_protocol::runtime_rpc::RuntimeStopped>>,
    ) -> io::Result<LocalServeReport> {
        let mut runtime = self;
        runtime.workspace.set_computer(link.computer.clone());
        runtime.workspace.computer_hosted = true;
        runtime.join_computer();
        if let Some(terminals) = &runtime.workspace.terminals {
            terminals.0.recover_agents().await;
        }
        let Self {
            machine,
            workspace,
            resume_stop: _,
        } = runtime;
        let idle_grace = Some(link.grace);
        machine
            .serve(
                workspace,
                Arrivals::Machine(handed),
                Some(listing),
                shutdown,
                idle_grace,
                Some(link),
            )
            .await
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
                .document_handle()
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
                .document_handle()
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
        let created = runtime.document_handle().snapshot().await.unwrap();
        assert_eq!(created.sequence, 1);
        assert_eq!(created.durable_through, created.sequence);
        assert_eq!(created.document.worktrees.len(), 1);
        assert_eq!(created.document.worktrees.get(&id), Some(&record));
        let reservation = runtime
            .document_handle()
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
                .document_handle()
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
        let archived = runtime.document_handle().snapshot().await.unwrap();
        assert!(archived.document.worktrees.is_empty());
        assert_eq!(archived.sequence, created.sequence + 1);
        assert_eq!(archived.durable_through, archived.sequence);
        let reservation = runtime
            .document_handle()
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
        let restored = runtime.document_handle().snapshot().await.unwrap();
        assert_eq!(restored.document.worktrees, created.document.worktrees);
        assert_eq!(restored.sequence, archived.sequence + 1);
        assert_eq!(restored.durable_through, restored.sequence);
        runtime.serve(std::future::ready(())).await.unwrap();

        let runtime = start().await.unwrap();
        assert_eq!(
            runtime.document_handle().snapshot().await.unwrap().sequence,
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
        let handle = &runtime.document_handle();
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
