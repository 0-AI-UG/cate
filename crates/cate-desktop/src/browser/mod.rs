mod client_network;
mod http_proxy;
mod web_proxy;
pub(crate) use web_proxy::check as check_proxy;
mod diagram;
pub(crate) mod download_save;
mod download_source;
mod frame_admission;
// Without the window only the tests of the protocol use it.
#[cfg_attr(
    not(all(target_os = "macos", feature = "native-ui")),
    allow(dead_code, unused_imports)
)]
mod host_frames;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod macos_broker;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod macos_frame;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod macos_page;
mod page_connector;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod page_news;
mod pdf;
#[cfg(target_os = "macos")]
mod sandbox;
pub use diagram::{DiagramOrigin, DiagramResourceChunk};
pub use download_save::{BrowserDownloadSaveError, save_browser_download};
pub use download_source::{BrowserDownloadFile, prepare_browser_download_file};
pub use frame_admission::FrameDemand;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use host_frames::PdfInteractionOutcome;
pub use host_frames::{BrowserFrameProbe, PageScrollOutcome, ProbeFrame, ProbePull};
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use macos_page::{
    BrowserPagePull, MacosPageFrameCopy, MacosPageHost, MacosPageImport, MacosPageRelease,
    PageObservations, PageSetup, PdfPageAction, browser_page_error_context,
};
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub(crate) use macos_page::{PageAnswer, PageInput, PageQuery};
use page_connector::PageConnectors;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use page_connector::PageLaunch;
pub use page_connector::{LoopbackDial, PageConnector};
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use page_news::PageNews;
pub use pdf::{PdfOrigin, PdfResourceChunk};

use cate_foundation::prepare_private_directory;
use cate_model::ClientId;
use cate_protocol::browser_host::{
    BootstrapStatus, NONCE_BYTES, QUERY_RENDERER, RECORD_BYTES, RendererStatus, bootstrap_status,
    hello,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[cfg(any(not(target_os = "macos"), test))]
use tokio::process::Command;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::Child,
    sync::{Mutex, OwnedMutexGuard},
    task::JoinSet,
    time::{Instant, timeout, timeout_at},
};

const DEADLINE: Duration = Duration::from_secs(5);

type BrowserInput = Box<dyn AsyncWrite + Unpin + Send>;
type BrowserOutput = Box<dyn AsyncRead + Unpin + Send>;
type BrowserControl = BrowserFrameProbe<BrowserOutput, BrowserInput, ()>;

enum HostProcess {
    Direct(Child),
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    Page(macos_page::PageProcess),
}

#[derive(Clone)]
enum HostLaunch {
    Direct,
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    Page(PageLaunch),
}

impl HostLaunch {
    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Direct, Self::Direct) => true,
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            (Self::Page(current), Self::Page(requested)) => current.same_connector(requested),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            _ => false,
        }
    }
}

/// One authenticated browser host and serialized control pair per workspace.
pub struct BrowserHost {
    process: HostProcess,
    control: Option<BrowserControl>,
    query: Option<RendererQuery>,
    shutdown_deadline: Option<Instant>,
    pdf: pdf::State,
    diagram: diagram::State,
    stages: ResourceStages,
}

#[derive(Clone, Default)]
struct ResourceStages {
    pdf: Option<PathBuf>,
    diagram: Option<PathBuf>,
}

struct RendererQuery {
    deadline: Instant,
    sent: bool,
}

impl BrowserHost {
    /// The caller supplies its trusted executable and an existing private profile directory.
    pub async fn start(executable: &Path, directory: &Path) -> io::Result<Self> {
        Self::launch(executable, directory, ResourceStages::default()).await
    }

    /// Start the private PDF resource mode using an injected release stage.
    pub async fn start_pdf(executable: &Path, directory: &Path, stage: &Path) -> io::Result<Self> {
        Self::launch(
            executable,
            directory,
            ResourceStages {
                pdf: Some(stage.to_owned()),
                ..ResourceStages::default()
            },
        )
        .await
    }

    /// Start the private diagram resource mode using an injected stage.
    pub async fn start_diagrams(
        executable: &Path,
        directory: &Path,
        stage: &Path,
    ) -> io::Result<Self> {
        Self::launch(
            executable,
            directory,
            ResourceStages {
                diagram: Some(stage.to_owned()),
                ..ResourceStages::default()
            },
        )
        .await
    }

