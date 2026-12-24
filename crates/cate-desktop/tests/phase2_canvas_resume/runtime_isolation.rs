use super::run;
use cate_foundation::paths::WorkspacePaths;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
    presence_rpc::{Attention, PresenceReport, Update},
};
use cate_test_support::FixtureProcess;
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};
use serde_json::{Value, json};
use std::{error::Error, fs, io, path::Path, time::Duration};
use tokio::time::{Instant, sleep, timeout};

struct RuntimePause {
    pid: Pid,
    pending: bool,
}

impl RuntimePause {
    fn stop(engine: &FixtureProcess) -> Result<Self, Box<dyn Error>> {
        let pid = Pid::from_raw(i32::try_from(engine.id())?)
            .ok_or_else(|| io::Error::other("invalid fixture child pid"))?;
        // Verify that this exact PID is a live child we can wait on. NOWAIT
        // leaves death notifications untouched, so the PID cannot be reused.
        if waitid(
            WaitId::Pid(pid),
            WaitIdOptions::NOHANG | WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        )?
        .is_some()
        {
            return Err(
                io::Error::other("the endpoint's spawned fixture child already exited").into(),
            );
        }
        kill_process(pid, Signal::STOP)?;
        Ok(Self { pid, pending: true })
    }

    async fn confirm_stopped(&self) -> Result<(), Box<dyn Error>> {
        timeout(Duration::from_secs(2), async {
            loop {
                if let Some(status) = waitid(
                    WaitId::Pid(self.pid),
                    WaitIdOptions::NOHANG
                        | WaitIdOptions::STOPPED
                        | WaitIdOptions::EXITED
                        | WaitIdOptions::NOWAIT,
                )? {
                    if status.stopped() {
                        return Ok(());
                    }
                    return Err(io::Error::other("the controlled fixture did not stop").into());
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?
    }

    fn resume(mut self) -> rustix::io::Result<()> {
        kill_process(self.pid, Signal::CONT)?;
        self.pending = false;
        Ok(())
    }
}

impl Drop for RuntimePause {
    fn drop(&mut self) {
        if self.pending {
            let _ = kill_process(self.pid, Signal::CONT);
        }
    }
}

async fn marker(root: &Path, name: &str, budget: Duration) -> Result<(), Box<dyn Error>> {
    let path = root.join(name);
    timeout(budget, async {
        while !path.try_exists()? {
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<(), io::Error>(())
    })
    .await??;
    Ok(())
}

pub(super) async fn exercise(
    engine: &FixtureProcess,
    paths: &WorkspacePaths,
    root: &Path,
    ready: &Value,
) -> Result<Value, Box<dyn Error>> {
    let socket = paths.socket();
    if ready["socket"].as_str() != socket.to_str()
        || ready["runtime_id"] != paths.runtime_id()
        || ready["local_only"] != true
    {
        return Err(
            io::Error::other("fixture child did not attest its private local endpoint").into(),
        );
    }
    let stream = connect_local(&socket).await?;
    let connection = NegotiatedConnection::connect_client(
        stream,
        VersionInfo::default(),
        ClientDeclaration {
            name: "Canvas isolation observer".into(),
            public_key: vec![73; 32],
            features: vec!["canvas".into()],
        },
        Instant::now() + Duration::from_secs(5),
    )
    .await?;
    let (mut reader, mut writer) = connection.into_parts();
    marker(root, "canvas-runtime-ready", Duration::from_secs(24)).await?;
    let pause = RuntimePause::stop(engine)?;
    pause.confirm_stopped().await?;
    let report = PresenceReport {
        report: 1,
        viewed: Default::default(),
        focused: None,
        attention: Attention::Active,
        active: true,
    };
    writer.enqueue(&Frame::Control(Message::Request {
        id: 1,
        method: Update::SPEC.name.into(),
        params: serde_json::to_value(&report)?,
    }))?;
    writer.flush().await?;
    fs::write(root.join("canvas-runtime-stopped"), [])?;
    let response = reader.next_frame();
    tokio::pin!(response);
    tokio::select! {
        _ = &mut response => return Err(io::Error::other("activity report completed while its fixture runtime was stopped").into()),
        painted = marker(root, "canvas-runtime-panned", Duration::from_secs(8)) => painted?,
    }
    pause.resume()?;
    let reply = timeout(Duration::from_secs(3), &mut response).await??;
    let Some(Frame::Control(Message::Response {
        id: 1,
        reply: Reply::Ok(value),
    })) = reply
    else {
        return Err(io::Error::other(format!(
            "the resumed runtime did not acknowledge the pending activity report: {reply:?}"
        ))
        .into());
    };
    let cursor = Update::decode_output(value)?;
    if ready["epoch"] != serde_json::to_value(&cursor.epoch)? {
        return Err(
            io::Error::other("activity was acknowledged by the wrong runtime epoch").into(),
        );
    }
    fs::write(root.join("canvas-runtime-resumed"), [])?;
    Ok(json!({
        "privateRuntimeStopped": true,
        "reportPendingDuringPan": true,
        "reportAcknowledgedAfterContinue": true,
    }))
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn the_native_canvas_keeps_panning_while_its_owned_runtime_cannot_answer_activity() {
    let result = run("runtime-stopped", 3).await;
    assert_eq!(result["runtime"]["privateRuntimeStopped"], true);
    assert_eq!(result["runtime"]["reportPendingDuringPan"], true);
    assert_eq!(result["runtime"]["reportAcknowledgedAfterContinue"], true);
    let samples = result["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    for sample in samples {
        assert_eq!(sample["inputCount"], 1);
        assert_eq!(sample["deltaY"], -24);
    }
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn the_resumed_canvas_handles_the_queued_wheel_with_and_without_terminal_output() {
    let result = run("runtime-backlog", 3).await;
    let samples = result["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    for (sample, delta) in samples.iter().zip([-24, 24]) {
        assert_eq!(sample["inputCount"], 1);
        assert_eq!(sample["deltaY"], delta);
        assert!(sample["desktopFrozenMs"].as_f64().unwrap() >= 3000.0);
    }
    assert_eq!(samples[0]["outputStreamsStartedWhileFrozen"], 0);
    assert_eq!(samples[1]["outputStreamsStartedWhileFrozen"], 3);
}
