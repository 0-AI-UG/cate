//! Signed macOS application update transactions over injected roots and feed trust.

use crate::{
    FileLockMode, JsonStore, PrivateFileLock, managed_app_exchange, open_archive_directory,
};
use rustix::{
    fs::{AtFlags, FileType, RenameFlags, renameat_with, statat},
    process::geteuid,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

mod activate;
mod feed;
mod fetch;
mod native;
mod stage;
pub use activate::{
    Activation, DesktopLaunchProfile, activate, activate_feed, activate_feed_with_profile,
    install_feed,
};
pub use feed::{
    FeedSource, VerifiedFeed, discover_and_stage, fetch, fetch_for_staging, load, prepare,
    restage_online, signing_message, stage_online,
};
pub use native::{bounded_read, mach_o, regular};
pub use stage::{
    MAX_APP_ARCHIVE_ENTRIES, MAX_UNPACKED_APP_ARCHIVE_BYTES, stage, verified_bundle_hash,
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

pub const INSTALLED: &str = "Cate.app";
pub const STAGED: &str = "Cate-next.app";
const JOURNAL: &str = ".cate-app-update.json";
const LOCK: &str = ".cate-app-update.lock";
const IDENTIFIER: &str = "com.cate.app";

/// Explicit changes to a managed app transaction.
#[derive(Clone, Copy)]
pub enum Action {
    Replace,
    Accept,
    Rollback,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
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

    fn retained_name(&self) -> String {
        format!("Cate-retained-{}-{}.app", self.previous, self.candidate)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Pending,
    /// Exchanged while Cate quit. The candidate accepts itself when it starts.
    Installed,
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
    previous: Identity,
    candidate: Identity,
    phase: Phase,
}

impl Journal {
    fn valid(&self) -> bool {
        self.format == 1
            && self.pins.valid()
            && self.previous != self.candidate
            && self.previous.device == self.candidate.device
    }

    fn completed_placement(&self) -> Option<Placement> {
        match self.phase {
            Phase::Accepted => Some(Placement::Candidate),
            Phase::Restored => Some(Placement::Previous),
            Phase::Pending | Phase::Installed | Phase::Activating | Phase::Restoring => None,
        }
    }

    fn inactive(&self, placement: Placement) -> Identity {
        match placement {
            Placement::Previous => self.candidate,
            Placement::Candidate => self.previous,
        }
    }

    fn retained_name(&self) -> String {
        self.pins.retained_name()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    Previous,
    Candidate,
}

/// Exclusive owner of a managed application transaction on the local disk.
pub struct Installation {
    path: PathBuf,
    directory: File,
    _lock: PrivateFileLock,
}

impl Installation {
    /// Read recovery status while the running app holds its installation lease.
    /// The updater can still own the journal lock during rollback relaunch.
    pub fn was_restored(path: &Path) -> Result<bool> {
        let directory = open_archive_directory(path).map_err(|error| error.to_string())?;
        if path.canonicalize()? != path {
            return Err("desktop installation root must be an absolute canonical path".into());
        }
        let Some(journal) = Self::journal_at(path)?
            .read_only()?
            .filter(|journal| journal.phase == Phase::Restored)
        else {
            return Ok(false);
        };
        check_root(path, &directory)?;
        if bundle_identity(&directory, INSTALLED)? != journal.previous {
            return Err("the restored desktop app has an unexpected identity".into());
        }
        Ok(true)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let directory = open_archive_directory(path).map_err(|error| error.to_string())?;
        if path.canonicalize()? != path {
            return Err("desktop installation root must be an absolute canonical path".into());
        }
        let lock = PrivateFileLock::try_acquire(&path.join(LOCK), FileLockMode::Exclusive)?;
        let installation = Self {
            path: path.to_owned(),
            directory,
            _lock: lock,
        };
        installation.check_root()?;
        Ok(installation)
    }

    /// Identify the failed transition so the scheduler can keep its exact
    /// records and fetch a replacement into a different durable slot.
    pub fn restored_candidate(&self) -> Result<Option<String>> {
        let Some(journal) = self
            .store()?
            .load_strict()?
            .filter(|journal| journal.phase == Phase::Restored)
        else {
            return Ok(None);
        };
        if self.placement(&journal)? != Placement::Previous {
            return Err("the restored desktop app pair is in an unexpected position".into());
        }
        Ok(Some(journal.pins.candidate))
    }

    fn check_root(&self) -> Result {
        check_root(&self.path, &self.directory)
    }

    fn bundle(&self, name: &str) -> Result<Identity> {
        bundle_identity(&self.directory, name)
    }

    fn placement(&self, journal: &Journal) -> Result<Placement> {
        self.locate_pair(journal).map(|(placement, _)| placement)
    }

    fn locate_pair(&self, journal: &Journal) -> Result<(Placement, Cow<'static, str>)> {
        self.check_root()?;
        let installed = self.bundle(INSTALLED)?;
        let placement = if installed == journal.previous {
            Placement::Previous
        } else if installed == journal.candidate {
            Placement::Candidate
        } else {
            return Err(
                "app placement changed outside this transaction; both paths were preserved".into(),
            );
        };
        let expected = journal.inactive(placement);
        if bundle_if_exists(&self.directory, STAGED)? == Some(expected) {
            return Ok((placement, Cow::Borrowed(STAGED)));
        }
        if journal.completed_placement() == Some(placement) {
            let retained = journal.retained_name();
            if bundle_if_exists(&self.directory, &retained)? == Some(expected) {
                return Ok((placement, Cow::Owned(retained)));
            }
        }
        Err("app placement changed outside this transaction; both paths were preserved".into())
    }

    fn verify_bundle(&self, name: &str, hash: &str) -> Result {
        verify_bundle_at(&self.path.join(name), hash)
    }

    fn verify(&self, journal: &Journal, placement: Placement, include_candidate: bool) -> Result {
        let (current, inactive) = self.locate_pair(journal)?;
        if current != placement {
            return Err("the signed app pair is in an unexpected position".into());
        }
        let (previous, candidate) = match placement {
            Placement::Previous => (INSTALLED, inactive.as_ref()),
            Placement::Candidate => (inactive.as_ref(), INSTALLED),
        };
        self.verify_bundle(previous, &journal.pins.previous)?;
        if include_candidate {
            self.verify_bundle(candidate, &journal.pins.candidate)?;
        }
        if self.locate_pair(journal)? != (placement, inactive) {
            return Err("the signed app paths changed during verification".into());
        }
        Ok(())
    }

    fn retain_inactive(&self, journal: &Journal, placement: Placement) -> Result {
        if journal.completed_placement() != Some(placement) {
            return Err("only a completed update can retain its inactive app".into());
        }
        let _running = crate::app_lease::managed_staged_app_exchange(&self.path)?;
        self.verify(journal, placement, placement == Placement::Candidate)?;
        if self.bundle(STAGED)? != journal.inactive(placement) {
            return Err("the inactive app changed before retention".into());
        }
        let retained = journal.retained_name();
        renameat_with(
            &self.directory,
            STAGED,
            &self.directory,
            retained.as_str(),
            RenameFlags::NOREPLACE,
        )?;
        self.sync()?;
        if self.locate_pair(journal)? != (placement, Cow::Owned(retained)) {
            return Err("the inactive app moved after retention".into());
        }
        Ok(())
    }

    fn exchange(&self, journal: &Journal, from: Placement, _running: &PrivateFileLock) -> Result {
        if self.placement(journal)? != from {
            return Err("the app pair moved before replacement".into());
        }
        renameat_with(
            &self.directory,
            INSTALLED,
            &self.directory,
            STAGED,
            RenameFlags::EXCHANGE,
        )?;
        self.sync()
    }

    fn sync(&self) -> Result {
        self.directory.sync_all()?;
        self.check_root()
    }

    fn store(&self) -> Result<JsonStore<Journal>> {
        Self::journal_at(&self.path)
    }

    fn journal_at(path: &Path) -> Result<JsonStore<Journal>> {
        Ok(JsonStore::new(&path.join(JOURNAL), 4096, Journal::valid)?)
    }

    fn inspect_pending(&self, pins: Pins) -> Result<Journal> {
        if !pins.valid() {
            return Err("expected two different 40-digit hexadecimal code directory hashes".into());
        }
        let journal = Journal {
            format: 1,
            pins,
            previous: self.bundle(INSTALLED)?,
            candidate: self.bundle(STAGED)?,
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
        let _running = managed_app_exchange(&self.path)?;
        let mut store = self.store()?;
        if store.load_strict()?.is_some() {
            return Err("app update journal already exists".into());
        }
        self.begin(&mut store, pins).map(|_| ())
    }

    /// Exchange the verified pair without starting the candidate, for a quit
    /// that leaves Cate closed. The journal names the exchange first, so an
    /// interrupted one can be repeated or withdrawn.
    fn install(&self, pins: Pins) -> Result<Phase> {
        let running = managed_app_exchange(&self.path)?;
        let mut store = self.store()?;
        let journal = match store.load_strict()? {
            Some(journal) if journal.pins == pins => match journal.phase {
                Phase::Accepted | Phase::Restored => return Ok(journal.phase),
                Phase::Installed => journal,
                _ => return Err("recover the pending desktop app update before installing".into()),
            },
            Some(journal) if journal.completed_placement().is_none() => {
                return Err("recover the pending desktop app update before installing".into());
            }
            _ => {
                let mut journal = self.inspect_pending(pins)?;
                journal.phase = Phase::Installed;
                self.sync()?;
                store.save(&journal)?;
                journal
            }
        };
        if self.placement(&journal)? == Placement::Previous {
            self.verify(&journal, Placement::Previous, true)?;
            self.exchange(&journal, Placement::Previous, &running)?;
        }
        self.verify(&journal, Placement::Candidate, true)?;
        Ok(journal.phase)
    }

    /// Accept an update installed while Cate quit, once its app has started.
    /// One interrupted before the exchange left the previous app in place and
    /// is withdrawn, so that it can be staged and installed again. Returns
    /// whether the running app is a newly accepted one.
    pub fn confirm_installed(&self) -> Result<bool> {
        let Some(journal) = self
            .store()?
            .load_strict()?
            .filter(|journal| journal.phase == Phase::Installed)
        else {
            return Ok(false);
        };
        if self.placement(&journal)? == Placement::Previous {
            std::fs::remove_file(self.path.join(JOURNAL))?;
            self.sync()?;
            return Ok(false);
        }
        self.apply(Action::Accept, journal.pins)?;
        Ok(true)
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
                starting = Some(managed_app_exchange(&self.path)?);
                self.begin(&mut store, pins)?
            }
            _ => return Err("app update does not match an available transaction".into()),
        };

        match (action, journal.phase) {
            (Action::Replace, Phase::Pending) => {
                if self.placement(&journal)? == Placement::Previous {
                    let running = starting
                        .take()
                        .map_or_else(|| managed_app_exchange(&self.path), Ok)?;
                    self.verify(&journal, Placement::Previous, true)?;
                    self.exchange(&journal, Placement::Previous, &running)?;
                }
                self.verify(&journal, Placement::Candidate, true)?;
            }
            (Action::Replace | Action::Accept, Phase::Accepted) => {
                self.verify(&journal, Placement::Candidate, true)?;
            }
            (Action::Accept, Phase::Pending | Phase::Installed | Phase::Activating) => {
                self.verify(&journal, Placement::Candidate, true)?;
                accept()?;
                journal.phase = Phase::Accepted;
                store.save(&journal)?;
            }
            (
                Action::Rollback,
                Phase::Pending | Phase::Installed | Phase::Activating | Phase::Restoring,
            ) => {
                let placement = self.placement(&journal)?;
                let running = (placement == Placement::Candidate)
                    .then(|| managed_app_exchange(&self.path))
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
}

fn check_root(path: &Path, directory: &File) -> Result {
    let retained = directory.metadata()?;
    let current = open_archive_directory(path)
        .map_err(|error| error.to_string())?
        .metadata()?;
    if (current.dev(), current.ino()) != (retained.dev(), retained.ino()) {
        return Err("desktop installation root moved during update".into());
    }
    Ok(())
}

fn bundle_identity(directory: &File, name: &str) -> Result<Identity> {
    bundle_if_exists(directory, name)?.ok_or_else(|| rustix::io::Errno::NOENT.into())
}

fn bundle_if_exists(directory: &File, name: &str) -> Result<Option<Identity>> {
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

fn verify_bundle_at(path: &Path, hash: &str) -> Result {
    let requirement = format!(r#"-R=identifier "{IDENTIFIER}" and cdhash H"{hash}""#);
    let status = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep", &requirement])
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
