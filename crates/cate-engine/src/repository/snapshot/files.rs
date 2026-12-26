//! Which files changed, and how each of them gets into the private index.

use super::*;

/// The files to bring into the private index.
#[derive(Default)]
pub(super) struct Pending {
    /// Whose content is copied.
    copied: Vec<PathBuf>,
    /// Index entries written as such: mode, object and path.
    entries: Vec<(u32, String, PathBuf)>,
    pub(super) held: BTreeMap<String, Stamp>,
    pub(super) bytes: u64,
}

impl Snapshot<'_> {
    /// The files Git does not know and does not ignore. A repository inside
    /// this one is not a file.
    pub(super) fn untracked(&self) -> Result<Vec<PathBuf>, RpcError> {
        let mut command = self.private();
        command.args([
            "ls-files",
            "-z",
            "--others",
            "--exclude-per-directory=.gitignore",
        ]);
        let own = self.layout.common.join("info/exclude");
        let excludes = self.settings.excludes.iter();
        for file in excludes.chain(own.is_file().then_some(&own)) {
            command.arg("--exclude-from").arg(file);
        }
        let output = run(command, MAX_LIST_BYTES, self.deadline)?;
        Ok(names(&output)
            .filter(|path| !path.as_os_str().as_bytes().ends_with(b"/"))
            .collect())
    }

    /// The paths among `candidates` whose content a filter would change.
    pub(super) fn filtered(
        &self,
        candidates: &BTreeSet<PathBuf>,
    ) -> Result<BTreeSet<PathBuf>, RpcError> {
        if self.settings.filters.is_empty() {
            return Ok(BTreeSet::new());
        }
        let output = self.fed(
            &["check-attr", "-z", "--stdin", "filter"],
            &list(candidates),
        )?;
        let fields: Vec<_> = output.split(|byte| *byte == 0).collect();
        Ok(fields
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|field| self.settings.filters.contains(field[2]))
            .map(|field| PathBuf::from(OsStr::from_bytes(field[0])))
            .collect())
    }

    /// Decides how each changed file gets into the private index. One that is
    /// too large or filtered is not copied. Where the checkout's index knows
    /// what the file stands for, that counts; otherwise a mark says that it
    /// changed.
    pub(super) fn sort(
        &self,
        candidates: BTreeSet<PathBuf>,
        held: &BTreeMap<String, Stamp>,
    ) -> Result<Pending, RpcError> {
        let filtered = self.filtered(&candidates)?;
        let marks =
            gix::odb::loose::Store::at(self.directory.join("objects"), gix::hash::Kind::Sha1);
        let mut index = None;
        let mut pending = Pending::default();
        for path in candidates {
            let absolute = self.root.join(&path);
            let name = path.to_str();
            let was_held = name.is_some_and(|name| held.contains_key(name));
            let gone = (0, "0".repeat(40), path.clone());
            let metadata = match fs::symlink_metadata(&absolute) {
                Ok(metadata) => metadata,
                Err(_) => {
                    pending.entries.push(gone);
                    continue;
                }
            };
            let kind = metadata.file_type();
            if !(kind.is_file()
                || kind.is_symlink()
                || kind.is_dir() && absolute.join(DOT_GIT).exists())
            {
                pending.entries.push(gone);
                continue;
            }
            // Git cannot read it either. It stays as it was.
            if kind.is_file() && fs::File::open(&absolute).is_err() {
                continue;
            }
            let copied = pending.bytes + metadata.len();
            if !kind.is_file()
                || metadata.len() <= MAX_FILE_BYTES
                    && copied <= MAX_COPIED_BYTES
                    && !filtered.contains(&path)
            {
                if was_held {
                    pending.entries.push(gone);
                }
                pending.bytes = copied;
                pending.copied.push(path);
                continue;
            }
            let Some(name) = name else {
                continue;
            };
            let stamp = Stamp::of(&metadata);
            let index = index.get_or_insert_with(|| {
                gix::index::File::at(
                    self.layout.admin.join("index"),
                    gix::hash::Kind::Sha1,
                    true,
                    Default::default(),
                )
                .ok()
            });
            let known = index
                .as_ref()
                .and_then(|index| index.entry_by_path(BStr::new(name)))
                .filter(|entry| stamp.is(&entry.stat));
            let (mode, object) = match known {
                Some(entry) => (entry.mode.bits(), entry.id.to_string()),
                None => {
                    let mark = marks
                        .write_buf(gix::objs::Kind::Blob, format!("{stamp:?}\n").as_bytes())
                        .map_err(|_| storage(io::Error::other("mark")))?;
                    let executable = metadata.mode() & 0o111 != 0;
                    let mode = if executable { 0o100_755 } else { 0o100_644 };
                    (mode, mark.to_string())
                }
            };
            pending.entries.push((mode, object, path.clone()));
            pending.held.insert(name.to_owned(), stamp);
        }
        Ok(pending)
    }

    pub(super) fn add(&self, pending: &Pending) -> Result<(), RpcError> {
        if !pending.entries.is_empty() {
            let mut entries = Vec::new();
            for (mode, object, path) in &pending.entries {
                entries.extend_from_slice(format!("{mode:o} {object}\t").as_bytes());
                entries.extend_from_slice(path.as_os_str().as_bytes());
                entries.push(0);
            }
            self.fed(
                &["update-index", "-z", "--replace", "--index-info"],
                &entries,
            )?;
        }
        self.copy(&pending.copied)?;
        if !pending.held.is_empty() {
            // Git leaves them alone: their stamps say when they change.
            let held = list(pending.held.keys().map(Path::new));
            self.fed(
                &["update-index", "--assume-unchanged", "-z", "--stdin"],
                &held,
            )?;
        }
        Ok(())
    }

    /// Git stops at the first file it cannot read, which may be there only
    /// for a moment. The others count all the same.
    pub(super) fn copy(&self, paths: &[PathBuf]) -> Result<(), RpcError> {
        if paths.is_empty() {
            return Ok(());
        }
        let arguments = [
            "update-index",
            "--add",
            "--remove",
            "--replace",
            "-z",
            "--stdin",
        ];
        match self.fed(&arguments, &list(paths)) {
            Ok(_) => Ok(()),
            Err(cause) if !refused(&cause) => Err(cause),
            // An index that cannot be read fails for each of them.
            Err(cause) if self.git(&["ls-files", "--", "."], MAX_LIST_BYTES).is_err() => Err(cause),
            Err(_) if paths.len() == 1 => Ok(()),
            Err(_) => {
                let (first, second) = paths.split_at(paths.len() / 2);
                self.copy(first)?;
                self.copy(second)
            }
        }
    }
}

pub(super) fn names(output: &[u8]) -> impl Iterator<Item = PathBuf> + '_ {
    output
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| PathBuf::from(OsStr::from_bytes(name)))
}

fn list(paths: impl IntoIterator<Item = impl AsRef<Path>>) -> Vec<u8> {
    let mut list = Vec::new();
    for path in paths {
        list.extend_from_slice(path.as_ref().as_os_str().as_bytes());
        list.push(0);
    }
    list
}
