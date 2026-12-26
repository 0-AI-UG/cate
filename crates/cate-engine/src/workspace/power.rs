use super::{PresenceOwner, ProcessLifetime};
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

const SUPPORTED: bool = cfg!(target_os = "macos");

#[cfg(all(test, target_os = "macos"))]
thread_local! {
    static TEST_ASSERTION_EXECUTABLE: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

type PowerReply = Result<rpc::PowerSnapshot, RpcError>;
type Request = (rpc::PowerChange, oneshot::Sender<PowerReply>);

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
    /// `program` replaces `caffeinate`.
    pub(crate) fn start(
        epoch: EpochId,
        demand: watch::Receiver<bool>,
        program: Option<PathBuf>,
    ) -> Self {
        let (requests, receiver) = mpsc::channel(8);
        let (publication, state) = watch::channel(rpc::PowerSnapshot {
            epoch,
            revision: 0,
            supported: SUPPORTED,
            mode: rpc::KeepAwake::Off,
            expires_at_ms: None,
            automatic: false,
        });
        let (stop, stopped) = oneshot::channel();
        #[cfg(all(test, target_os = "macos"))]
        let program = program.or_else(|| TEST_ASSERTION_EXECUTABLE.with_borrow(Clone::clone));
        let worker = tokio::spawn(run(publication, receiver, stopped, demand, program));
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
        let (reply, result) = oneshot::channel();
        self.requests
            .try_send((change, reply))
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
    fn start(mode: rpc::KeepAwake, program: Option<&Path>) -> io::Result<Self> {
        let mut command = Command::new(program.unwrap_or(Path::new("/usr/bin/caffeinate")));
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

/// Whether a workspace under `lifetime`'s rule is kept going: a turn or a
/// command it counts, a client in use, or always. Runs until the rule ends.
pub(crate) async fn follow_demand(
    mut process_lifetime: watch::Receiver<ProcessLifetime>,
    presence: PresenceOwner,
    mut lifetime: watch::Receiver<rpc::LifetimeSnapshot>,
    demand: watch::Sender<bool>,
    server: bool,
) {
    let mut activity_open = true;
    let mut presence_changes = presence.changes();
    loop {
        let (always_available, activity) = {
            let policy = lifetime.borrow_and_update();
            (policy.always_available, policy.activity)
        };
        let (command_active, agent_active, program_active) = {
            let lifetime = process_lifetime.borrow_and_update();
            (
                activity_open && lifetime.command_active,
                activity_open && lifetime.agent_active,
                activity_open && lifetime.program_active,
            )
        };
        let attentive_until = if activity.clients {
            presence.attentive_until()
        } else {
            None
        };
        let requested = always_available
            || (server && program_active)
            || (activity.agents && agent_active)
            || (activity.commands && command_active)
            || attentive_until.is_some();
        demand.send_if_modified(|last| std::mem::replace(last, requested) != requested);
        tokio::select! {
            changed = process_lifetime.changed(), if activity_open => {
                activity_open = changed.is_ok();
            }
            _ = presence_changes.changed() => {}
            () = wait_until(attentive_until) => {}
            changed = lifetime.changed() => {
                if changed.is_err() { return; }
            }
        }
    }
}

async fn run(
    state: watch::Sender<rpc::PowerSnapshot>,
    mut requests: mpsc::Receiver<Request>,
    mut stop: oneshot::Receiver<()>,
    mut demand: watch::Receiver<bool>,
    program: Option<PathBuf>,
) -> io::Result<()> {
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
            ended = ending(automatic.as_mut()) => {
                ended?;
                // Retry a helper that exits early when automatic power is next requested.
                reconcile_automatic(&state, &mut automatic, false, program.as_deref()).await?;
            }
            ended = ending(assertion.as_mut()) => {
                ended?;
                assertion.take().expect("owned assertion").stop().await?;
                let mut snapshot = state.borrow().clone();
                snapshot.mode = rpc::KeepAwake::Off;
                snapshot.expires_at_ms = None;
                snapshot.revision = snapshot.revision.checked_add(1).ok_or_else(|| io::Error::other("power revision exhausted"))?;
                state.send_replace(snapshot);
                last = None;
            }
            request = requests.recv() => {
                let Some((change, reply)) = request else { break };
                let previous = state.borrow().clone();
                let result = apply(change, previous.clone(), &mut last, &mut assertion, program.as_deref()).await;
                if let Ok(snapshot) = &result && *snapshot != previous {
                    state.send_replace(snapshot.clone());
                }
                let _ = reply.send(result);
            }
        }
    }
    if let Some(mut assertion) = assertion {
        assertion.stop().await?;
    }
    reconcile_automatic(&state, &mut automatic, false, program.as_deref()).await?;
    Ok(())
}

async fn reconcile_automatic(
    state: &watch::Sender<rpc::PowerSnapshot>,
    automatic: &mut Option<Assertion>,
    requested: bool,
    program: Option<&Path>,
) -> io::Result<()> {
    if requested && SUPPORTED {
        if automatic.is_none() {
            *automatic = Assertion::start(rpc::KeepAwake::UntilStopped, program).ok();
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
        Some(Assertion::start(change.mode, program).map_err(|_| {
            error(
                RpcErrorCode::Internal,
                "could not start the system sleep assertion",
            )
        })?)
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
        let mut assertion = Assertion::start(rpc::KeepAwake::UntilStopped, None).unwrap();
        let pid = assertion.child.id().unwrap();
        wait_for_assertion(pid, true).await;
        assertion.stop().await.unwrap();
        wait_for_assertion(pid, false).await;
        assert!(assertion.child.try_wait().unwrap().is_some());
    }

    #[tokio::test]
    async fn native_timeout_releases_the_sleep_assertion_without_a_runtime_timer() {
        let mut assertion = Assertion::start(rpc::KeepAwake::Timed { seconds: 2 }, None).unwrap();
        let pid = assertion.child.id().unwrap();
        wait_for_assertion(pid, true).await;
        wait_for_assertion(pid, false).await;
        assertion.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "subprocess entry point for the native parent-exit test"]
    async fn power_parent_fixture() {
        let assertion = Assertion::start(rpc::KeepAwake::Timed { seconds: 10 }, None).unwrap();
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
            active.command_active = true;
            let (activity, process_lifetime) = watch::channel(active);
            let (_policy, lifetime) = watch::channel(rpc::LifetimeSnapshot {
                epoch: epoch.clone(),
                revision: 0,
                always_available: false,
                activity: rpc::LifetimeActivity {
                    commands: true,
                    ..Default::default()
                },
            });
            let (demand, demanded) = watch::channel(false);
            tokio::spawn(follow_demand(
                process_lifetime,
                presence,
                lifetime,
                demand,
                false,
            ));
            let owner = PowerOwner::start(epoch.clone(), demanded, None);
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
