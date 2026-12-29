//! Signed macOS application updates over an injected app bundle, private
//! updater directory and feed trust.
//!
//! Everything the updater keeps lives in its private directory. The folder
//! that holds the app sees one thing: the atomic swap of the bundle with the
//! staged one, so both must be on one volume.

use crate::{
    FileLockMode, JsonStore, PrivateFileLock, managed_app_exchange, open_archive_directory,
    prepare_private_directory,
};
use rustix::{
    fs::{
        Access, AtFlags, FileType, Mode, OFlags, RenameFlags, access, open, renameat_with, statat,
    },
    process::geteuid,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

mod activate;
mod feed;
mod fetch;
mod native;
mod stage;
pub use activate::{Activation, DesktopLaunchProfile, activate};
pub use feed::{
    FeedSource, VerifiedFeed, discover_and_stage, fetch, load, load_saved, prepare,
    signing_message, stage_online,
};
pub use native::{bounded_read, mach_o, regular};
pub use stage::{
    MAX_APP_ARCHIVE_ENTRIES, MAX_UNPACKED_APP_ARCHIVE_BYTES, staged_matches, verified_bundle_hash,
    verify_local_app_archive, verify_online_stage,
};

/// An error from an application update operation.
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The signed feed offers no release newer than the installed app: its
/// update already completed, or the installed version is the same or newer.
/// Callers find it with `downcast_ref` to tell "up to date" from a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpToDate(&'static str);

impl std::fmt::Display for UpToDate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for UpToDate {}

/// The feed and its signature do not belong together: a release replaces them
/// one after the other, so the check is tried again later. Nothing is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotYetPublished;

impl std::fmt::Display for NotYetPublished {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a new version is still being published")
    }
}

impl std::error::Error for NotYetPublished {}

/// Why this installed app cannot update itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// It runs from a disk image, from where macOS translocated it, or from
    /// another volume than its updater directory.
    MoveToApplications,
    /// Its folder or the app itself cannot be written, or macOS refused the
    /// swap before.
    NoWriteAccess,
}

/// Whether the app at `bundle` can be swapped with a bundle kept in `state`.
pub fn blocked(bundle: &Path, state: &Path) -> Option<Blocked> {
    if bundle
        .components()
        .any(|part| part.as_os_str() == "AppTranslocation")
    {
        return Some(Blocked::MoveToApplications);
    }
    let read_only = rustix::fs::statvfs(bundle).is_ok_and(|volume| {
        volume
            .f_flag
            .contains(rustix::fs::StatVfsMountFlags::RDONLY)
    });
    if read_only {
        return Some(Blocked::MoveToApplications);
    }
    let (Some(parent), Ok(app), Ok(kept)) = (
        bundle.parent(),
        fs::symlink_metadata(bundle),
        fs::metadata(state),
    ) else {
        return Some(Blocked::NoWriteAccess);
    };
    if app.dev() != kept.dev() {
        return Some(Blocked::MoveToApplications);
    }
    // Moving a folder into another one also writes the folder itself.
    if access(parent, Access::WRITE_OK).is_err()
        || app.uid() != geteuid().as_raw()
        || app.mode() & 0o222 == 0
        || fs::read_to_string(state.join(REFUSED)).is_ok_and(|version| {
            feed::bundle_version(bundle).is_ok_and(|installed| installed == version)
        })
    {
        return Some(Blocked::NoWriteAccess);
    }
    None
}

const STAGED: &str = crate::STAGED_APP_BUNDLE;
const JOURNAL: &str = "journal.json";
const LOCK: &str = "update.lock";
/// The installed version whose swap macOS refused.
const REFUSED: &str = "refused";
const IDENTIFIER: &str = crate::APP_IDENTIFIER;

/// Explicit changes to an app transaction.
#[derive(Clone, Copy)]
pub enum Action {
    Replace,
    Accept,
    Rollback,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    pub previous: String,
    pub candidate: String,
}

