use super::{MachineSettings, PresenceOwner, ProcessLifetime};
use cate_model::EpochId;
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, runtime_rpc as rpc};
use cate_transport::RpcRequest;
use std::{
    future::pending,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    process::{Child, Command},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep_until},
};

mod lid;

pub(crate) use lid::LidTools;

const SUPPORTED: bool = cfg!(target_os = "macos");

#[cfg(all(test, target_os = "macos"))]
thread_local! {
    static TEST_ASSERTION_EXECUTABLE: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

type PowerReply = Result<rpc::PowerSnapshot, RpcError>;
type Request = (Wanted, oneshot::Sender<PowerReply>);

/// What a person asks of the computer.
enum Wanted {
    Awake(rpc::PowerChange),
    /// A keep-awake request also keeps the screen on.
    Screen(bool),
    /// Run on with the lid closed, for as long as that request lasts.
    Lid(bool),
}

/// What one computer brings to its power owner.
#[derive(Default)]
pub(crate) struct Computer {
    /// Replaces `caffeinate`.
    pub program: Option<PathBuf>,
    /// Whose `keepScreenOn` a request follows; without them the choice
    /// lasts as long as the owner.
    pub settings: Option<MachineSettings>,
    /// How to run with the lid closed; without it that is not offered.
    pub lid: Option<LidTools>,
}

#[derive(Clone)]
pub(crate) struct PowerHandle {
    requests: mpsc::Sender<Request>,
    state: watch::Receiver<rpc::PowerSnapshot>,
}

pub(crate) struct PowerOwner {
    handle: PowerHandle,
    stop: oneshot::Sender<()>,
    worker: JoinHandle<io::Result<()>>,
}

impl PowerOwner {
    /// Keep the machine awake while `demand` says so, or a person asks.
    pub(crate) fn start(epoch: EpochId, demand: watch::Receiver<bool>, computer: Computer) -> Self {
        let keep_screen_on = computer
            .settings
            .as_ref()
            .is_some_and(|settings| settings.view().keep_screen_on());
        let (requests, receiver) = mpsc::channel(8);
        let (publication, state) = watch::channel(rpc::PowerSnapshot {
            epoch,
            revision: 0,
            supported: SUPPORTED,
            mode: rpc::KeepAwake::Off,
            expires_at_ms: None,
            automatic: false,
            keep_screen_on,
            can_keep_screen_on: SUPPORTED,
            lid: None,
            lid_refusal: None,
        });
        let (stop, stopped) = oneshot::channel();
        #[cfg(all(test, target_os = "macos"))]
        let computer = Computer {
            program: computer
                .program
                .or_else(|| TEST_ASSERTION_EXECUTABLE.with_borrow(Clone::clone)),
            ..computer
        };
        let worker = tokio::spawn(run(publication, receiver, stopped, demand, computer));
        Self {
            handle: PowerHandle { requests, state },
            stop,
            worker,
        }
    }

    pub(crate) fn handle(&self) -> PowerHandle {
        self.handle.clone()
    }

    pub(crate) async fn shutdown(self) -> io::Result<()> {
        let _ = self.stop.send(());
        self.worker.await.map_err(io::Error::other)?
    }
}

impl PowerHandle {
    pub(crate) fn subscribe(&self) -> watch::Receiver<rpc::PowerSnapshot> {
        self.state.clone()
    }

    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        match rpc::Call::decode(request.method, request.params) {
            Ok(rpc::Call::PowerStatus(())) if self.requests.is_closed() => Reply::Error(stopped()),
            Ok(rpc::Call::PowerStatus(())) => {
                rpc::PowerStatus::reply(&self.state.borrow()).expect("power status serializes")
            }
            Ok(rpc::Call::SetKeepAwake(change)) => match self.change(change).await {
                Ok(snapshot) => {
                    rpc::SetKeepAwake::reply(&snapshot).expect("power status serializes")
                }
                Err(error) => Reply::Error(error),
            },
            Ok(rpc::Call::SetKeepScreenOn(on)) => match self.ask(Wanted::Screen(on)).await {
                Ok(snapshot) => {
                    rpc::SetKeepScreenOn::reply(&snapshot).expect("power status serializes")
                }
                Err(error) => Reply::Error(error),
            },
            Ok(rpc::Call::SetLid(on)) => match self.ask(Wanted::Lid(on)).await {
                Ok(snapshot) => rpc::SetLid::reply(&snapshot).expect("power status serializes"),
                Err(error) => Reply::Error(error),
            },
            Ok(rpc::Call::PollPowerStatus(after)) => match self.poll(after).await {
                Ok(snapshot) => {
                    rpc::PollPowerStatus::reply(&snapshot).expect("power status serializes")
                }
                Err(error) => Reply::Error(error),
            },
            Ok(_) => unreachable!("power dispatch"),
            Err(error) => Reply::Error(error),
        }
    }

    async fn poll(&self, after: rpc::PowerCursor) -> PowerReply {
        if self.requests.is_closed() {
            return Err(stopped());
        }
        let mut state = self.subscribe();
        let current = state.borrow().clone();
        if after.epoch == current.epoch && after.revision > current.revision {
            return Err(error(
                RpcErrorCode::Conflict,
                "power revision is ahead of the runtime",
            ));
        }
        let changed = async {
            state
                .wait_for(|snapshot| {
                    snapshot.epoch != after.epoch
                        || snapshot.revision != after.revision
                        || snapshot.automatic != after.automatic
                })
                .await
                .map(|snapshot| snapshot.clone())
        };
        match tokio::time::timeout(Duration::from_secs(25), changed).await {
            Ok(Ok(snapshot)) => Ok(snapshot),
            Ok(Err(_)) => Err(stopped()),
            Err(_) => Ok(state.borrow().clone()),
        }
    }

    async fn change(&self, change: rpc::PowerChange) -> PowerReply {
        self.ask(Wanted::Awake(change)).await
    }

    async fn ask(&self, wanted: Wanted) -> PowerReply {
        let (reply, result) = oneshot::channel();
        self.requests
            .try_send((wanted, reply))
            .map_err(|send| match send {
                mpsc::error::TrySendError::Full(_) => error(
                    RpcErrorCode::ResourceExhausted,
                    "power request capacity reached",
                ),
                mpsc::error::TrySendError::Closed(_) => stopped(),
            })?;
        result.await.map_err(|_| stopped())?
    }
}

