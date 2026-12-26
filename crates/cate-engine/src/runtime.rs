use crate::{EngineConfig, EpochSource, OsEpochSource};
use cate_foundation::{
    PrivateFileLock, WorkspaceStartupRegistry, paths::WorkspacePaths, prepare_private_directory,
};
use cate_model::EpochId;
use cate_transport::LocalListener;
#[cfg(target_os = "macos")]
use cate_transport::local_discovery::Bonjour;
use std::{io, sync::atomic::AtomicBool};

mod takeover;
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::{os::unix::fs::PermissionsExt, path::Path};

/// The lease on one workspace folder, not a running workspace service. The
/// owner must hold it throughout service lifetime and resource shutdown.
pub struct RuntimeEndpoint {
    paths: WorkspacePaths,
    /// The folder's own socket, the present way in. A workspace the machine's
    /// daemon opens has none: its connections are handed to it.
    listener: Option<LocalListener>,
    /// The socket `cate` in this workspace's terminals dials.
    caller_socket: PathBuf,
    epoch: EpochId,
    #[cfg(target_os = "macos")]
    bonjour_helper: Option<PathBuf>,
    pub(crate) devices_owned: AtomicBool,
    pub(crate) bulk_owned: AtomicBool,
    pub(crate) presence_started: AtomicBool,
    pub(crate) trust_started: AtomicBool,
    // Drop the listener before releasing activity, including during shutdown.
    _activity: PrivateFileLock,
}

impl EngineConfig {
    /// Provision macOS discovery for managed Direct listeners on this runtime.
    #[cfg(target_os = "macos")]
    pub fn with_bonjour_helper(mut self, helper: &Path) -> io::Result<Self> {
        self.provision_bonjour_helper(helper)?;
        Ok(self)
    }

    #[cfg(target_os = "macos")]
    pub fn provision_bonjour_helper(&mut self, helper: &Path) -> io::Result<()> {
        self.bonjour_helper = Some(resolve_bonjour_helper(helper, self.runtime.workspace())?);
        Ok(())
    }

    /// Explicitly prepare private directories and bind the workspace lock.
    /// No document, security state or services are started by acquisition.
    /// Call within a Tokio runtime; directory setup may remain after a failed bind.
    pub fn acquire_local_endpoint(&self) -> io::Result<RuntimeEndpoint> {
        self.acquire_local_endpoint_with_epochs(&OsEpochSource)
    }

    /// Explicit composition/testing port. The source must produce a fresh epoch
    /// per acquisition; native boot uses `OsEpochSource` through the method above.
    pub fn acquire_local_endpoint_with_epochs(
        &self,
        epochs: &dyn EpochSource,
    ) -> io::Result<RuntimeEndpoint> {
        self.acquire_local_endpoint_for(epochs, None)
    }

    pub(crate) fn acquire_local_endpoint_for(
        &self,
        epochs: &dyn EpochSource,
        resume: Option<&EpochId>,
    ) -> io::Result<RuntimeEndpoint> {
        self.validate_paths()?;
        let epoch = epochs.fresh_epoch()?;
        prepare_private_directory(self.runtime.data_root())?;
        prepare_private_directory(&self.runtime.data_root().join("workspaces"))?;
        let registry =
            WorkspaceStartupRegistry::acquire(&self.runtime.data_root().join("workspaces"))?;
        registry.check(&self.runtime)?;
        prepare_private_directory(self.runtime.directory())?;
        self.validate_paths()?;
        match (
            // A stop marker belongs to the folder's own socket; the machine
            // opens a workspace whenever a client asks for it.
            match self.machine {
                Some(_) => None,
                None => {
                    cate_foundation::read_workspace_stop(&self.runtime).map_err(io::Error::other)?
                }
            },
            resume,
        ) {
            (Some(stopped), Some(expected)) if &stopped.epoch == expected => {}
            (Some(stopped), None) => return Err(io::Error::other(stopped)),
            (None, None) => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace stop epoch changed",
                ));
            }
        }
        if let Some(machine) = &self.machine {
            let activity = registry.lease(&self.runtime)?;
            return Ok(self.endpoint(None, machine.socket.clone(), epoch, activity));
        }
        let listener = match LocalListener::bind(&self.runtime.socket()) {
            Ok(listener) => listener,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
                ) =>
            {
                takeover::recover_from_stuck_owner(&self.runtime, || {
                    registry.recover_stale_endpoint(&self.runtime)
                })?;
                LocalListener::bind(&self.runtime.socket())?
            }
            Err(error) => return Err(error),
        };
        let activity = registry.register(&self.runtime)?;
        Ok(self.endpoint(Some(listener), self.runtime.socket(), epoch, activity))
    }

    fn endpoint(
        &self,
        listener: Option<LocalListener>,
        caller_socket: PathBuf,
        epoch: EpochId,
        activity: PrivateFileLock,
    ) -> RuntimeEndpoint {
        RuntimeEndpoint {
            paths: self.runtime.clone(),
            listener,
            caller_socket,
            epoch,
            #[cfg(target_os = "macos")]
            bonjour_helper: self.bonjour_helper.clone(),
            devices_owned: AtomicBool::new(false),
            bulk_owned: AtomicBool::new(false),
            presence_started: AtomicBool::new(false),
            trust_started: AtomicBool::new(false),
            _activity: activity,
        }
    }

    pub(crate) fn validate_paths(&self) -> io::Result<()> {
        if self.runtime.directory()
            != self
                .runtime
                .data_root()
                .join("workspaces")
                .join(self.runtime.runtime_id())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime directory must stay in its data namespace without aliases",
            ));
        }
        if WorkspacePaths::new(self.runtime.workspace(), &self.data)? != self.runtime {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime paths changed since configuration; construct a fresh configuration",
            ));
        }
        Ok(())
    }
}