pub fn valid_hash(hash: &str) -> bool {
    hash.len() == 40
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Pins {
    pub fn valid(&self) -> bool {
        valid_hash(&self.previous) && valid_hash(&self.candidate) && self.previous != self.candidate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Pending,
    Activating,
    Accepted,
    Restoring,
    Restored,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    device: u64,
    inode: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    format: u8,
    pins: Pins,
    /// The candidate's product version.
    version: String,
    previous: Identity,
    candidate: Identity,
    phase: Phase,
}

impl Journal {
    fn valid(&self) -> bool {
        self.format == 2
            && self.pins.valid()
            && self.version.len() <= 128
            && self.previous != self.candidate
            && self.previous.device == self.candidate.device
    }

    fn completed_placement(&self) -> Option<Placement> {
        match self.phase {
            Phase::Accepted => Some(Placement::Candidate),
            Phase::Restored => Some(Placement::Previous),
            Phase::Pending | Phase::Activating | Phase::Restoring => None,
        }
    }

    fn inactive(&self, placement: Placement) -> Identity {
        match placement {
            Placement::Previous => self.candidate,
            Placement::Candidate => self.previous,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    Previous,
    Candidate,
}

/// Exclusive owner of the update transaction of one installed app.
pub struct Installation {
    app: PathBuf,
    name: OsString,
    state: PathBuf,
    parent: File,
    directory: File,
    _lock: PrivateFileLock,
}

impl Installation {
    /// Read recovery status while the running app holds its lease. The
    /// updater can still own the journal lock during rollback relaunch.
    pub fn was_restored(app: &Path, state: &Path) -> Result<bool> {
        let (name, parent) = open_app_parent(app)?;
        let Some(journal) = journal_at(state)?
            .read_only()?
            .filter(|journal| journal.phase == Phase::Restored)
        else {
            return Ok(false);
        };
        check_parent(app, &parent)?;
        if bundle_identity(&parent, &name)? != journal.previous {
            return Err("the restored desktop app has an unexpected identity".into());
        }
        Ok(true)
    }

    /// `app` is the installed bundle and `state` the updater's private
    /// directory, both canonical.
    pub fn open(app: &Path, state: &Path) -> Result<Self> {
        let (name, parent) = open_app_parent(app)?;
        prepare_private_directory(state)?;
        if state.canonicalize()? != state {
            return Err("the desktop updater needs a canonical private directory".into());
        }
        let directory = open_archive_directory(state).map_err(|error| error.to_string())?;
        let lock = PrivateFileLock::try_acquire(&state.join(LOCK), FileLockMode::Exclusive)?;
        Ok(Self {
            app: app.to_owned(),
            name,
            state: state.to_owned(),
            parent,
            directory,
            _lock: lock,
        })
    }

    /// The candidate that did not start and was put back.
    pub fn restored_candidate(&self) -> Result<Option<String>> {
        Ok(self
            .store()?
            .load_strict()?
            .filter(|journal| journal.phase == Phase::Restored)
            .map(|journal| journal.pins.candidate))
    }

    fn check_roots(&self) -> Result {
        check_parent(&self.app, &self.parent)?;
        let retained = self.directory.metadata()?;
        let current = open_archive_directory(&self.state)
            .map_err(|error| error.to_string())?
            .metadata()?;
        if (current.dev(), current.ino()) != (retained.dev(), retained.ino()) {
            return Err("the desktop updater directory moved during update".into());
        }
        Ok(())
    }

    fn installed(&self) -> Result<Identity> {
        bundle_identity(&self.parent, &self.name)
    }

    fn staged_path(&self) -> PathBuf {
        self.state.join(STAGED)
    }

    fn staged(&self) -> Result<Option<Identity>> {
        bundle_if_exists(&self.directory, STAGED.as_ref())
    }

    fn placement(&self, journal: &Journal) -> Result<Placement> {
        self.check_roots()?;
        let installed = self.installed()?;
        let placement = if installed == journal.previous {
            Placement::Previous
        } else if installed == journal.candidate {
            Placement::Candidate
        } else {
            return Err(
                "app placement changed outside this transaction; both paths were preserved".into(),
            );
        };
        // A completed transaction no longer needs its inactive bundle.
        if journal.completed_placement() != Some(placement)
            && self.staged()? != Some(journal.inactive(placement))
        {
            return Err(
                "app placement changed outside this transaction; both paths were preserved".into(),
            );
        }
        Ok(placement)
    }

    fn verify(&self, journal: &Journal, placement: Placement, include_candidate: bool) -> Result {
        if self.placement(journal)? != placement {
            return Err("the signed app pair is in an unexpected position".into());
        }
        let kept =
            (self.staged()? == Some(journal.inactive(placement))).then(|| self.staged_path());
        let (previous, candidate) = match placement {
            Placement::Previous => (Some(self.app.clone()), kept),
            Placement::Candidate => (kept, Some(self.app.clone())),
        };
        if let Some(previous) = previous {
            verify_bundle_at(&previous, &journal.pins.previous)?;
        }
        if let Some(candidate) = candidate.filter(|_| include_candidate) {
            verify_bundle_at(&candidate, &journal.pins.candidate)?;
        }
        if self.placement(journal)? != placement {
            return Err("the signed app paths changed during verification".into());
        }
        Ok(())
    }

    fn exchange(&self, journal: &Journal, from: Placement, _running: &PrivateFileLock) -> Result {
        if self.placement(journal)? != from {
            return Err("the app pair moved before replacement".into());
        }
        renameat_with(
            &self.parent,
            &self.name,
            &self.directory,
            STAGED,
            RenameFlags::EXCHANGE,
        )?;
        self.sync()
    }

    fn sync(&self) -> Result {
        self.parent.sync_all()?;
        self.directory.sync_all()?;
        self.check_roots()
    }

    fn store(&self) -> Result<JsonStore<Journal>> {
        journal_at(&self.state)
    }

    fn inspect_pending(&self, pins: Pins) -> Result<Journal> {
        if !pins.valid() {
            return Err("expected two different 40-digit hexadecimal code directory hashes".into());
        }
        let journal = Journal {
            format: 2,
            version: feed::bundle_version(&self.staged_path())?,
            previous: self.installed()?,
            candidate: self.staged()?.ok_or("there is no staged desktop app")?,
            pins,
            phase: Phase::Pending,
        };
        self.verify(&journal, Placement::Previous, true)?;
        Ok(journal)
    }

    fn begin(&self, store: &mut JsonStore<Journal>, pins: Pins) -> Result<Journal> {
        let journal = self.inspect_pending(pins)?;
        self.sync()?;
        store.save(&journal)?;
        Ok(journal)
    }

    /// Verify the signed apps currently at the installed and staged paths.
    pub fn verify_pair(&self, pins: Pins) -> Result {
        self.inspect_pending(pins).map(|_| ())
    }

    /// Persist the verified pending identities before the exchange.
    pub fn prepare_exchange(&self, pins: Pins) -> Result {
        let _running = managed_app_exchange(&self.state)?;
        let mut store = self.store()?;
        if store.load_strict()?.is_some() {
            return Err("app update journal already exists".into());
        }
        self.begin(&mut store, pins).map(|_| ())
    }

    pub fn apply(&self, action: Action, pins: Pins) -> Result<Phase> {
        self.apply_checked(action, pins, || Ok(()))
    }

    fn apply_checked(
        &self,
        action: Action,
        pins: Pins,
        accept: impl FnOnce() -> Result,
    ) -> Result<Phase> {
        if !pins.valid() {
            return Err("expected two different 40-digit hexadecimal code directory hashes".into());
        }
        let mut store = self.store()?;
        let loaded = store.load_strict()?;
        let mut starting = None;
        let mut journal = match (action, loaded) {
            (_, Some(journal)) if journal.pins == pins => journal,
            (Action::Replace, prior)
                if prior.as_ref().is_none_or(|journal| {
                    matches!(journal.phase, Phase::Accepted | Phase::Restored)
                }) =>
            {
                starting = Some(managed_app_exchange(&self.state)?);
                self.begin(&mut store, pins)?
            }
            _ => return Err("app update does not match an available transaction".into()),
        };

        match (action, journal.phase) {
            (Action::Replace, Phase::Pending) => {
                if self.placement(&journal)? == Placement::Previous {
                    let running = starting
                        .take()
                        .map_or_else(|| managed_app_exchange(&self.state), Ok)?;
                    self.verify(&journal, Placement::Previous, true)?;
                    self.exchange(&journal, Placement::Previous, &running)?;
                }
                self.verify(&journal, Placement::Candidate, true)?;
            }
            (Action::Replace | Action::Accept, Phase::Accepted) => {
                self.verify(&journal, Placement::Candidate, true)?;
            }
            (Action::Accept, Phase::Pending | Phase::Activating) => {
                self.verify(&journal, Placement::Candidate, true)?;
                accept()?;
                journal.phase = Phase::Accepted;
                store.save(&journal)?;
            }
            (Action::Rollback, Phase::Pending | Phase::Activating | Phase::Restoring) => {
                let placement = self.placement(&journal)?;
                let running = (placement == Placement::Candidate)
                    .then(|| managed_app_exchange(&self.state))
                    .transpose()?;
                // A failed candidate can itself be damaged. Restore only
                // the verified previous bundle and preserve both inodes.
                self.verify(&journal, placement, false)?;
                if journal.phase != Phase::Restoring {
                    journal.phase = Phase::Restoring;
                    store.save(&journal)?;
                }
                if let Some(running) = running {
                    self.exchange(&journal, placement, &running)?;
                }
                self.verify(&journal, Placement::Previous, false)?;
                journal.phase = Phase::Restored;
                store.save(&journal)?;
            }
            (Action::Replace | Action::Rollback, Phase::Restored) => {
                self.verify(&journal, Placement::Previous, false)?;
            }
            _ => {
                return Err(
                    "requested app update action is unavailable in the current phase".into(),
                );
            }
        }
        self.sync()?;
        let expected = if journal.phase == Phase::Restored {
            Placement::Previous
        } else {
            Placement::Candidate
        };
        if self.placement(&journal)? != expected {
            return Err("the app pair moved before the operation completed".into());
        }
        Ok(journal.phase)
    }

    /// Settle a transaction whose owner ended before finishing it. Only the
    /// installed app itself calls this, so whatever is installed did start.
    /// An app that someone replaced by hand with an older one than the
    /// candidate stays untouched, and updates wait.
    pub fn recover(&self) -> Result {
        let mut store = self.store()?;
        let Some(mut journal) = store.load_strict()? else {
            return Ok(());
        };
        if journal.completed_placement().is_some() {
            return Ok(());
        }
        let installed = self.installed()?;
        if installed == journal.candidate {
            verify_bundle_at(&self.app, &journal.pins.candidate)?;
            journal.phase = Phase::Accepted;
            store.save(&journal)?;
        } else if installed == journal.previous && journal.phase == Phase::Restoring {
            journal.phase = Phase::Restored;
            store.save(&journal)?;
        } else if installed == journal.previous
            || feed::at_least(&feed::bundle_version(&self.app)?, &journal.version)
        {
            fs::remove_file(self.state.join(JOURNAL))?;
        }
        self.sync()
    }

    /// Remove the bundle an accepted update left behind, and what an
    /// interrupted download left.
    pub fn clean_up(&self) -> Result {
        for entry in fs::read_dir(&self.state)? {
            let entry = entry?;
            if entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".archive-stage-")
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
        let accepted = self
            .store()?
            .load_strict()?
            .filter(|journal| journal.phase == Phase::Accepted);
        if let Some(journal) = accepted
            && self.staged()? == Some(journal.previous)
        {
            fs::remove_dir_all(self.staged_path())?;
        }
        self.sync()
    }
}

fn journal_at(state: &Path) -> Result<JsonStore<Journal>> {
    Ok(JsonStore::new(&state.join(JOURNAL), 4096, Journal::valid)?)
}

/// The folder that holds the app. It is not private: /Applications is shared
/// by every administrator.
fn open_app_parent(app: &Path) -> Result<(OsString, File)> {
    let name = app.file_name().ok_or("the desktop app has no name")?;
    let parent = app.parent().ok_or("the desktop app has no folder")?;
    if !app.is_absolute() || parent.canonicalize()? != parent {
        return Err("the desktop app needs an absolute canonical path".into());
    }
    Ok((name.to_owned(), open_directory(parent)?))
}

fn open_directory(path: &Path) -> Result<File> {
    Ok(File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}

fn check_parent(app: &Path, parent: &File) -> Result {
    let retained = parent.metadata()?;
    let current =
        open_directory(app.parent().ok_or("the desktop app has no folder")?)?.metadata()?;
    if (current.dev(), current.ino()) != (retained.dev(), retained.ino()) {
        return Err("the desktop app folder moved during update".into());
    }
    Ok(())
}

fn bundle_identity(directory: &File, name: &std::ffi::OsStr) -> Result<Identity> {
    bundle_if_exists(directory, name)?.ok_or_else(|| rustix::io::Errno::NOENT.into())
}

fn bundle_if_exists(directory: &File, name: &std::ffi::OsStr) -> Result<Option<Identity>> {
    let metadata = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(metadata) => metadata,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if FileType::from_raw_mode(metadata.st_mode) != FileType::Directory
        || metadata.st_uid != geteuid().as_raw()
        || metadata.st_mode & 0o022 != 0
    {
        return Err("desktop update requires owned, non-aliased app directories".into());
    }
    Ok(Some(Identity {
        device: metadata.st_dev as u64,
        inode: metadata.st_ino,
    }))
}

fn codesign_verify(path: &Path, requirement: &str) -> Result {
    let status = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(format!("-R={requirement}"))
        .arg(path)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!(
            "{} failed signature or pinned code identity verification",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn verify_bundle_at(path: &Path, hash: &str) -> Result {
    codesign_verify(
        path,
        &format!(r#"identifier "{IDENTIFIER}" and cdhash H"{hash}""#),
    )
}