struct Assertion {
    child: Child,
    expiry: Option<Expiry>,
}

struct Expiry {
    deadline: Instant,
    unix_ms: u64,
}

impl Assertion {
    fn start(mode: rpc::KeepAwake, program: Option<&Path>, screen: bool) -> io::Result<Self> {
        let mut command = Command::new(program.unwrap_or(Path::new("/usr/bin/caffeinate")));
        if screen {
            command.arg("-d");
        }
        command
            .arg("-i")
            .arg("-w")
            .arg(std::process::id().to_string());
        let expiry = if let rpc::KeepAwake::Timed { seconds } = mode {
            command.arg("-t").arg(seconds.to_string());
            let duration = Duration::from_secs(u64::from(seconds));
            let deadline = Instant::now() + duration;
            let wall_deadline = (SystemTime::now() + duration)
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?;
            let unix_ms = u64::try_from(wall_deadline.as_millis()).map_err(io::Error::other)?;
            Some(Expiry { deadline, unix_ms })
        } else {
            None
        };
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self { child, expiry })
    }

    async fn stop(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.kill().await?;
        }
        Ok(())
    }
}

async fn ending(assertion: Option<&mut Assertion>) -> io::Result<()> {
    let Some(assertion) = assertion else {
        return pending().await;
    };
    tokio::select! {
        () = wait_until(assertion.expiry.as_ref().map(|expiry| expiry.deadline)) => Ok(()),
        result = assertion.child.wait() => result.map(|_| ()),
    }
}

async fn wait_until(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        sleep_until(deadline).await;
    } else {
        pending::<()>().await;
    }
}

/// Whether a workspace is kept going: an agent's turn, a client in use, or on
/// a server any program in a terminal. Runs while the workspace's presence is
/// there.
pub(crate) async fn follow_demand(
    mut process_lifetime: watch::Receiver<ProcessLifetime>,
    presence: PresenceOwner,
    demand: watch::Sender<bool>,
    server: bool,
) {
    let mut activity_open = true;
    let mut presence_changes = presence.changes();
    loop {
        let (agent_active, program_active) = {
            let lifetime = process_lifetime.borrow_and_update();
            (
                activity_open && lifetime.agent_active,
                activity_open && lifetime.program_active,
            )
        };
        let attentive_until = presence.attentive_until();
        let requested = (server && program_active) || agent_active || attentive_until.is_some();
        demand.send_if_modified(|last| std::mem::replace(last, requested) != requested);
        tokio::select! {
            changed = process_lifetime.changed(), if activity_open => {
                activity_open = changed.is_ok();
            }
            changed = presence_changes.changed() => {
                if changed.is_err() { return; }
            }
            () = wait_until(attentive_until) => {}
        }
    }
}