    async fn launch(
        executable: &Path,
        directory: &Path,
        stages: ResourceStages,
    ) -> io::Result<Self> {
        if !executable.is_absolute()
            || !directory.is_absolute()
            || [&stages.pdf, &stages.diagram]
                .into_iter()
                .flatten()
                .any(|stage| !stage.is_absolute())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser launch paths must be absolute",
            ));
        }
        let mut nonce = [0; NONCE_BYTES];
        cate_foundation::fill_random(&mut nonce)?;
        let opening = hello(nonce);
        // Unit tests drive the launcher with shell fixtures that the policy
        // would confine. The integration tests launch the real host confined.
        #[cfg(all(target_os = "macos", not(test)))]
        let mut command = {
            let readable: Vec<&Path> = [&stages.pdf, &stages.diagram]
                .into_iter()
                .flatten()
                .map(PathBuf::as_path)
                .collect();
            sandbox::command(executable, directory, &readable)?
        };
        #[cfg(any(not(target_os = "macos"), test))]
        let mut command = Command::new(executable);
        command.arg("--profile").arg(directory);
        if let Some(stage) = &stages.pdf {
            command.arg("--pdf-assets").arg(stage);
        }
        if let Some(stage) = &stages.diagram {
            command.arg("--diagram-assets").arg(stage);
        }
        command
            .env_clear()
            .current_dir(directory)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // The confined host cannot write to an inherited log file.
        #[cfg(all(target_os = "macos", not(test)))]
        command.stderr(Stdio::piped());
        let mut child = command.spawn()?;
        #[cfg(all(target_os = "macos", not(test)))]
        if let Some(diagnostics) = child.stderr.take() {
            sandbox::forward_diagnostics(diagnostics.into_owned_fd()?);
        }
        let mut control = child.stdin.take().expect("piped browser input");
        let mut output = child.stdout.take().expect("piped browser output");
        let handshake = verify_launch(&mut control, &mut output, opening).await;
        if let Err(error) = handshake {
            let _ = terminate(&mut child).await;
            return Err(error);
        }
        Ok(Self::accepted(
            HostProcess::Direct(child),
            BrowserFrameProbe::accepted(Box::new(control), Box::new(output)),
            stages,
        ))
    }

    fn accepted(process: HostProcess, control: BrowserControl, stages: ResourceStages) -> Self {
        Self {
            process,
            control: Some(control),
            query: None,
            shutdown_deadline: None,
            pdf: if stages.pdf.is_some() {
                pdf::State::Available
            } else {
                pdf::State::Disabled
            },
            diagram: if stages.diagram.is_some() {
                diagram::State::Available
            } else {
                diagram::State::Disabled
            },
            stages,
        }
    }

    fn control_is_open(&self) -> bool {
        self.control
            .as_ref()
            .is_some_and(BrowserFrameProbe::is_open)
    }

    async fn resource_exchange<T>(
        &mut self,
        deadline: Duration,
        exchange: impl AsyncFnOnce(&mut BrowserInput, &mut BrowserOutput) -> io::Result<T>,
    ) -> io::Result<T> {
        self.drain_query().await?;
        self.control
            .as_mut()
            .ok_or_else(no_host)?
            .exchange(deadline, "browser resource deadline", exchange)
            .await
    }

    async fn drain_query(&mut self) -> io::Result<()> {
        // A cancelled status request still owns its single-byte reply.
        if self.query.is_some() {
            self.renderer_status().await?;
        }
        Ok(())
    }

    /// Cancelling the caller preserves the request and its original deadline.
    /// A host that misses its deadline loses the control channel.
    pub async fn renderer_status(&mut self) -> io::Result<RendererStatus> {
        let control = self.control.as_mut().ok_or_else(no_host)?;
        let (input, output) = control.pipes()?;
        let query = self.query.get_or_insert_with(|| RendererQuery {
            deadline: Instant::now() + DEADLINE,
            sent: false,
        });
        let deadline = query.deadline;
        let result = if Instant::now() >= deadline {
            Err(status_timeout())
        } else {
            match timeout_at(deadline, query_renderer(input, output, &mut query.sent)).await {
                Ok(Ok(status)) if Instant::now() < deadline => Ok(status),
                Ok(Err(error)) => Err(error),
                _ => Err(status_timeout()),
            }
        };
        self.query = None;
        if result.is_err() {
            control.close();
        }
        result
    }

    /// Close the parent control pipe and reap the exact child.
    pub async fn shutdown(mut self) -> io::Result<()> {
        self.stop().await
    }

    async fn stop(&mut self) -> io::Result<()> {
        drop(self.control.take());
        let deadline = *self
            .shutdown_deadline
            .get_or_insert_with(|| Instant::now() + DEADLINE);
        match timeout_at(deadline, self.process.wait()).await {
            Ok(outcome) => outcome,
            Err(_) => {
                self.process.reap().await?;
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "browser host shutdown deadline",
                ))
            }
        }
    }
}

impl HostProcess {
    fn pid(&self) -> io::Result<u32> {
        match self {
            Self::Direct(child) => child
                .id()
                .ok_or_else(|| io::Error::other("missing browser host PID")),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            Self::Page(page) => Ok(page.broker.pid()),
        }
    }

