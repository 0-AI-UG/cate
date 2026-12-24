use cate_foundation::{
    ENGINE_ARCHIVE_FILE, EngineArchiveCache, EngineReleaseChannel, MAX_ENGINE_MANIFEST_BYTES,
    VerifiedEngineArchive, VerifiedEngineFeed, VerifiedEngineRelease, fill_random,
    prepare_private_directory,
};
use std::{
    fs::{self, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    time::{Instant, timeout_at},
};

/// The catalog's exact signed engine assets for the selected host target.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EngineReleaseAssets {
    pub build: String,
    pub manifest_url: String,
    pub signature_url: String,
    pub binary_url: String,
}

/// The catalog's exact signed archive assets for the selected target.
pub struct EngineArchiveAssets {
    pub build: String,
    pub manifest_url: String,
    pub signature_url: String,
    pub archive_url: String,
}

/// Caller-configured endpoint for one release channel and native target.
#[derive(Clone)]
pub struct EngineReleaseFeed {
    pub channel: EngineReleaseChannel,
    pub manifest_url: String,
    pub signature_url: String,
}

/// Fetch verified release assets using an injected native curl executable.
#[derive(Clone)]
pub struct EngineReleaseSource {
    pub curl: PathBuf,
    pub staging_directory: PathBuf,
    pub public_key: [u8; 44],
}

impl EngineReleaseSource {
    pub async fn read_feed(
        &self,
        feed: &EngineReleaseFeed,
        target: &str,
        deadline: Instant,
    ) -> io::Result<VerifiedEngineFeed> {
        let (manifest, signature) = tokio::try_join!(
            self.metadata(&feed.manifest_url, MAX_ENGINE_MANIFEST_BYTES, deadline),
            self.metadata(&feed.signature_url, 64, deadline),
        )?;
        VerifiedEngineFeed::verify(
            &manifest,
            &signature,
            &self.public_key,
            feed.channel,
            target,
        )
        .map_err(io::Error::other)
    }
    /// Resolve a complete verified package in the local retention cache.
    /// The cached selection remains available when the feed is offline.
    pub async fn cache_archive(
        &self,
        assets: &EngineArchiveAssets,
        target: &str,
        cache: &EngineArchiveCache,
        deadline: Instant,
    ) -> io::Result<PathBuf> {
        self.cache_archive_checked(assets, target, cache, None, deadline)
            .await
    }

    pub(crate) async fn cache_archive_checked(
        &self,
        assets: &EngineArchiveAssets,
        target: &str,
        cache: &EngineArchiveCache,
        feed: Option<&VerifiedEngineFeed>,
        deadline: Instant,
    ) -> io::Result<PathBuf> {
        let key = self.public_key;
        let cache = cache.clone();
        let build = assets.build.clone();
        let target = target.to_owned();
        timeout_at(deadline, async {
            ensure_time(deadline)?;
            let lookup = cache.clone();
            let selected = build.clone();
            let native = target.clone();
            let expected = feed.cloned();
            let existing = tokio::task::spawn_blocking(move || {
                match expected {
                    Some(feed) => lookup.lookup_feed(&key, &feed),
                    None => lookup.lookup(&key, &selected, &native),
                }
                .map_err(io::Error::other)
            })
            .await
            .map_err(io::Error::other)??;
            if let Some(path) = existing {
                return Ok(path);
            }
            let (manifest, signature) = tokio::try_join!(
                self.metadata(&assets.manifest_url, MAX_ENGINE_MANIFEST_BYTES, deadline),
                self.metadata(&assets.signature_url, 64, deadline),
            )?;
            let verified =
                VerifiedEngineArchive::verify(&manifest, &signature, &key, &build, &target)
                    .map_err(io::Error::other)?;
            if let Some(feed) = feed {
                feed.check_archive(&verified).map_err(io::Error::other)?;
            }
            let prepare = cache.clone();
            let (stage, file) = tokio::task::spawn_blocking(move || {
                let stage = prepare.stage_download().map_err(io::Error::other)?;
                fs::write(stage.directory().join("archive.json"), manifest)?;
                fs::write(stage.directory().join("archive.sig"), signature)?;
                let file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(stage.directory().join(ENGINE_ARCHIVE_FILE))?;
                Ok::<_, io::Error>((stage, file))
            })
            .await
            .map_err(io::Error::other)??;
            self.stream(
                &assets.archive_url,
                verified.manifest().archive_size,
                file,
                |_| {},
                deadline,
            )
            .await?;
            ensure_time(deadline)?;
            tokio::task::spawn_blocking(move || {
                cache
                    .publish_download(stage, &key, &build, &target, || ensure_time(deadline))
                    .map_err(io::Error::other)
            })
            .await
            .map_err(io::Error::other)?
        })
        .await
        .map_err(|_| timed_out())?
    }