/// The result of `task`, or never without one.
async fn done<T>(task: &mut Option<JoinHandle<T>>) -> io::Result<T> {
    let Some(running) = task else {
        return pending().await;
    };
    let result = running.await.map_err(io::Error::other);
    *task = None;
    result
}

async fn exited(token: &mut Option<Child>) {
    match token {
        Some(token) => {
            let _ = token.wait().await;
        }
        None => pending().await,
    }
}

/// The lid's keeper and what is on the way to one.
#[derive(Default)]
struct Lid {
    tools: Option<LidTools>,
    detecting: Option<JoinHandle<Option<bool>>>,
    asking: Option<JoinHandle<Result<Option<Child>, String>>>,
    restoring: Option<JoinHandle<Result<bool, String>>>,
    /// Dropping it ends the keeper.
    token: Option<Child>,
}

impl Lid {
    fn start(tools: Option<LidTools>) -> Self {
        let detecting = tools
            .clone()
            .map(|tools| tokio::spawn(async move { tools.detect().await }));
        Self {
            tools,
            detecting,
            ..Self::default()
        }
    }

    /// Lets the machine sleep again; asks nothing. Sleep a restart left off
    /// stays, since only the person can change that.
    fn release(&mut self, state: &watch::Sender<rpc::PowerSnapshot>) {
        if let Some(asking) = self.asking.take() {
            asking.abort();
        }
        self.token = None;
        if matches!(
            state.borrow().lid,
            Some(rpc::LidState::Asking | rpc::LidState::On)
        ) {
            publish(state, |snapshot| snapshot.lid = Some(rpc::LidState::Off));
        }
    }

    fn set(&mut self, on: bool, state: &watch::Sender<rpc::PowerSnapshot>) -> PowerReply {
        let current = state.borrow().lid;
        let (Some(tools), Some(current)) = (self.tools.clone(), current) else {
            return Err(error(RpcErrorCode::Incompatible, "This machine has no lid"));
        };
        if on {
            if self.asking.is_none() && self.token.is_none() {
                self.asking = Some(tokio::spawn(async move { tools.start().await }));
                publish(state, |snapshot| {
                    snapshot.lid = Some(rpc::LidState::Asking);
                    snapshot.lid_refusal = None;
                });
            }
        } else if current == rpc::LidState::Left {
            if self.restoring.is_none() {
                self.restoring = Some(tokio::spawn(async move { tools.restore().await }));
                publish(state, |snapshot| snapshot.lid_refusal = None);
            }
        } else {
            self.release(state);
        }
        Ok(state.borrow().clone())
    }
}

/// A change a person can see.
fn publish(
    state: &watch::Sender<rpc::PowerSnapshot>,
    change: impl FnOnce(&mut rpc::PowerSnapshot),
) {
    state.send_modify(|snapshot| {
        change(snapshot);
        snapshot.revision = snapshot.revision.saturating_add(1);
    });
}

