use std::io;

/// Detach a newly launched engine from its bridge/SSH session before starting
/// threads or resources. Call only in the new child, never the host application.
/// The launcher separately assigns private/null stdio handles.
pub fn begin_detached_session() -> io::Result<()> {
    rustix::process::setsid().map(|_| ()).map_err(Into::into)
}