impl RuntimeEndpoint {
    pub fn epoch(&self) -> &EpochId {
        &self.epoch
    }
    pub fn paths(&self) -> &WorkspacePaths {
        &self.paths
    }

    pub(crate) fn caller_socket(&self) -> &std::path::Path {
        &self.caller_socket
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn bonjour(&self) -> Option<Bonjour> {
        let outside = Some(self.paths.workspace().to_owned());
        open_bonjour(self.bonjour_helper.clone()?, outside).await
    }

    /// Accept an OS-user-verified connection. Protocol/device admission must
    /// still finish before dispatching any workspace operations.
    pub async fn accept(&self) -> io::Result<tokio::net::UnixStream> {
        match &self.listener {
            Some(listener) => listener.accept().await,
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this workspace has no socket of its own",
            )),
        }
    }
}

/// The installed helper, which may not lie in `outside`.
#[cfg(target_os = "macos")]
pub(crate) async fn open_bonjour(helper: PathBuf, outside: Option<PathBuf>) -> Option<Bonjour> {
    tokio::task::spawn_blocking(move || {
        if let Some(outside) = outside {
            let checked = resolve_bonjour_helper(&helper, &outside).ok()?;
            // An installation leaf replaced by an alias requires fresh
            // provisioning instead of silently changing executables.
            if checked != helper {
                return None;
            }
        }
        Bonjour::new(helper).ok()
    })
    .await
    .ok()
    .flatten()
}

#[cfg(target_os = "macos")]
fn resolve_bonjour_helper(helper: &Path, workspace: &Path) -> io::Result<PathBuf> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Bonjour requires an absolute executable outside the workspace",
        )
    };
    if !helper.is_absolute() || helper.starts_with(workspace) {
        return Err(invalid());
    }
    let resolved = helper.canonicalize()?;
    if resolved.starts_with(workspace) {
        return Err(invalid());
    }
    let metadata = resolved.metadata()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(invalid());
    }
    Ok(resolved)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn bonjour_provisioning_rejects_workspace_executables_and_aliases_into_it() {
        let run = TestRun::new().unwrap();
        let scratch = run.root().canonicalize().unwrap();
        let workspace = scratch.join("project");
        fs::create_dir(&workspace).unwrap();
        let binary = workspace.join("repository-helper");
        let alias = scratch.join("outside-alias");
        let installed = scratch.join("installed-helper");
        for path in [&binary, &installed] {
            fs::write(path, b"fixture").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        symlink(&binary, &alias).unwrap();
        for path in [
            binary.as_path(),
            alias.as_path(),
            Path::new("relative-helper"),
        ] {
            assert_eq!(
                resolve_bonjour_helper(path, &workspace).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert_eq!(
            resolve_bonjour_helper(&installed, &workspace).unwrap(),
            installed
        );
    }
}