async fn run(
    state: watch::Sender<rpc::PowerSnapshot>,
    mut requests: mpsc::Receiver<Request>,
    mut stop: oneshot::Receiver<()>,
    mut demand: watch::Receiver<bool>,
    computer: Computer,
) -> io::Result<()> {
    let program = computer.program;
    let settings = computer.settings;
    let mut screen_setting = settings.as_ref().map(MachineSettings::view);
    let mut lid = Lid::start(computer.lid);
    let mut assertion = None;
    let mut automatic = None;
    let mut last = None;
    let mut automatic_requested = false;
    loop {
        let requested = *demand.borrow_and_update();
        if requested != automatic_requested {
            reconcile_automatic(&state, &mut automatic, requested, program.as_deref()).await?;
            automatic_requested = requested;
        }
        tokio::select! {
            biased;
            _ = &mut stop => break,
            changed = demand.changed() => {
                if changed.is_err() { break; }
            }
            on = async {
                if let Some(view) = screen_setting.as_mut()
                    && view.changed().await.is_ok()
                {
                    return view.keep_screen_on();
                }
                pending().await
            } => {
                // An assertion that cannot start keeps the old one.
                let _ = screen(&state, on, &mut assertion, program.as_deref()).await;
            }
            ended = ending(automatic.as_mut()) => {
                ended?;
                // Retry a helper that exits early when automatic power is next requested.
                reconcile_automatic(&state, &mut automatic, false, program.as_deref()).await?;
            }
            ended = ending(assertion.as_mut()) => {
                ended?;
                assertion.take().expect("owned assertion").stop().await?;
                lid.release(&state);
                publish(&state, |snapshot| {
                    snapshot.mode = rpc::KeepAwake::Off;
                    snapshot.expires_at_ms = None;
                });
                last = None;
            }
            found = done(&mut lid.detecting) => {
                if let Some(left) = found? {
                    let found = if left { rpc::LidState::Left } else { rpc::LidState::Off };
                    publish(&state, |snapshot| snapshot.lid = Some(found));
                }
            }
            asked = done(&mut lid.asking) => {
                match asked? {
                    Ok(Some(token)) => {
                        lid.token = Some(token);
                        // It goes with a keep-awake request, so it starts one.
                        if assertion.is_none() {
                            let screen = state.borrow().keep_screen_on;
                            assertion = Assertion::start(
                                rpc::KeepAwake::UntilStopped, program.as_deref(), screen,
                            ).ok();
                        }
                        if assertion.is_some() {
                            publish(&state, |snapshot| {
                                snapshot.lid = Some(rpc::LidState::On);
                                if snapshot.mode == rpc::KeepAwake::Off {
                                    snapshot.mode = rpc::KeepAwake::UntilStopped;
                                }
                            });
                        } else {
                            lid.release(&state);
                        }
                    }
                    Ok(None) => lid.release(&state),
                    Err(refusal) => {
                        lid.release(&state);
                        publish(&state, |snapshot| snapshot.lid_refusal = Some(refusal));
                    }
                }
            }
            restored = done(&mut lid.restoring) => {
                match restored? {
                    Ok(true) => publish(&state, |snapshot| snapshot.lid = Some(rpc::LidState::Off)),
                    Ok(false) => {}
                    Err(refusal) => publish(&state, |snapshot| snapshot.lid_refusal = Some(refusal)),
                }
            }
            () = exited(&mut lid.token) => {
                // The keeper ended it: a low battery.
                lid.release(&state);
            }
            request = requests.recv() => {
                let Some((wanted, reply)) = request else { break };
                let result = match wanted {
                    Wanted::Awake(change) => {
                        let previous = state.borrow().clone();
                        let result = apply(change, previous.clone(), &mut last, &mut assertion, program.as_deref()).await;
                        if let Ok(snapshot) = &result && *snapshot != previous {
                            state.send_replace(snapshot.clone());
                        }
                        if result.is_ok() && assertion.is_none() {
                            lid.release(&state);
                        }
                        result.map(|_| state.borrow().clone())
                    }
                    Wanted::Screen(on) => {
                        match choose_screen(&state, on, settings.as_ref()).await {
                            Ok(()) => screen(&state, on, &mut assertion, program.as_deref()).await,
                            Err(refused) => Err(refused),
                        }
                    }
                    Wanted::Lid(on) => lid.set(on, &state),
                };
                let _ = reply.send(result);
            }
        }
    }
    lid.release(&state);
    if let Some(mut assertion) = assertion {
        assertion.stop().await?;
    }
    reconcile_automatic(&state, &mut automatic, false, program.as_deref()).await?;
    Ok(())
}

/// Keeps a person's screen choice with the computer's settings.
async fn choose_screen(
    state: &watch::Sender<rpc::PowerSnapshot>,
    on: bool,
    settings: Option<&MachineSettings>,
) -> Result<(), RpcError> {
    if !state.borrow().can_keep_screen_on {
        return Err(error(
            RpcErrorCode::Incompatible,
            "this computer cannot keep its screen on",
        ));
    }
    if let Some(settings) = settings {
        settings
            .write(rpc::MachineSettingChange {
                key: "keepScreenOn".into(),
                value: on.into(),
            })
            .await?;
    }
    Ok(())
}

