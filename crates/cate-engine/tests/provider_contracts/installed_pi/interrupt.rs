use super::*;
use std::io::ErrorKind;
use tokio::io::AsyncReadExt;

pub(super) async fn verify_interrupt(
    peer: &mut Peer,
    started: &agent_rpc::ActivityEntry,
    model: &model::ModelFixture,
) {
    terminal_input(
        peer,
        started.session.epoch.clone(),
        started.terminal,
        2,
        model::INTERRUPTED.prompt,
    )
    .await;
    let mut held = model.request(&model::INTERRUPTED).await;
    activity(
        peer,
        &agent_rpc::ActivityEntry {
            background: false,
            status: AgentStatus::Running,
            ..started.clone()
        },
    )
    .await;
    peer.call::<agent_rpc::Interrupt>(&TerminalResource {
        session: started.session.clone(),
        terminal: started.terminal,
    })
    .await;

    // Stop observing the network only after real Pi cancels the request.
    // The fixture has withheld its response and has kept the socket open.
    let disconnected = timeout(Duration::from_secs(5), held.read(&mut [0; 1]))
        .await
        .expect("Pi did not cancel its pending model connection after Interrupt");
    assert!(
        matches!(disconnected, Ok(0))
            || disconnected.as_ref().is_err_and(|error| {
                matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
                )
            }),
        "Pi sent unexpected data on the interrupted connection: {disconnected:?}"
    );
    activity(peer, started).await;
    let live = peer.call::<terminal_rpc::Sessions>(&()).await;
    assert!(live.sessions.iter().any(|entry| entry.id == started.session
        && entry.terminal == Some(started.terminal)
        && entry.state == terminal_rpc::SessionState::Running));
    println!(
        "pinned Pi canceled its real model request through the workspace interrupt RPC and returned to idle on its live PTY"
    );
}
