use crate::RuntimeEndpoint;
use cate_foundation::{ConfinedDirectory, ConfinedFile, DirectoryListing, open_unlinked_file};
use cate_protocol::{
    RpcError,
    file_rpc::{
        CopyEntryRequest, FileHandoff, FilePath, FileReadRequest, WorktreeFileReadRequest, watch,
    },
};
use std::{
    ffi::OsString,
    fs::File,
    io,
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

mod disk_watches;
mod page_server;
pub(crate) use disk_watches::DirectoryEvents;

pub(crate) struct FileOwner {
    directory: Arc<ConfinedDirectory>,
    texts: crate::text_buffers::TextBufferOwner,
    directory_watches: disk_watches::DirectoryWatches,
    pages: Arc<page_server::PageServer>,
    _endpoint: Arc<RuntimeEndpoint>,
}
impl FileOwner {
    pub(crate) async fn open(
        endpoint: Arc<RuntimeEndpoint>,
        options: crate::TextBufferOptions,
    ) -> io::Result<Arc<Self>> {
        tokio::task::spawn_blocking(move || {
            let directory = Arc::new(ConfinedDirectory::open(endpoint.paths().workspace())?);
            let texts =
                crate::text_buffers::TextBufferOwner::new(directory.clone(), &endpoint, options)
                    .map_err(io::Error::other)?;
            Ok(Arc::new(Self {
                directory,
                texts,
                directory_watches: disk_watches::DirectoryWatches::default(),
                pages: Arc::new(page_server::PageServer::open(endpoint.paths().directory())),
                _endpoint: endpoint,
            }))
        })
        .await
        .map_err(io::Error::other)?
    }

    /// What a workspace tells a person whose stored drafts it could not read.
    pub(crate) fn tell(&self, warnings: &crate::workspace_notifications::WorkspaceNotifications) {
        let Some(lost) = self.texts.lost_drafts() else {
            return;
        };
        let warning = cate_protocol::notification_rpc::WorkspaceWarning::DraftsQuarantined;
        match &lost.kept {
            Some(kept) => warnings.publish_reset(warning, "text-buffers.json", kept),
            None => warnings.publish(warning),
        }
    }

    pub(crate) fn text_buffers(&self) -> crate::TextBuffers {
        self.texts.handle()
    }

    pub(crate) async fn drive_disk_watches(&self) {
        disk_watches::drive(
            self._endpoint.paths().workspace().to_owned(),
            self.text_buffers(),
        )
        .await;
    }

    /// Serves files to Browser pages once one was asked for.
    pub(crate) async fn drive_pages(&self, trust: crate::TrustHandle) {
        let trusted = move || trust.current().trusted;
        self.pages.run(self.directory.clone(), trusted).await;
    }

    /// The address that shows the workspace file `path` in a Browser.
    pub(crate) async fn page_url(&self, path: FilePath) -> io::Result<String> {
        self.pages.url(&native_path(path)?).await
    }

    pub(crate) fn read(&self, request: FileReadRequest) -> io::Result<Vec<u8>> {
        self.directory
            .read(&native_path(request.path)?, request.max_bytes as usize)
    }

    pub(crate) fn read_handoff(&self, proof: FileHandoff, max_bytes: usize) -> io::Result<Vec<u8>> {
        Self::capture_handoff(&self.directory, proof, max_bytes).map(|file| file.bytes)
    }

    pub(crate) fn verify_handoff_root(&self, expected: [u64; 2]) -> io::Result<()> {
        verify_handoff_root(&self.directory, expected)
    }

    pub(crate) fn capture_handoff(
        directory: &ConfinedDirectory,
        proof: FileHandoff,
        max_bytes: usize,
    ) -> io::Result<ConfinedFile> {
        verify_handoff_root(directory, proof.directory)?;
        let path = native_path(proof.path)?;
        let (bytes, metadata) = directory
            .read_unaliased_with_metadata(&path, max_bytes)
            .map_err(|error| {
                if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
                    io::ErrorKind::Interrupted.into()
                } else {
                    error
                }
            })?;
        let identity = (metadata.dev(), metadata.ino());
        if metadata.nlink() != 1 || identity != (proof.file[0], proof.file[1]) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "handoff file changed",
            ));
        }
        Ok(ConfinedFile {
            path,
            identity,
            bytes,
        })
    }

    pub(crate) fn read_worktree(
        &self,
        root: &Path,
        storage: &Path,
        request: &WorktreeFileReadRequest,
    ) -> Result<Vec<u8>, RpcError> {
        crate::repository::worktrees::capture_workspace_file(
            root,
            storage,
            &self.directory,
            &request.checkout,
            &request.path,
            request.max_bytes as usize,
        )
        .map(|(_, file)| file.bytes)
    }

    pub(crate) fn capture_file(&self) -> io::Result<File> {
        open_unlinked_file(self._endpoint.paths().directory())
    }
    pub(crate) fn list(&self, path: FilePath) -> io::Result<DirectoryListing> {
        self.directory.list(&native_path(path)?)
    }
    pub(crate) fn create_directory(&self, path: &FilePath) -> io::Result<()> {
        self.directory.create_directory(&native_path(path.clone())?)
    }
    pub(crate) fn create_empty_file(&self, path: &FilePath) -> io::Result<()> {
        self.directory
            .create_empty_file(&native_path(path.clone())?)
    }
    /// Answers the free path the copy took.
    pub(crate) fn copy_entry(&self, request: &CopyEntryRequest) -> io::Result<FilePath> {
        let source = native_path(request.source.clone())?;
        let folder = native_path(request.folder.clone())?;
        let copy = self.directory.copy_entry(&source, &folder)?;
        Ok(FilePath::UnixBytes(copy.into_os_string().into_vec()))
    }
    pub(crate) fn directory_events(&self, path: FilePath) -> Option<Arc<DirectoryEvents>> {
        let relative: PathBuf = native_path(path).ok()?.components().collect();
        self.directory_watches.events(
            &self.directory,
            self._endpoint.paths().workspace(),
            &relative,
        )
    }

    pub(crate) fn observe_file(&self, input: &watch::Path) -> watch::State {
        native_path(input.path.clone())
            .and_then(|path| self.directory.read_version(&path, input.max_bytes.into()))
            .map_or(watch::State::Unavailable, watch::State::Present)
    }

    pub(crate) fn file_events(&self, input: &watch::Path) -> Option<Arc<DirectoryEvents>> {
        let path = native_path(input.path.clone()).ok()?;
        // Native notifications can only hint at a confined observation. Never
        // register an ambient path or follow an aliased directory.
        if !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return None;
        }
        // Limit how many parents one request probes and retain a root hint
        // when a deeper path cannot yet be observed.
        path.parent()?
            .ancestors()
            .take(8)
            .filter(|parent| !parent.as_os_str().is_empty())
            .chain(std::iter::once(Path::new(".")))
            .find_map(|parent| {
                self.directory_watches.events(
                    &self.directory,
                    self._endpoint.paths().workspace(),
                    parent,
                )
            })
    }
    pub(crate) fn search_directory(&self) -> &ConfinedDirectory {
        &self.directory
    }
}

