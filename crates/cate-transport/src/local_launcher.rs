use crate::{LocalClientStream, NegotiatedConnection, connect_local};
use std::{
    io,
    path::Path,
    process::{Child, Command, ExitStatus},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

const POLL: Duration = Duration::from_millis(25);

/// Synchronous candidate ownership port. Implementations must retain an existing
/// candidate, including its reaped status, for this startup job's whole lifetime.
/// No implementation holds a lock across an async readiness operation.
pub trait LocalLaunchSlot {
    fn check_endpoint(&self, endpoint: &Path) -> io::Result<()>;
    fn has_candidate(&self) -> io::Result<bool>;
    fn spawn_candidate(&mut self, command: &mut Command) -> io::Result<()>;
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
}
impl LocalLaunchSlot for Option<Child> {
    fn check_endpoint(&self, _: &Path) -> io::Result<()> {
        Ok(())
    }
    fn has_candidate(&self) -> io::Result<bool> {
        Ok(self.is_some())
    }
    fn spawn_candidate(&mut self, command: &mut Command) -> io::Result<()> {
        if self.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "startup already owns a candidate",
            ));
        }
        *self = Some(command.spawn()?);
        Ok(())
    }
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.as_mut()
            .map(Child::try_wait)
            .transpose()
            .map(Option::flatten)
    }
}

/// Check real service readiness without declaring a device or granting scope.
/// Integer-version recovery remains available. A bound socket alone is not ready.
/// An exiting runtime drops connections without a hello while it still owns the
/// workspace, so this waits until its endpoint is gone or its successor answers.
pub async fn probe_local_runtime(endpoint: &Path, deadline: Instant) -> io::Result<()> {
    let mut closed = None;
    timeout_at(deadline, async {
        loop {
            match probe_once(endpoint, deadline).await {
                Err(error) if closed_before_hello(&error) => closed = Some(error),
                result => return result,
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        Err(closed.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::TimedOut, "local runtime readiness deadline")
        }))
    })
}

async fn probe_once(endpoint: &Path, deadline: Instant) -> io::Result<()> {
    let stream = connect_local(endpoint).await?;
    NegotiatedConnection::connect(stream, cate_protocol::VersionInfo::default(), deadline).await?;
    Ok(())
}

/// No runtime serves the endpoint, or the one there is exiting.
pub fn local_runtime_gone(error: &io::Error) -> bool {
    closed_before_hello(error)
        || matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
}

fn closed_before_hello(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::NotConnected
    )
}

/// Connect first, probe real protocol readiness without device admission, then
/// return a new stream for the caller's negotiated client. The caller supplies
/// the trusted command and owns its stdio/session policy. One candidate is kept
/// in `launched` across cancellation/errors; this operation never respawns it.
/// Callers retain/reap that exact child independently of connection lifetime.
/// Unsafe existing endpoints never trigger a launch or get repaired here.
pub async fn connect_or_launch_local<S: LocalLaunchSlot + ?Sized>(
    endpoint: &Path,
    command: &mut Command,
    launched: &mut S,
) -> io::Result<LocalClientStream> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut exit = None;
    let mut gated = None;
    timeout_at(deadline, async {
        loop {
            launched.check_endpoint(endpoint)?;
            match probe_local_runtime(endpoint, deadline).await {
                Ok(()) => {
                    launched.check_endpoint(endpoint)?;
                    let stream = connect_local(endpoint).await?;
                    launched.check_endpoint(endpoint)?;
                    return Ok(stream);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) => {}
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    // Our child may have bound its socket but not completed
                    // chmod yet. Never connect through that gate or repair it.
                    // Only wait while this exact owned candidate is alive;
                    // an unsafe pre-existing endpoint never triggers launch.
                    if !launched.has_candidate()? || launched.try_wait()?.is_some() {
                        return Err(error);
                    }
                    gated = Some(error);
                }
                Err(error) => return Err(error),
            }
            if !launched.has_candidate()? {
                launched.spawn_candidate(command)?;
            }
            exit = launched.try_wait()?;
            // A losing concurrent starter can exit while the winner is still
            // restoring state. Keep checking the one endpoint, never respawn.
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .map_err(|_| {
        if let Some(error) = gated {
            return error;
        }
        io::Error::new(
            io::ErrorKind::TimedOut,
            if exit.is_some() {
                "engine exited and no runtime became available"
            } else {
                "local runtime startup deadline"
            },
        )
    })?
}