/// Lets a running request follow the screen choice.
async fn screen(
    state: &watch::Sender<rpc::PowerSnapshot>,
    on: bool,
    assertion: &mut Option<Assertion>,
    program: Option<&Path>,
) -> PowerReply {
    let current = state.borrow().clone();
    if !current.can_keep_screen_on {
        return Ok(current);
    }
    if current.keep_screen_on == on {
        return Ok(current);
    }
    if let Some(previous) = assertion.as_mut() {
        // A timed request keeps its end.
        let mode = previous
            .expiry
            .as_ref()
            .map_or(rpc::KeepAwake::UntilStopped, |expiry| {
                let left = expiry.deadline.saturating_duration_since(Instant::now());
                rpc::KeepAwake::Timed {
                    seconds: u32::try_from(left.as_secs()).unwrap_or(u32::MAX).max(1),
                }
            });
        let mut next = Assertion::start(mode, program, on).map_err(|_| {
            error(
                RpcErrorCode::Internal,
                "could not start the system sleep assertion",
            )
        })?;
        next.expiry = previous.expiry.take();
        let _ = previous.stop().await;
        *assertion = Some(next);
    }
    publish(state, |snapshot| snapshot.keep_screen_on = on);
    Ok(state.borrow().clone())
}

async fn reconcile_automatic(
    state: &watch::Sender<rpc::PowerSnapshot>,
    automatic: &mut Option<Assertion>,
    requested: bool,
    program: Option<&Path>,
) -> io::Result<()> {
    if requested && SUPPORTED {
        if automatic.is_none() {
            *automatic = Assertion::start(rpc::KeepAwake::UntilStopped, program, false).ok();
        }
    } else if let Some(mut assertion) = automatic.take() {
        assertion.stop().await?;
    }
    let holding = automatic.is_some();
    state.send_if_modified(|snapshot| {
        std::mem::replace(&mut snapshot.automatic, holding) != holding
    });
    Ok(())
}

async fn apply(
    change: rpc::PowerChange,
    mut current: rpc::PowerSnapshot,
    last: &mut Option<rpc::PowerChange>,
    assertion: &mut Option<Assertion>,
    program: Option<&Path>,
) -> PowerReply {
    if last.as_ref() == Some(&change) {
        return Ok(current);
    }
    if change.epoch != current.epoch || change.expected_revision != current.revision {
        return Err(error(RpcErrorCode::Conflict, "power state changed"));
    }
    if matches!(change.mode, rpc::KeepAwake::Timed { seconds } if !(1..=rpc::MAX_KEEP_AWAKE_SECONDS).contains(&seconds))
    {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "keep-awake duration is out of range",
        ));
    }
    if change.mode != rpc::KeepAwake::Off && !current.supported {
        return Err(error(
            RpcErrorCode::Incompatible,
            "machine keep-awake is unavailable on this platform",
        ));
    }
    if change.mode == rpc::KeepAwake::Off && current.mode == rpc::KeepAwake::Off {
        return Ok(current);
    }
    let revision = current
        .revision
        .checked_add(1)
        .ok_or_else(|| error(RpcErrorCode::ResourceExhausted, "power revision exhausted"))?;
    let next = if change.mode == rpc::KeepAwake::Off {
        None
    } else {
        Some(
            Assertion::start(change.mode, program, current.keep_screen_on).map_err(|_| {
                error(
                    RpcErrorCode::Internal,
                    "could not start the system sleep assertion",
                )
            })?,
        )
    };
    if let Some(previous) = assertion.as_mut() {
        previous.stop().await.map_err(|_| {
            error(
                RpcErrorCode::Internal,
                "could not reap the previous sleep assertion",
            )
        })?;
    }
    current.revision = revision;
    current.mode = change.mode;
    current.expires_at_ms = next
        .as_ref()
        .and_then(|assertion| assertion.expiry.as_ref())
        .map(|expiry| expiry.unix_ms);
    *assertion = next;
    *last = Some(change);
    Ok(current)
}