fn verify_handoff_root(directory: &ConfinedDirectory, expected: [u64; 2]) -> io::Result<()> {
    if directory.unaliased_directory_identity(Path::new(".")).ok()
        != Some((expected[0], expected[1]))
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "handoff workspace changed",
        ));
    }
    Ok(())
}

pub(crate) fn native_path(path: FilePath) -> io::Result<PathBuf> {
    Ok(match path {
        FilePath::Utf8(path) => PathBuf::from(path),
        FilePath::UnixBytes(path) => OsString::from_vec(path).into(),
        FilePath::WindowsUtf16(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported runtime path encoding",
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink, time::Duration};
    use tokio::time::timeout;

    #[tokio::test]
    async fn handoff_capture_binds_destination_root_and_exact_file() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let destination = fixture.root().join("destination");
        fs::create_dir(&destination).unwrap();
        let path = destination.join("changed.txt");
        fs::write(&path, b"destination change\n").unwrap();
        let config = crate::EngineConfig::new(&destination, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = FileOwner::open(endpoint, crate::TextBufferOptions::default())
            .await
            .unwrap();
        let directory = fs::metadata(&destination).unwrap();
        let file = fs::metadata(&path).unwrap();
        let proof = FileHandoff {
            path: FilePath::Utf8("changed.txt".into()),
            directory: [directory.dev(), directory.ino()],
            file: [file.dev(), file.ino()],
        };
        assert_eq!(
            owner.read_handoff(proof.clone(), 64).unwrap(),
            b"destination change\n"
        );
        let texts = owner.text_buffers();
        let opened = texts.open_handoff_snapshot(proof.clone()).await.unwrap();
        assert_eq!(opened.text.text, "destination change\n");
        assert_eq!(
            owner.read_handoff(proof.clone(), 4).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let link = destination.join("alias.txt");
        fs::hard_link(&path, &link).unwrap();
        assert_eq!(
            owner.read_handoff(proof.clone(), 64).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        fs::remove_file(link).unwrap();
        fs::rename(&path, destination.join("previous.txt")).unwrap();
        symlink("previous.txt", &path).unwrap();
        assert!(owner.read_handoff(proof.clone(), 64).is_err());
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"unrelated replacement\n").unwrap();
        assert!(matches!(
            texts.open_handoff_snapshot(proof.clone()).await,
            Err(crate::TextBufferError::Io(io::ErrorKind::Interrupted))
        ));

        fs::rename(&destination, fixture.root().join("previous-root")).unwrap();
        fs::create_dir(&destination).unwrap();
        assert_eq!(
            owner
                .verify_handoff_root(proof.directory)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[tokio::test]
    async fn file_watch_follows_newly_created_parent_directories() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = FileOwner::open(endpoint, crate::TextBufferOptions::default())
            .await
            .unwrap();
        let input = watch::Path {
            path: FilePath::Utf8("assets/nested/image.png".into()),
            max_bytes: 32,
            after: Some(watch::State::Unavailable),
        };
        let assets = project.join("assets");
        let nested = assets.join("nested");
        let file = nested.join("image.png");
        let root_events = owner
            .file_events(&input)
            .expect("watch missing path at its root");
        let mut root_hints = root_events.subscribe();
        assert_eq!(owner.observe_file(&input), watch::State::Unavailable);
        fs::create_dir(&assets).unwrap();
        timeout(Duration::from_secs(3), root_hints.changed())
            .await
            .unwrap()
            .unwrap();
        let parent_events = owner.file_events(&input).unwrap();
        assert!(!Arc::ptr_eq(&root_events, &parent_events));
        let mut parent_hints = parent_events.subscribe();
        fs::create_dir(&nested).unwrap();
        timeout(Duration::from_secs(3), parent_hints.changed())
            .await
            .unwrap()
            .unwrap();
        let nested_events = owner.file_events(&input).unwrap();
        assert!(!Arc::ptr_eq(&parent_events, &nested_events));
        let mut nested_hints = nested_events.subscribe();
        fs::write(file, b"confined image").unwrap();
        timeout(Duration::from_secs(3), nested_hints.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            owner.observe_file(&input),
            watch::State::Present(_)
        ));

        let outside = fixture.root().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("image.png"), b"outside").unwrap();
        symlink(outside, project.join("alias")).unwrap();
        let aliased = watch::Path {
            path: FilePath::Utf8("alias/image.png".into()),
            ..input.clone()
        };
        let alias_events = owner.file_events(&aliased).unwrap();
        assert!(Arc::ptr_eq(&root_events, &alias_events));
        assert_eq!(owner.observe_file(&aliased), watch::State::Unavailable);

        fs::rename(&project, fixture.root().join("retired-project")).unwrap();
        fs::create_dir(&project).unwrap();
        assert!(owner.file_events(&input).is_none());
        assert_eq!(owner.observe_file(&input), watch::State::Unavailable);
    }
}