    fn has_exited(&mut self) -> io::Result<bool> {
        match self {
            Self::Direct(child) => Ok(child.try_wait()?.is_some()),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            Self::Page(page) => Ok(page.broker.has_exited()),
        }
    }

    fn supports(&self, requested: &HostLaunch) -> bool {
        match (self, requested) {
            (Self::Direct(_), HostLaunch::Direct) => true,
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            (Self::Direct(_), HostLaunch::Page(_)) => false,
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            (Self::Page(page), HostLaunch::Direct) => page.launch.connector_is_live(),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            // Every live window leasing the profile's connector shares the
            // running host instead of replacing it.
            (Self::Page(page), HostLaunch::Page(launch)) => page.serves(launch),
        }
    }

    async fn wait(&mut self) -> io::Result<()> {
        match self {
            Self::Direct(child) => {
                let status = child.wait().await?;
                if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(format!(
                        "browser host exited with {status}"
                    )))
                }
            }
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            Self::Page(page) => {
                let exit = page.broker.wait().await?;
                if exit.exit_code == Some(0) {
                    Ok(())
                } else {
                    Err(io::Error::other(format!(
                        "browser host exited with code {:?} and signal {:?}",
                        exit.exit_code, exit.signal
                    )))
                }
            }
        }
    }

    async fn reap(&mut self) -> io::Result<()> {
        match self {
            Self::Direct(child) => terminate(child).await,
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            Self::Page(page) => timeout(DEADLINE, async {
                page.broker.terminate().await?;
                page.broker.wait().await?;
                Ok(())
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "browser host reap deadline"))?,
        }
    }
}

async fn verify_launch(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncRead + Unpin),
    opening: [u8; RECORD_BYTES],
) -> io::Result<()> {
    timeout(DEADLINE, async {
        input.write_all(&opening).await?;
        input.flush().await?;
        let mut received = [0; RECORD_BYTES];
        output.read_exact(&mut received).await?;
        match bootstrap_status(opening, received) {
            Some(BootstrapStatus::Accepted) => Ok(()),
            Some(BootstrapStatus::ProfileBusy) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "browser profile already in use",
            )),
            Some(BootstrapStatus::ProfileUnavailable) => Err(io::Error::other(
                "browser host could not open its private profile",
            )),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "browser host answered with the wrong launch proof",
            )),
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "browser host startup deadline"))?
}

fn status_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "browser status deadline")
}

async fn query_renderer(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncRead + Unpin),
    querying: &mut bool,
) -> io::Result<RendererStatus> {
    // Both operations are single-byte and cancellation-safe.
    if !*querying {
        if input.write(&[QUERY_RENDERER]).await? != 1 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "browser query was not sent",
            ));
        }
        *querying = true;
    }
    let mut reply = [0];
    if output.read(&mut reply).await? != 1 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "browser host closed its reply pipe",
        ));
    }
    *querying = false;
    RendererStatus::decode(reply[0]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid browser renderer status",
        )
    })
}

enum WorkspaceHost {
    Starting {
        mode: HostLaunch,
        task: JoinSet<io::Result<BrowserHost>>,
    },
    Running(Box<BrowserHost>),
}

type HostSlot = Arc<Mutex<Option<WorkspaceHost>>>;

#[derive(Default)]
pub(crate) struct BrowserHosts {
    hosts: Mutex<BTreeMap<PathBuf, HostSlot>>,
    /// Workspace clients (main windows) sharing each profile's host.
    users: std::sync::Mutex<BTreeMap<PathBuf, BTreeSet<ClientId>>>,
    /// One page connector per profile, leased by every window showing it.
    connectors: PageConnectors,
    closed: AtomicBool,
}

impl BrowserHosts {
    /// Lease the profile's shared page connector for one window.
    #[cfg_attr(not(all(target_os = "macos", feature = "native-ui")), allow(dead_code))]
    pub(crate) async fn lease_connector(
        &self,
        profile: &Path,
        reaches_client_network: bool,
    ) -> io::Result<PageConnector> {
        self.ensure_open()?;
        let mut nonce = [0; 32];
        cate_foundation::fill_random(&mut nonce)?;
        self.connectors
            .lease(profile, nonce, reaches_client_network)
            .await
    }

    /// Every connection from now on follows this setting, and the ones that
    /// followed another end.
    pub(crate) async fn set_proxy(&self, setting: &str) {
        self.connectors.set_proxy(setting).await;
    }

    pub(crate) async fn open(&self, executable: &Path, directory: PathBuf) -> io::Result<u32> {
        self.open_with_stages(executable, directory, None, None)
            .await
    }

    pub(crate) async fn open_with_stages(
        &self,
        executable: &Path,
        directory: PathBuf,
        pdf: Option<&Path>,
        diagram: Option<&Path>,
    ) -> io::Result<u32> {
        let mut entry = self.launch_slot(&directory).await?;
        let host = Self::ensure_host(
            &mut entry,
            executable,
            directory,
            ResourceStages {
                pdf: pdf.map(Path::to_owned),
                diagram: diagram.map(Path::to_owned),
            },
        )
        .await?;
        host.process.pid()
    }

