//! Deciding a replacement whose writer died or failed partway.

use super::*;

const MARKER: &str = "plan.json";
const REPLACEMENT: &str = "replacement";

impl ConfinedFileWriter {
    /// Decide an interrupted publication from the destination alone. `Some` is
    /// its identity when it durably holds exactly the intended bytes. `None`
    /// means it holds anything else: the old file, an outside change or nothing.
    ///
    /// An exchange can displace a file that changed after the plan observed it.
    /// That file goes back first, so it is found here as an outside change.
    pub fn settle(&self, plan: &FileReplacement) -> io::Result<Option<(u64, u64)>> {
        if !plan.valid() {
            return Err(invalid());
        }
        self.root.validate_root()?;
        self.restore_unseen(plan)?;
        let path = plan.path();
        let leaf = path.file_name().ok_or_else(invalid)?;
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let parent = match self.root.listing_directory(directory, true) {
            Ok(parent) => parent,
            Err(error) if elsewhere(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let found = match stamp(&parent, leaf, plan.replacement.bytes, false) {
            Ok(found) if found.content == plan.replacement => found,
            Ok(_) => return Ok(None),
            // Larger, not a regular file, or being written to right now.
            Err(error) if elsewhere(&error) || error.kind() == io::ErrorKind::Interrupted => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        opened(&parent, leaf, OFlags::RDONLY, Mode::empty())?.sync_all()?;
        if plan.builds_parents() {
            for directory in directory.ancestors() {
                let directory = if directory.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    directory
                };
                sync(&self.root.listing_directory(directory, true)?)?;
            }
        } else {
            sync(&parent)?;
        }
        let synced = stamp(&parent, leaf, plan.replacement.bytes, false)?;
        if synced.identity != found.identity || synced.content != plan.replacement {
            return Err(conflict());
        }
        self.root.validate_root()?;
        Ok(Some(found.identity))
    }

    fn restore_unseen(&self, plan: &FileReplacement) -> io::Result<()> {
        if plan.recreate {
            return Ok(());
        }
        // Publication needs the original parent and a complete staging marker.
        // Without them nothing was displaced, or it is out of reach.
        let Ok(parent) = self.parent(plan) else {
            return Ok(());
        };
        let Ok(stage) = self.stage_dir(&parent, plan) else {
            return Ok(());
        };
        let leaf = plan.path().file_name().ok_or_else(invalid)?;
        if !displaced(&stage, plan)? || observed_preimage(&stage, plan) {
            return Ok(());
        }
        let published = |dir: &Dir, name: &std::ffi::OsStr| {
            stamp(dir, name, plan.replacement.bytes, false)
                .is_ok_and(|file| file.content == plan.replacement)
        };
        // Another change already took the destination. Keep the displaced file
        // in staging instead of choosing between the two.
        if !published(&parent, leaf) {
            return Ok(());
        }
        let exchange = || renameat_with(&stage, REPLACEMENT, &parent, leaf, RenameFlags::EXCHANGE);
        exchange()?;
        if !published(&stage, REPLACEMENT.as_ref()) {
            exchange()?;
            return Err(conflict());
        }
        sync(&stage)?;
        sync(&parent)
    }

    /// Remove the staging directory of a settled replacement. Its writer may
    /// have stopped anywhere, so each file must be the start of what this plan
    /// writes, or the displaced file that the plan observed. Anything else is
    /// refused and stays.
    pub fn discard_settled(&self, plan: &FileReplacement, intended: &[u8]) -> io::Result<()> {
        if FileContentVersion::of(intended) != plan.replacement {
            return Err(invalid());
        }
        let parent = self.parent(plan)?;
        let Some(stage) = Self::owned_stage(plan, &parent)? else {
            return Ok(());
        };
        let marker = serde_json::to_vec(plan).map_err(io::Error::other)?;
        require_start_of(&stage, MARKER, &marker)?;
        if !observed_preimage(&stage, plan) {
            if displaced(&stage, plan)? {
                return Err(conflict());
            }
            require_start_of(&stage, REPLACEMENT, intended)?;
        }
        if plan.builds_parents() {
            Self::cleanup_parent_tree(plan, &stage, false)?;
        }
        for name in [REPLACEMENT, MARKER] {
            match unlinkat(&stage, name, AtFlags::empty()) {
                Ok(()) | Err(rustix::io::Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
        }
        sync(&stage)?;
        unlinkat(&parent, plan.name(), AtFlags::REMOVEDIR)?;
        sync(&parent)
    }
}

/// The path no longer leads to a regular file through real directories.
fn elsewhere(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
}

/// Staging holds the original file, so the exchange took place.
fn displaced(stage: &Dir, plan: &FileReplacement) -> io::Result<bool> {
    if plan.recreate {
        return Ok(false);
    }
    match statat(stage, REPLACEMENT, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => {}
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    let file = opened(stage, REPLACEMENT.as_ref(), OFlags::RDONLY, Mode::empty())?;
    Ok(identity(&file.metadata()?) == plan.previous_identity)
}

/// Staging holds the original file exactly as the plan observed it.
fn observed_preimage(stage: &Dir, plan: &FileReplacement) -> bool {
    !plan.recreate
        && stamp(stage, REPLACEMENT.as_ref(), plan.previous.bytes, false).is_ok_and(|file| {
            file.identity == plan.previous_identity && file.content == plan.previous
        })
}

fn require_start_of(stage: &Dir, name: &str, whole: &[u8]) -> io::Result<()> {
    let file = match opened(stage, name.as_ref(), OFlags::RDONLY, Mode::empty()) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(conflict());
    }
    let mut bytes = Vec::new();
    file.take(whole.len() as u64 + 1).read_to_end(&mut bytes)?;
    if whole.starts_with(&bytes) {
        Ok(())
    } else {
        Err(conflict())
    }
}

#[cfg(test)]
pub(super) mod tests;