fn stopped() -> RpcError {
    error(RpcErrorCode::Gone, "workspace power owner stopped")
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn power_observation_heartbeats_and_wakes_on_automatic_changes() {
    let initial = rpc::PowerSnapshot {
        epoch: EpochId::new("power-observation").unwrap(),
        revision: 0,
        supported: true,
        mode: rpc::KeepAwake::Off,
        expires_at_ms: None,
        automatic: false,
        keep_screen_on: false,
        can_keep_screen_on: true,
        lid: None,
        lid_refusal: None,
    };
    let (publication, state) = watch::channel(initial.clone());
    let (requests, _receiver) = mpsc::channel(1);
    let handle = PowerHandle { requests, state };
    let start = Instant::now();
    assert_eq!(handle.poll(initial.cursor()).await.unwrap(), initial);
    assert_eq!(start.elapsed(), Duration::from_secs(25));

    let automatic = rpc::PowerSnapshot {
        automatic: true,
        ..initial.clone()
    };
    let (observed, ()) = tokio::join!(handle.poll(initial.cursor()), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        publication.send_replace(automatic.clone());
    });
    assert_eq!(observed.unwrap(), automatic);
    assert_eq!(start.elapsed(), Duration::from_secs(26));
    drop(publication);
    assert_eq!(
        handle.poll(automatic.cursor()).await.unwrap_err().code,
        RpcErrorCode::Gone
    );
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use cate_test_support::FixtureProcess;

    async fn has_assertion(pid: u32) -> bool {
        let output = Command::new("/usr/bin/pmset")
            .args(["-g", "assertions"])
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        let owner = format!("pid {pid}(caffeinate):");
        String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            line.trim_start().starts_with(&owner) && line.contains("PreventUserIdleSystemSleep")
        })
    }

    async fn wait_for_assertion(pid: u32, active: bool) {
        tokio::time::timeout(Duration::from_secs(3), async {
            while has_assertion(pid).await != active {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("native power assertion deadline");
    }

    #[tokio::test]
    async fn native_sleep_assertion_is_observed_and_released_when_reaped() {
        let mut assertion = Assertion::start(rpc::KeepAwake::UntilStopped, None, false).unwrap();
        let pid = assertion.child.id().unwrap();
        wait_for_assertion(pid, true).await;
        assertion.stop().await.unwrap();
        wait_for_assertion(pid, false).await;
        assert!(assertion.child.try_wait().unwrap().is_some());
    }

    #[tokio::test]
    async fn native_timeout_releases_the_sleep_assertion_without_a_runtime_timer() {
        let mut assertion =
            Assertion::start(rpc::KeepAwake::Timed { seconds: 2 }, None, false).unwrap();
        let pid = assertion.child.id().unwrap();
        wait_for_assertion(pid, true).await;
        wait_for_assertion(pid, false).await;
        assertion.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "subprocess entry point for the native parent-exit test"]
    async fn power_parent_fixture() {
        let assertion =
            Assertion::start(rpc::KeepAwake::Timed { seconds: 10 }, None, false).unwrap();
        println!("CATE_POWER_FIXTURE {}", assertion.child.id().unwrap());
        pending::<()>().await;
        drop(assertion);
    }

    #[tokio::test]
    async fn abrupt_parent_exit_releases_the_assertion_before_its_timeout() {
        let mut parent = FixtureProcess::spawn(
            std::process::Command::new(std::env::current_exe().unwrap()).args([
                "--ignored",
                "--exact",
                "workspace::power::tests::power_parent_fixture",
                "--nocapture",
            ]),
        )
        .unwrap();
        let pid: u32 =
            serde_json::from_value(parent.read_json("CATE_POWER_FIXTURE ").await.unwrap()).unwrap();
        wait_for_assertion(pid, true).await;
        parent.kill().unwrap();
        assert!(!parent.wait().await.unwrap().success());
        wait_for_assertion(pid, false).await;
    }

    #[tokio::test]
    async fn a_keep_awake_request_that_is_turned_off_releases_its_helper() {
        use cate_test_support::TestRun;
        use std::{fs, os::unix::fs::PermissionsExt, path::Path};

        tokio::time::timeout(Duration::from_secs(12), async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let helper = fixture.root().join("power-helper");
            let pid = fixture.root().join("power-helper.pid");
            let script = "#!/bin/sh\necho $$ > \"$0.new\"; /bin/mv \"$0.new\" \"$0.pid\"\nexec /bin/sleep 30\n";
            fs::write(&helper, script).unwrap();
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
            TEST_ASSERTION_EXECUTABLE.with_borrow_mut(|path| *path = Some(helper));

            let (_demand, demanded) = watch::channel(false);
            let epoch = EpochId::new("released").unwrap();
            let owner = PowerOwner::start(epoch.clone(), demanded, Computer::default());
            let change = |expected_revision, mode| rpc::PowerChange {
                epoch: epoch.clone(),
                expected_revision,
                mode,
            };
            let handle = owner.handle();
            let on = handle
                .change(change(0, rpc::KeepAwake::UntilStopped))
                .await
                .unwrap();
            while !pid.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let pid = fs::read_to_string(&pid).unwrap().trim().to_owned();
            let runs = || {
                std::process::Command::new("/bin/kill")
                    .args(["-0", &pid])
                    .stderr(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            };
            assert!(runs());
            handle
                .change(change(on.revision, rpc::KeepAwake::Off))
                .await
                .unwrap();
            while runs() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            TEST_ASSERTION_EXECUTABLE.with_borrow_mut(|path| *path = None);
            owner.shutdown().await.unwrap();
        })
        .await
        .expect("isolated power-helper deadline");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_automatic_helper_is_not_respawned_until_keep_awake_changes() {
        use cate_test_support::TestRun;
        use std::{
            fs,
            os::unix::fs::PermissionsExt,
            path::{Path, PathBuf},
        };

        struct RestoreExecutable(Option<PathBuf>);

        impl Drop for RestoreExecutable {
            fn drop(&mut self) {
                TEST_ASSERTION_EXECUTABLE.with_borrow_mut(|path| {
                    *path = self.0.take();
                });
            }
        }

        tokio::time::timeout(Duration::from_secs(12), async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let workspace = fixture.root().join("p");
            fs::create_dir(&workspace).unwrap();
            let config = crate::EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
            let endpoint = std::sync::Arc::new(config.acquire_local_endpoint().unwrap());
            let epoch = endpoint.epoch().clone();
            let presence = endpoint.open_presence().unwrap();

            let helper = fixture.root().join("power-helper");
            let calls = fixture.root().join("power-helper.calls");
            let release = fixture.root().join("power-helper.release");
            fs::write(
                &helper,
                br#"#!/bin/sh
printf '%s\n' "$*" >> "$0.calls"
if [ "$#" -eq 3 ]; then
    while [ ! -f "$0.release" ]; do /bin/sleep 0.02; done
    exit 127
fi
exec /bin/sleep 30
"#,
            )
            .unwrap();
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
            let _restore = RestoreExecutable(
                TEST_ASSERTION_EXECUTABLE.with_borrow_mut(|path| path.replace(helper)),
            );

            let mut active = ProcessLifetime::default();
            active.agent_active = true;
            let (activity, process_lifetime) = watch::channel(active);
            let (demand, demanded) = watch::channel(false);
            tokio::spawn(follow_demand(process_lifetime, presence, demand, false));
            let owner = PowerOwner::start(epoch.clone(), demanded, Computer::default());
            let handle = owner.handle();
            let mut status = handle.subscribe();
            status
                .wait_for(|snapshot| snapshot.automatic)
                .await
                .unwrap();
            fs::write(release, b"fail the automatic assertion").unwrap();
            status
                .wait_for(|snapshot| !snapshot.automatic)
                .await
                .unwrap();
            let parent_pid = std::process::id();
            let automatic_args = format!("-i -w {parent_pid}\n");
            assert_eq!(fs::read_to_string(&calls).unwrap(), automatic_args);

            let unchanged = rpc::PowerChange {
                epoch: epoch.clone(),
                expected_revision: 0,
                mode: rpc::KeepAwake::Off,
            };
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                activity.send_replace(active);
                let current = handle.change(unchanged.clone()).await.unwrap();
                assert!(!current.automatic);
                assert_eq!(current.mode, rpc::KeepAwake::Off);
                assert_eq!(fs::read_to_string(&calls).unwrap(), automatic_args);
            }

            let timed = rpc::PowerChange {
                epoch,
                expected_revision: 0,
                mode: rpc::KeepAwake::Timed { seconds: 60 },
            };
            let second = handle.change(timed.clone()).await.unwrap();
            assert_eq!(second.mode, timed.mode);
            assert!(second.expires_at_ms.is_some());
            assert!(!second.automatic);
            assert_eq!(handle.change(timed).await.unwrap(), second);
            let expected = format!("{automatic_args}-i -w {parent_pid} -t 60\n");
            while fs::read_to_string(&calls).unwrap().lines().count() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(fs::read_to_string(&calls).unwrap(), expected);
            owner.shutdown().await.unwrap();
        })
        .await
        .expect("isolated failed power-helper deadline");
    }
}