    async fn launch_slot(
        &self,
        directory: &Path,
    ) -> io::Result<OwnedMutexGuard<Option<WorkspaceHost>>> {
        // Only work on the index while acquiring a slot. A stalled child
        // holds its own workspace slot and leaves other workspaces available.
        let slot = {
            let mut hosts = self.hosts.lock().await;
            self.ensure_open()?;
            hosts.retain(|_, slot| {
                Arc::strong_count(slot) > 1 || slot.try_lock().map_or(true, |entry| entry.is_some())
            });
            Arc::clone(hosts.entry(directory.to_owned()).or_default())
        };
        let entry = slot.lock_owned().await;
        self.ensure_open()?;
        Ok(entry)
    }

    fn ensure_open(&self) -> io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "browser hosts are shut down",
            ));
        }
        Ok(())
    }

    async fn ensure_host<'a>(
        entry: &'a mut Option<WorkspaceHost>,
        executable: &Path,
        directory: PathBuf,
        stages: ResourceStages,
    ) -> io::Result<&'a mut BrowserHost> {
        Self::ensure_mode(entry, executable, directory, stages, HostLaunch::Direct).await
    }

    async fn ensure_mode<'a>(
        entry: &'a mut Option<WorkspaceHost>,
        executable: &Path,
        directory: PathBuf,
        stages: ResourceStages,
        mode: HostLaunch,
    ) -> io::Result<&'a mut BrowserHost> {
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        if let HostLaunch::Page(launch) = &mode
            && !launch.is_live()
        {
            return Err(no_host());
        }
        let replacing = matches!(entry, Some(WorkspaceHost::Starting { mode: current, .. })
            if !current.matches(&mode));
        if let Err(error) = resolve_host(entry).await
            && !replacing
        {
            return Err(error);
        }
        if let Some(WorkspaceHost::Running(running)) = entry.as_mut() {
            let live = !running.process.has_exited()?;
            let control_open = running.control_is_open();
            let reusable = control_open && running.process.supports(&mode);
            if live && !reusable {
                if control_open
                    && (matches!(running.pdf, pdf::State::Open(_))
                        || matches!(running.diagram, diagram::State::Open(_)))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "a browser preview is using the workspace profile",
                    ));
                }
                // Give the old host its bounded EOF shutdown before opening
                // the same profile with a replacement control connection.
                if let Err(error) = running.stop().await
                    && !running.process.has_exited()?
                {
                    return Err(error);
                }
            }
            if !live || !reusable {
                *entry = None;
            }
        }
        entry.get_or_insert_with(|| {
            let executable = executable.to_owned();
            let stages = stages.clone();
            let task_mode = mode.clone();
            let mut launch = JoinSet::new();
            launch.spawn(async move {
                let profile_directory = directory.clone();
                let prepared = tokio::task::spawn_blocking(move || {
                    prepare_private_directory(
                        profile_directory
                            .parent()
                            .expect("browser directory parent"),
                    )?;
                    prepare_private_directory(&profile_directory)
                })
                .await
                .map_err(io::Error::other)
                .flatten();
                match task_mode {
                    HostLaunch::Direct => {
                        prepared?;
                        BrowserHost::launch(&executable, &directory, stages).await
                    }
                    #[cfg(all(target_os = "macos", feature = "native-ui"))]
                    HostLaunch::Page(launch) => {
                        prepared
                            .map_err(|error| macos_page::page_error("profile-prepare", error))?;
                        BrowserHost::launch_page(&directory, stages, launch).await
                    }
                }
            });
            WorkspaceHost::Starting {
                mode: mode.clone(),
                task: launch,
            }
        });
        let host = resolve_host(entry).await?.ok_or_else(no_host)?;
        if !host.process.supports(&mode) {
            return Err(no_host());
        }
        if stages.pdf.is_some() && host.stages.pdf != stages.pdf
            || stages.diagram.is_some() && host.stages.diagram != stages.diagram
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "workspace browser is already using a different asset configuration",
            ));
        }
        Ok(host)
    }

    pub(crate) async fn with_host<T>(
        &self,
        directory: &Path,
        operation: impl AsyncFnOnce(&mut BrowserHost) -> io::Result<T>,
    ) -> io::Result<T> {
        self.with_present_host(directory, operation)
            .await?
            .ok_or_else(no_host)
    }

    pub(crate) async fn with_present_host<T>(
        &self,
        directory: &Path,
        operation: impl AsyncFnOnce(&mut BrowserHost) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(None);
        };
        let mut entry = timeout(DEADLINE, slot.lock()).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "browser control admission deadline",
            )
        })?;
        let Some(host) = resolve_host(&mut entry).await? else {
            return Ok(None);
        };
        if !host.process.supports(&HostLaunch::Direct) {
            return Ok(None);
        }
        operation(host).await.map(Some)
    }

    pub(crate) async fn status(&self, directory: &Path) -> io::Result<RendererStatus> {
        let slot = self
            .hosts
            .lock()
            .await
            .get(directory)
            .cloned()
            .ok_or_else(no_host)?;
        let mut entry = timeout(DEADLINE, slot.lock()).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "browser control admission deadline",
            )
        })?;
        let host = resolve_host(&mut entry).await?.ok_or_else(no_host)?;
        if !host.process.supports(&HostLaunch::Direct) {
            return Err(no_host());
        }
        match host.renderer_status().await {
            Ok(status) => Ok(status),
            Err(error) => {
                // A cancelled reap leaves ownership here for the next open or close.
                if host.process.has_exited().unwrap_or(false) || host.process.reap().await.is_ok() {
                    *entry = None;
                }
                Err(error)
            }
        }
    }

    /// Record a workspace client that shares this profile's host until it
    /// releases it.
    pub(crate) fn attach(&self, directory: &Path, user: &ClientId) {
        self.users
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(directory.to_owned())
            .or_default()
            .insert(user.clone());
    }

    /// Release `user`'s share. The host closes once no attached client remains.
    pub(crate) async fn release(
        &self,
        directory: &Path,
        user: Option<&ClientId>,
    ) -> io::Result<()> {
        {
            let mut users = self
                .users
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(attached) = users.get_mut(directory) {
                if let Some(user) = user {
                    attached.remove(user);
                }
                if !attached.is_empty() {
                    return Ok(());
                }
                users.remove(directory);
            }
        }
        self.close(directory).await
    }

    pub(crate) async fn close(&self, directory: &Path) -> io::Result<()> {
        let slot = self.hosts.lock().await.get(directory).cloned();
        if let Some(slot) = slot {
            let mut entry = slot.lock().await;
            close_host(&mut entry).await?;
        }
        Ok(())
    }

    pub(crate) async fn shutdown(&self) -> io::Result<()> {
        let hosts = {
            let mut hosts = self.hosts.lock().await;
            self.closed.store(true, Ordering::Release);
            std::mem::take(&mut *hosts)
        };
        let mut outcome = Ok(());
        for slot in hosts.into_values() {
            let mut entry = slot.lock().await;
            let result = close_host(&mut entry).await;
            if outcome.is_ok() {
                outcome = result;
            }
        }
        outcome
    }
}

