//! The private Git directory of a checkout, and Git in it.

use super::*;

/// The settings that decide which content a working file stands for.
const SETTINGS: [&str; 10] = [
    "core.autocrlf",
    "core.eol",
    "core.ignorecase",
    "core.filemode",
    "core.symlinks",
    "core.precomposeunicode",
    "core.trustctime",
    "core.checkstat",
    "core.sparsecheckout",
    "core.sparsecheckoutcone",
];

/// What the repository's configuration says about its files.
pub(super) struct Settings {
    arguments: Vec<String>,
    pub(super) excludes: Option<PathBuf>,
    /// The filters that would change content on its way into Git.
    pub(super) filters: BTreeSet<Vec<u8>>,
}

impl Settings {
    /// Read with the user's Git: reading the configuration runs nothing.
    pub(super) fn read(
        git: &UserGit,
        root: &Path,
        layout: &GitLayout,
        deadline: Instant,
    ) -> Result<Self, RpcError> {
        let mut command = git.command_in(root);
        command
            .arg("--git-dir")
            .arg(&layout.admin)
            .args(["config", "--null", "--list"]);
        let output = run(command, MAX_LIST_BYTES, deadline)?;
        let mut values = BTreeMap::new();
        for entry in String::from_utf8_lossy(&output).split('\0') {
            if !entry.is_empty() {
                let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
                values.insert(key.to_owned(), value.to_owned());
            }
        }
        if values
            .get("extensions.objectformat")
            .is_some_and(|format| format != "sha1")
        {
            return Err(unverifiable());
        }
        let home = git.environment.get("HOME").map(PathBuf::from);
        let file = |key: &str, name: &str| {
            let path = match values.get(key) {
                Some(path) => match path.strip_prefix("~/") {
                    Some(path) => home.as_ref()?.join(path),
                    None => root.join(path),
                },
                None => (git.environment.get("XDG_CONFIG_HOME"))
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from)
                    .or_else(|| Some(home.as_ref()?.join(".config")))?
                    .join("git")
                    .join(name),
            };
            path.is_file().then_some(path)
        };
        let mut arguments: Vec<_> = SETTINGS
            .iter()
            .filter_map(|key| Some(format!("{key}={}", values.get(*key)?)))
            .collect();
        arguments.extend(
            file("core.attributesfile", "attributes")
                .map(|path| format!("core.attributesFile={}", path.display())),
        );
        Ok(Self {
            arguments,
            excludes: file("core.excludesfile", "ignore"),
            filters: values
                .iter()
                .filter(|(_, value)| !value.is_empty())
                .filter_map(|(key, _)| {
                    let name = key.strip_prefix("filter.")?;
                    let name =
                        (name.strip_suffix(".clean")).or_else(|| name.strip_suffix(".process"))?;
                    Some(name.as_bytes().to_vec())
                })
                .collect(),
        })
    }
}

impl Snapshot<'_> {
    /// Git in the private directory, with nothing of the user's or the
    /// repository's setup but what [`SETTINGS`] names.
    pub(super) fn private(&self) -> GitCommand {
        let mut command = self.git.command_in(self.root);
        command
            .env_clear()
            .env(
                "PATH",
                self.git
                    .environment
                    .get("PATH")
                    .map_or("/usr/bin:/bin", String::as_str),
            )
            .env("HOME", "/dev/null")
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_DIR", self.directory)
            .env("GIT_WORK_TREE", self.root)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.fsync=none",
                "-c",
                "core.compression=1",
                "-c",
                "core.safecrlf=false",
                "-c",
                "gc.auto=0",
            ]);
        for setting in &self.settings.arguments {
            command.args(["-c", setting]);
        }
        let largest = format!("core.bigFileThreshold={MAX_FILE_BYTES}");
        command.args(["-c", &largest]);
        command
    }

    pub(super) fn git(&self, arguments: &[&str], limit: usize) -> Result<Vec<u8>, RpcError> {
        let mut command = self.private();
        command.args(arguments);
        run(command, limit, self.deadline)
    }

    /// The same with `input` to read, passed as a file: Git reads and writes
    /// at once.
    pub(super) fn fed(&self, arguments: &[&str], input: &[u8]) -> Result<Vec<u8>, RpcError> {
        let list = self.directory.join("input");
        fs::write(&list, input).map_err(storage)?;
        let mut command = self.private();
        command
            .args(arguments)
            .stdin(Stdio::from(fs::File::open(&list).map_err(storage)?));
        run(command, MAX_LIST_BYTES, self.deadline)
    }

    /// The checkout's own HEAD, empty before its first commit.
    pub(super) fn head(&self) -> Result<String, RpcError> {
        let mut command = self.private();
        command.env("GIT_DIR", &self.layout.admin).args([
            "rev-parse",
            "--verify",
            "--quiet",
            "HEAD^{commit}",
        ]);
        match run(command, 1024, self.deadline) {
            Ok(head) => Ok(text(head)),
            Err(cause) if refused(&cause) => Ok(String::new()),
            Err(cause) => Err(cause),
        }
    }

    pub(super) fn head_log(&self) -> PathBuf {
        self.layout.admin.join("logs/HEAD")
    }

    /// A new private directory. It starts from the checkout's index, whose
    /// unchanged files need not be read again.
    pub(super) fn prepare(&self) -> io::Result<()> {
        match fs::remove_dir_all(self.directory) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(self.directory)?;
        for name in ["refs", "info", "objects", "objects/info"] {
            fs::create_dir(self.directory.join(name))?;
        }
        fs::write(self.directory.join("HEAD"), "ref: refs/heads/none\n")?;
        fs::write(
            self.directory.join("config"),
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
        )?;
        for entry in fs::read_dir(&self.layout.admin)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "index" || name.as_bytes().starts_with(b"sharedindex.") {
                let modified = entry.metadata()?.modified()?;
                let copy = self.directory.join(&name);
                fs::copy(entry.path(), &copy)?;
                // Git reads files again that changed after their index.
                fs::File::options()
                    .write(true)
                    .open(copy)?
                    .set_modified(modified)?;
            }
        }
        Ok(())
    }

    /// Lends the repository's objects and what says how to read its files.
    pub(super) fn lend(&self) -> io::Result<()> {
        // Snapshots of one checkout run one at a time: a lock is a dead one's.
        match fs::remove_file(self.directory.join("index.lock")) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut objects = self.layout.common.join("objects").into_os_string();
        objects.push("\n");
        fs::write(
            self.directory.join("objects/info/alternates"),
            objects.as_bytes(),
        )?;
        for name in ["info/attributes", "shallow"] {
            let copy = self.directory.join(name);
            match fs::copy(self.layout.common.join(name), &copy) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if copy.exists() {
                        fs::remove_file(copy)?;
                    }
                }
                copied => {
                    copied?;
                }
            }
        }
        Ok(())
    }
}
