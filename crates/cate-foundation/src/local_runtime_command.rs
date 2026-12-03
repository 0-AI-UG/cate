use crate::paths::{DataPaths, WorkspacePaths};
use std::{
    io,
    path::{Component, Path},
    process::{Command, Stdio},
    time::Duration,
};

/// Explicit provision from the verified desktop runtime launcher.
pub const INSTALLED_BONJOUR_HELPER_ENV: &str = "CATE_INSTALLED_BONJOUR_HELPER";

/// Build the native engine CLI invocation without starting work or inspecting
/// account state. The caller supplies a trusted executable; artifact installation
/// and integrity verification are separate ports. Paths/arguments stay OS strings.
pub fn local_runtime_command(
    paths: &WorkspacePaths,
    executable: &Path,
    idle_grace: Duration,
) -> io::Result<Command> {
    if !executable.is_absolute()
        || executable
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid local engine launch configuration",
        ));
    }
    check_local_runtime_configuration(paths, idle_grace)?;
    let mut command = Command::new(executable);
    command
        .arg("serve")
        .arg("--new-session")
        .arg(paths.workspace())
        .arg("--data-root")
        .arg(paths.data_root())
        .arg("--idle-timeout-seconds")
        .arg(idle_grace.as_secs().to_string())
        .env_remove(crate::INSTALLED_SKILL_ROOT_ENV)
        .env_remove(INSTALLED_BONJOUR_HELPER_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

/// Read-only validation shared by connect-first boot and command preparation.
/// Existing runtimes do not require a selected executable to be present.
pub fn check_local_runtime_configuration(
    paths: &WorkspacePaths,
    idle_grace: Duration,
) -> io::Result<()> {
    if idle_grace.subsec_nanos() != 0 || !(1..=3600).contains(&idle_grace.as_secs()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid local runtime idle grace",
        ));
    }
    if WorkspacePaths::new(paths.workspace(), &DataPaths::new(paths.data_root())?)? != *paths {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "local runtime paths changed since configuration",
        ));
    }
    Ok(())
}