    pub(crate) async fn manifest(
        &self,
        assets: &EngineReleaseAssets,
        target: &str,
        deadline: Instant,
    ) -> io::Result<VerifiedEngineRelease> {
        let (manifest, signature) = tokio::try_join!(
            self.metadata(&assets.manifest_url, MAX_ENGINE_MANIFEST_BYTES, deadline),
            self.metadata(&assets.signature_url, 64, deadline),
        )?;
        VerifiedEngineRelease::verify(
            &manifest,
            &signature,
            &self.public_key,
            &assets.build,
            target,
        )
        .map_err(io::Error::other)
    }

    async fn metadata(&self, url: &str, limit: usize, deadline: Instant) -> io::Result<Vec<u8>> {
        let mut child = self.download(url, limit as u64, deadline)?;
        let mut output = child
            .stdout
            .take()
            .expect("piped release metadata")
            .take((limit + 1) as u64);
        timeout_at(deadline, async {
            let mut bytes = Vec::new();
            output.read_to_end(&mut bytes).await?;
            if bytes.len() > limit {
                return Err(invalid("engine release metadata exceeds its size limit"));
            }
            wait_success(&mut child).await?;
            Ok(bytes)
        })
        .await
        .map_err(|_| timed_out())?
    }

    pub(crate) async fn binary(
        &self,
        url: &str,
        release: &VerifiedEngineRelease,
        received: impl Fn(u64),
        deadline: Instant,
    ) -> io::Result<DownloadedEngine> {
        let directory = self.staging_directory.clone();
        let size = release.manifest().binary_size;
        ensure_time(deadline)?;
        timeout_at(deadline, async {
            let (download, file) =
                tokio::task::spawn_blocking(move || DownloadedEngine::new(&directory))
                    .await
                    .map_err(io::Error::other)??;
            self.stream(url, size, file, received, deadline).await?;
            Ok(download)
        })
        .await
        .map_err(|_| timed_out())?
    }

    async fn stream(
        &self,
        url: &str,
        size: u64,
        file: fs::File,
        received: impl Fn(u64),
        deadline: Instant,
    ) -> io::Result<()> {
        let mut child = self.download(url, size, deadline)?;
        let mut bytes = child
            .stdout
            .take()
            .expect("piped engine release bytes")
            .take(size + 1);
        let mut file = File::from_std(file);
        let mut buffer = vec![0; 64 * 1024];
        let mut copied = 0;
        loop {
            let read = bytes.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read]).await?;
            copied += read as u64;
            received(copied);
        }
        if copied != size {
            return Err(invalid("download length does not match its signed release"));
        }
        file.flush().await?;
        wait_success(&mut child).await
    }

    fn download(&self, url: &str, limit: u64, deadline: Instant) -> io::Result<Child> {
        ensure_time(deadline)?;
        if !self.curl.is_absolute()
            || !url.starts_with("https://")
            || url.contains(char::is_control)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid release executable or HTTPS URL",
            ));
        }
        Command::new(&self.curl)
            .args([
                "--disable",
                "--silent",
                "--fail",
                "--location",
                "--max-redirs",
                "5",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--globoff",
                "--disallow-username-in-url",
                "--max-filesize",
                &limit.to_string(),
                "--url",
                url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
    }
}

pub(crate) struct DownloadedEngine {
    pub(crate) path: PathBuf,
    identity: (u64, u64),
}

impl DownloadedEngine {
    fn new(directory: &Path) -> io::Result<(Self, fs::File)> {
        prepare_private_directory(directory)?;
        let mut random = [0; 16];
        fill_random(&mut random)?;
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = directory.join(format!(".engine-download-{suffix}"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let metadata = file.metadata()?;
        Ok((
            Self {
                path,
                identity: (metadata.dev(), metadata.ino()),
            },
            file,
        ))
    }
}

impl Drop for DownloadedEngine {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::symlink_metadata(&self.path)
            && (metadata.dev(), metadata.ino()) == self.identity
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

async fn wait_success(child: &mut Child) -> io::Result<()> {
    let status = child.wait().await?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "engine release download exited with {status}"
        )));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn ensure_time(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    Ok(())
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "engine release download deadline")
}
