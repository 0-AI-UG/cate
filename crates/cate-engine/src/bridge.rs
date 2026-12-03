use crate::EngineConfig;
use cate_transport::LocalClientStream;
use std::{io, path::Path, process::Child, time::Duration};

/// Native bridge composition. Keep the exact candidate handle across errors and
/// cancellation; connection loss does not own runtime stop. Callers reap it.
pub async fn connect_or_start_local(
    config: &EngineConfig,
    executable: &Path,
    launched: &mut Option<Child>,
    idle_grace: Duration,
) -> io::Result<LocalClientStream> {
    let mut command =
        cate_foundation::local_runtime_command(&config.runtime, executable, idle_grace)?;
    cate_transport::connect_or_launch_local(&config.runtime.socket(), &mut command, launched).await
}