fn no_host() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "workspace browser host is unavailable",
    )
}

async fn resolve_host(entry: &mut Option<WorkspaceHost>) -> io::Result<Option<&mut BrowserHost>> {
    if let Some(WorkspaceHost::Starting { task, .. }) = entry {
        let result = match task.join_next().await {
            Some(result) => result.map_err(io::Error::other).and_then(|host| host),
            None => Err(no_host()),
        };
        match result {
            Ok(host) => *entry = Some(WorkspaceHost::Running(Box::new(host))),
            Err(error) => {
                // A failed launch leaves the profile slot available for a new attempt.
                *entry = None;
                return Err(error);
            }
        }
    }
    Ok(match entry {
        Some(WorkspaceHost::Running(host)) => Some(host),
        _ => None,
    })
}

async fn close_host(entry: &mut Option<WorkspaceHost>) -> io::Result<()> {
    let Some(host) = resolve_host(entry).await? else {
        return Ok(());
    };
    let outcome = host.stop().await;
    if host.process.has_exited()? {
        *entry = None;
    }
    outcome
}

async fn terminate(child: &mut Child) -> io::Result<()> {
    child.start_kill()?;
    timeout(DEADLINE, child.wait())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "browser host reap deadline"))??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{
        future::{Future, poll_fn},
        os::unix::fs::PermissionsExt,
        task::Poll,
    };

    fn stalled_host() -> (BrowserHost, rustix::process::Pid) {
        let mut child = Command::new("/bin/sleep")
            .arg("60")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(child.id().unwrap().try_into().unwrap()).unwrap();
        let control = BrowserFrameProbe::accepted(
            Box::new(child.stdin.take().unwrap()) as BrowserInput,
            Box::new(child.stdout.take().unwrap()) as BrowserOutput,
        );
        let host = BrowserHost::accepted(
            HostProcess::Direct(child),
            control,
            ResourceStages::default(),
        );
        (host, pid)
    }

    fn echo_host(root: &Path) -> PathBuf {
        let path = root.join("echo-host");
        std::fs::write(&path, "#!/bin/sh\nexec /bin/cat\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[tokio::test]
    async fn an_echoing_native_child_does_not_authenticate_as_the_browser_host() {
        let fixture = TestRun::new().unwrap();
        assert!(matches!(
            BrowserHost::start(&echo_host(fixture.root()), fixture.root()).await,
            Err(error) if error.kind() == io::ErrorKind::InvalidData
        ));
    }

    #[tokio::test]
    async fn failed_launch_observed_after_open_cancellation_leaves_the_slot_reusable() {
        let fixture = TestRun::new().unwrap();
        let executable = echo_host(fixture.root());
        let directory = fixture.root().join("browser");
        let hosts = BrowserHosts::default();
        let mut opening = Box::pin(hosts.open(&executable, directory.clone()));
        assert!(poll_fn(|cx| Poll::Ready(opening.as_mut().poll(cx).is_pending())).await);
        drop(opening);

        let error = hosts
            .with_present_host(&directory, async |_| Ok(()))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            hosts
                .with_present_host(&directory, async |_| Ok(()))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            hosts.status(&directory).await.unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );

        // This process preserves the opening record's nonce and accepts it.
        // It exits normally when the parent closes the second launch's pipe.
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\n/bin/dd bs=1 count=8 of=/dev/null 2>/dev/null\nprintf 'CATEB\\000\\{:03o}A'\nexec /bin/cat\n",
                cate_protocol::browser_host::BOOTSTRAP_VERSION
            ),
        )
        .unwrap();
        let pid = hosts.open(&executable, directory.clone()).await.unwrap();
        assert_ne!(pid, 0);
        hosts.close(&directory).await.unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_query_keeps_its_unread_reply() {
        let (launcher, mut peer) = tokio::io::duplex(8);
        let (mut output, mut input) = tokio::io::split(launcher);
        let mut querying = false;
        let mut wait = Box::pin(query_renderer(&mut input, &mut output, &mut querying));
        assert!(poll_fn(|cx| Poll::Ready(wait.as_mut().poll(cx).is_pending())).await);
        assert_eq!(peer.read_u8().await.unwrap(), QUERY_RENDERER);
        drop(wait);
        assert!(querying);

        peer.write_u8(RendererStatus::Unavailable.encode())
            .await
            .unwrap();
        assert_eq!(
            query_renderer(&mut input, &mut output, &mut querying)
                .await
                .unwrap(),
            RendererStatus::Unavailable
        );
        assert!(!querying);
        drop(input);
        drop(output);
        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_page_frame_and_pdf_capture_share_the_owned_control_pair() {
        use cate_model::PanelId;
        use cate_protocol::browser_host::{
            OPEN_PDF, PULL_PAGE_FRAME, PageFrameRequest, ProbeFrameStatus, RELEASE_PROBE_FRAME,
        };

        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(128);
        let (mut host, _) = stalled_host();
        host.control = Some(BrowserFrameProbe::accepted(
            Box::new(input),
            Box::new(output),
        ));
        host.pdf = pdf::State::Available;
        let peer = tokio::spawn(async move {
            assert_eq!(host_input.read_u8().await.unwrap(), PULL_PAGE_FRAME);
            let mut header = [0; cate_protocol::browser_host::PAGE_FRAME_HEADER_BYTES];
            host_input.read_exact(&mut header).await.unwrap();
            let request = PageFrameRequest::decode(header).unwrap();
            let mut url = vec![0; usize::from(request.url_bytes)];
            host_input.read_exact(&mut url).await.unwrap();
            assert_eq!(url, b"http://localhost/page");
            host_output
                .write_u8(ProbeFrameStatus::Ok as u8)
                .await
                .unwrap();
            host_output.write_u64(1).await.unwrap();

            assert_eq!(host_input.read_u8().await.unwrap(), OPEN_PDF);
            assert_eq!(host_input.read_u64().await.unwrap(), 5);
            let mut pdf = [0; 5];
            host_input.read_exact(&mut pdf).await.unwrap();
            assert_eq!(&pdf, b"%PDF-");
            host_output.write_u8(0).await.unwrap();
            host_output
                .write_all(b"cate-pdf://00000000000000000000000000000001")
                .await
                .unwrap();

            assert_eq!(host_input.read_u8().await.unwrap(), RELEASE_PROBE_FRAME);
            assert_eq!(host_input.read_u64().await.unwrap(), 1);
            host_output
                .write_u8(ProbeFrameStatus::Ok as u8)
                .await
                .unwrap();
        });
        let demand = FrameDemand {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab: 1,
            navigation: 1,
            viewport: 1,
            host: 1,
        };
        let ProbePull::Frame(frame) = host
            .control
            .as_mut()
            .unwrap()
            .pull_page(&demand, 64, 64, "http://localhost/page")
            .await
            .unwrap()
        else {
            panic!("expected a page frame");
        };
        let origin = host.open_pdf(5, b"%PDF-".as_slice()).await.unwrap();
        assert_eq!(
            origin.as_str(),
            "cate-pdf://00000000000000000000000000000001"
        );
        assert!(
            host.control
                .as_mut()
                .unwrap()
                .finish(frame, Some(()))
                .await
                .unwrap()
        );
        peer.await.unwrap();

        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        {
            let connector = PageConnector::bind("127.0.0.1:0".parse().unwrap(), [7; 32])
                .await
                .unwrap();
            let mut slot = Some(WorkspaceHost::Running(Box::new(host)));
            let fixture = TestRun::new().unwrap();
            let result = BrowserHosts::ensure_mode(
                &mut slot,
                &fixture.root().join("unused"),
                fixture.root().to_owned(),
                ResourceStages::default(),
                HostLaunch::Page(connector.page_launch()),
            )
            .await;
            assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
            assert!(matches!(slot, Some(WorkspaceHost::Running(host))
                if matches!(host.pdf, pdf::State::Open(ref open) if open == &origin)));
        }
    }

    #[tokio::test]
    async fn a_cancelled_query_keeps_its_deadline_and_reaps_the_stalled_child() {
        use rustix::process::test_kill_process;

        let fixture = TestRun::new().unwrap();
        let directory = fixture.root().join("browser");
        prepare_private_directory(&directory).unwrap();
        let (host, pid) = stalled_host();
        let hosts = BrowserHosts::default();
        hosts.hosts.lock().await.insert(
            directory.clone(),
            Arc::new(Mutex::new(Some(WorkspaceHost::Running(Box::new(host))))),
        );

        tokio::time::pause();
        let mut status = Box::pin(hosts.status(&directory));
        assert!(poll_fn(|cx| Poll::Ready(status.as_mut().poll(cx).is_pending())).await);
        tokio::time::advance(DEADLINE / 2).await;
        drop(status);
        let mut retried = Box::pin(hosts.status(&directory));
        assert!(poll_fn(|cx| Poll::Ready(retried.as_mut().poll(cx).is_pending())).await);
        tokio::time::advance(DEADLINE / 2 + Duration::from_millis(1)).await;
        tokio::time::resume();
        assert_eq!(
            timeout(Duration::from_secs(1), retried)
                .await
                .expect("the retry uses the original browser deadline")
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(test_kill_process(pid), Err(rustix::io::Errno::SRCH));
        assert_eq!(
            hosts.status(&directory).await.unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );

        // The echoing fixture deliberately fails proof for the new launch.
        let error = hosts
            .open(&echo_host(fixture.root()), directory)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn cancelling_workspace_close_preserves_the_browser_shutdown_deadline() {
        use rustix::process::test_kill_process;

        let (host, pid) = stalled_host();
        let mut entry = Some(WorkspaceHost::Running(Box::new(host)));
        tokio::time::pause();
        let mut closing = Box::pin(close_host(&mut entry));
        assert!(poll_fn(|cx| Poll::Ready(closing.as_mut().poll(cx).is_pending())).await);
        drop(closing);
        tokio::time::advance(DEADLINE + Duration::from_millis(1)).await;
        tokio::time::resume();

        let error = timeout(Duration::from_secs(1), close_host(&mut entry))
            .await
            .expect("the retry uses the original browser shutdown deadline")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(entry.is_none());
        assert_eq!(test_kill_process(pid), Err(rustix::io::Errno::SRCH));
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    #[tokio::test]
    async fn replacement_launch_does_not_inherit_the_retired_connectors_error() {
        let fixture = TestRun::new().unwrap();
        let directory = fixture.root().join("browser");
        let executable = echo_host(fixture.root());
        let connector = PageConnector::bind("127.0.0.1:0".parse().unwrap(), [7; 32])
            .await
            .unwrap();
        let mode = HostLaunch::Page(connector.page_launch());
        let (finish, pending) = tokio::sync::oneshot::channel();
        let mut task = JoinSet::new();
        task.spawn(async {
            pending.await.unwrap();
            Err(io::ErrorKind::PermissionDenied.into())
        });
        let mut entry = Some(WorkspaceHost::Starting {
            mode: mode.clone(),
            task,
        });
        let mut opening = Box::pin(BrowserHosts::ensure_mode(
            &mut entry,
            &executable,
            directory.clone(),
            ResourceStages::default(),
            mode,
        ));
        assert!(poll_fn(|cx| Poll::Ready(opening.as_mut().poll(cx).is_pending())).await);
        drop(opening);
        drop(connector);
        finish.send(()).unwrap();

        let result = BrowserHosts::ensure_mode(
            &mut entry,
            &executable,
            directory,
            ResourceStages::default(),
            HostLaunch::Direct,
        )
        .await;
        // The new echo fixture reaches its own handshake and fails its proof.
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::InvalidData));
        assert!(entry.is_none());
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    #[tokio::test]
    async fn exact_page_retirement_leaves_another_connectors_startup_pending() {
        let fixture = TestRun::new().unwrap();
        let directory = fixture.root().join("browser");
        let old = PageConnector::bind("127.0.0.1:0".parse().unwrap(), [7; 32])
            .await
            .unwrap();
        let new = PageConnector::bind("127.0.0.1:0".parse().unwrap(), [8; 32])
            .await
            .unwrap();
        let (finish, pending) = tokio::sync::oneshot::channel();
        let mut task = JoinSet::new();
        task.spawn(async {
            pending.await.unwrap();
            Err(io::ErrorKind::PermissionDenied.into())
        });
        let slot = Arc::new(Mutex::new(Some(WorkspaceHost::Starting {
            mode: HostLaunch::Page(new.page_launch()),
            task,
        })));
        let hosts = BrowserHosts::default();
        hosts
            .hosts
            .lock()
            .await
            .insert(directory.clone(), slot.clone());
        let retired = old.page_launch();
        drop(old);
        timeout(Duration::ZERO, hosts.close_page_host(&directory, &retired))
            .await
            .expect("retirement must not wait for another connector")
            .unwrap();
        assert!(matches!(
            slot.lock().await.as_ref(),
            Some(WorkspaceHost::Starting { .. })
        ));

        finish.send(()).unwrap();
        // A window releases its connector lease before retiring its pages.
        let closing = new.page_launch();
        drop(new);
        let error = hosts
            .close_page_host(&directory, &closing)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(slot.lock().await.is_none());
    }

    #[tokio::test]
    async fn replacing_a_closed_control_waits_for_the_previous_hosts_profile_write() {
        let fixture = TestRun::new().unwrap();
        let release = fixture.root().join("release");
        let saved = fixture.root().join("saved");
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("/bin/cat >/dev/null; while [ ! -f \"$1\" ]; do /bin/sleep 0.01; done; printf saved > \"$2\"")
            .arg("browser-shutdown-fixture")
            .arg(&release)
            .arg(&saved)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut control = BrowserFrameProbe::accepted(
            Box::new(child.stdin.take().unwrap()) as BrowserInput,
            Box::new(child.stdout.take().unwrap()) as BrowserOutput,
        );
        control.close();
        let mut entry = Some(WorkspaceHost::Running(Box::new(BrowserHost::accepted(
            HostProcess::Direct(child),
            control,
            ResourceStages::default(),
        ))));
        let executable = echo_host(fixture.root());
        let directory = fixture.root().join("browser");
        let mut replacement = Box::pin(BrowserHosts::ensure_host(
            &mut entry,
            &executable,
            directory,
            ResourceStages::default(),
        ));
        assert!(poll_fn(|cx| Poll::Ready(replacement.as_mut().poll(cx).is_pending())).await);
        std::fs::write(release, []).unwrap();
        let error = replacement
            .await
            .err()
            .expect("replacement fails its bootstrap");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(saved).unwrap(), b"saved");
    }

    #[tokio::test]
    async fn a_held_workspace_slot_does_not_block_another_launch() {
        let fixture = TestRun::new().unwrap();
        let hosts = BrowserHosts::default();
        let stalled = fixture.root().join("stalled");
        let slot = HostSlot::default();
        hosts
            .hosts
            .lock()
            .await
            .insert(stalled.clone(), Arc::clone(&slot));
        let held = slot.lock().await;
        let mut close = Box::pin(hosts.close(&stalled));
        assert!(poll_fn(|cx| Poll::Ready(close.as_mut().poll(cx).is_pending())).await);

        assert!(matches!(
            timeout(
                Duration::from_secs(3),
                hosts.open(&echo_host(fixture.root()), fixture.root().join("independent")),
            ).await,
            Ok(Err(error)) if error.kind() == io::ErrorKind::InvalidData
        ));
        tokio::time::pause();
        let error = hosts.status(&stalled).await.unwrap_err();
        tokio::time::resume();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(held);
        close.await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_rejects_launches_waiting_on_a_detached_slot() {
        let hosts = BrowserHosts::default();
        let directory = Path::new("/browser-profile");
        let slot = HostSlot::default();
        hosts
            .hosts
            .lock()
            .await
            .insert(directory.to_owned(), slot.clone());
        let held = slot.lock().await;
        let mut launch = Box::pin(hosts.launch_slot(directory));
        assert!(poll_fn(|cx| Poll::Ready(launch.as_mut().poll(cx).is_pending())).await);
        let mut shutdown = Box::pin(hosts.shutdown());
        assert!(poll_fn(|cx| Poll::Ready(shutdown.as_mut().poll(cx).is_pending())).await);

        drop(held);
        assert!(matches!(
            launch.await,
            Err(error) if error.kind() == io::ErrorKind::NotConnected
        ));
        shutdown.await.unwrap();
        assert!(matches!(
            hosts.launch_slot(directory).await,
            Err(error) if error.kind() == io::ErrorKind::NotConnected
        ));
        assert!(hosts.hosts.lock().await.is_empty());
    }
}
