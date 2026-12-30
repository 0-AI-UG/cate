//! `cate` in a terminal: a launcher of the terminal's own, first on its PATH,
//! that runs the CLI of this install against this runtime with this token.
//! Shell snapshots of agents keep PATH, so the launcher carries both. The
//! launchers of the agent CLIs come right after it.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// Where the launchers of a workspace are, below its private data.
pub(crate) const DIRECTORY: &str = "cli";
/// The folder of one terminal's launcher and the startup files that keep it
/// first. Dropping it removes it, unless a newer
/// terminal of the same panel wrote its own since.
pub(super) struct Launcher {
    directory: PathBuf,
    /// Says whose folder it is: the launcher, or that there is none.
    script: Vec<u8>,
    /// First on the PATH, in this order.
    first: Vec<PathBuf>,
}

impl Drop for Launcher {
    fn drop(&mut self) {
        if fs::read(self.directory.join("cate")).is_ok_and(|now| now == self.script) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}

/// Launchers a runtime that ended without its terminals left behind.
pub(crate) fn clear(data: &Path) {
    let _ = fs::remove_dir_all(data.join(DIRECTORY));
}

impl Launcher {
    pub(super) fn write(
        data: &Path,
        panel: &str,
        cli: Option<&Path>,
        socket: &OsStr,
        token: &str,
        agents: &[PathBuf],
    ) -> io::Result<Self> {
        // The name becomes a folder, and the folder a PATH entry.
        let named = !matches!(panel, "" | "." | "..")
            && panel
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
        let directory = data.join(DIRECTORY).join(panel);
        let mut first = agents.to_vec();
        if cli.is_some() {
            first.insert(0, directory.clone());
        }
        let text = |path: &Path| path.to_str().is_some_and(|path| !path.contains(':'));
        if !named || !text(&directory) || !first.iter().all(|folder| text(folder)) {
            return Err(io::Error::other("no launcher folder for this terminal"));
        }
        private_directory(&data.join(DIRECTORY))?;
        private_directory(&directory)?;
        let script = match cli {
            Some(cli) => {
                let (Some(cli), Some(socket)) = (cli.to_str(), socket.to_str()) else {
                    return Err(io::Error::other("a launcher path is not text"));
                };
                format!(
                    "#!/bin/sh\nexport CATE_SOCKET={}\nexport CATE_TOKEN={}\nexec {} \"$@\"\n",
                    quote(socket),
                    quote(token),
                    quote(cli),
                )
            }
            // The commands of the CLI are off.
            None => format!("#!/bin/sh\n# {token}\necho 'cate: command not found' >&2\nexit 127\n"),
        }
        .into_bytes();
        replace(&directory, "cate", &script)?;
        Ok(Self {
            directory,
            script,
            first,
        })
    }

    /// Put the launcher first on the terminal's PATH. A shell of its own also
    /// keeps it first after its startup files, which may set PATH anew.
    pub(super) fn put_on_path(
        &self,
        shell: Option<&Path>,
        args: &mut Vec<OsString>,
        environment: &mut BTreeMap<OsString, OsString>,
    ) -> io::Result<()> {
        crate::agent_hooks::put_first(&self.first, environment);
        let first: Vec<&str> = self
            .first
            .iter()
            .map(|folder| folder.to_str().expect("checked when written"))
            .collect();
        if first.is_empty() {
            return Ok(());
        }
        let bins = quote(&first.join(":"));
        let Some(name) = shell.and_then(Path::file_name).and_then(OsStr::to_str) else {
            return Ok(());
        };
        // Only a shell a person types into has startup files to outlast.
        let login = args.iter().any(|arg| arg == "-l" || arg == "--login");
        if !args
            .iter()
            .all(|arg| arg == "-l" || arg == "--login" || arg == "-i")
        {
            return Ok(());
        }
        match name {
            "zsh" => {
                if let Some(own) = environment.get(OsStr::new("ZDOTDIR")).cloned() {
                    environment.insert("CATE_ZDOTDIR".into(), own);
                }
                let folder = self.directory.join("zsh");
                private_directory(&folder)?;
                let bins = first.iter().map(|bin| quote(bin)).collect::<Vec<_>>();
                let bins = bins.join(" ");
                replace(
                    &folder,
                    ".zshenv",
                    format!(
                        "if (( ${{+CATE_ZDOTDIR}} )); then ZDOTDIR=$CATE_ZDOTDIR; unset CATE_ZDOTDIR; else unset ZDOTDIR; fi\n\
                         if [[ -r ${{ZDOTDIR-$HOME}}/.zshenv ]]; then source ${{ZDOTDIR-$HOME}}/.zshenv; fi\n\
                         typeset -ga _cate_first; _cate_first=({bins})\n\
                         _cate_path() {{ path=($_cate_first ${{path:|_cate_first}}) }}\n\
                         _cate_path\n\
                         if [[ -o interactive ]]; then typeset -ga precmd_functions; precmd_functions+=(_cate_path); fi\n"
                    )
                    .as_bytes(),
                )?;
                environment.insert("ZDOTDIR".into(), folder.into());
            }
            "bash" => {
                let profile = if login {
                    "if [ -r /etc/profile ]; then . /etc/profile; fi\n\
                     if [ -r \"$HOME/.bash_profile\" ]; then . \"$HOME/.bash_profile\"\n\
                     elif [ -r \"$HOME/.bash_login\" ]; then . \"$HOME/.bash_login\"\n\
                     elif [ -r \"$HOME/.profile\" ]; then . \"$HOME/.profile\"; fi\n"
                } else {
                    "if [ -r \"$HOME/.bashrc\" ]; then . \"$HOME/.bashrc\"; fi\n"
                };
                let file = self.directory.join("bashrc");
                replace(
                    &self.directory,
                    "bashrc",
                    format!("{profile}PATH={bins}:\"$PATH\"\n").as_bytes(),
                )?;
                // A login shell reads no rcfile, so the file reads the profile.
                args.retain(|arg| arg != "-l" && arg != "--login");
                args.splice(0..0, ["--rcfile".into(), file.into()]);
            }
            "fish" => {
                let bins = first
                    .iter()
                    .map(|bin| format!("'{}'", bin.replace('\\', "\\\\").replace('\'', "\\'")));
                let bins = bins.collect::<Vec<_>>().join(" ");
                args.splice(
                    0..0,
                    [
                        "--init-command".into(),
                        format!("set -gx PATH {bins} $PATH").into(),
                    ],
                );
            }
            "sh" | "dash" | "ksh" => {
                if let Some(own) = environment.get(OsStr::new("ENV")).cloned() {
                    environment.insert("CATE_ENV".into(), own);
                }
                let file = self.directory.join("shrc");
                replace(
                    &self.directory,
                    "shrc",
                    format!(
                        "if [ -n \"${{CATE_ENV-}}\" ]; then ENV=$CATE_ENV; unset CATE_ENV; \
                         if [ -r \"$ENV\" ]; then . \"$ENV\"; fi; else unset ENV; fi\n\
                         PATH={bins}:\"$PATH\"; export PATH\n"
                    )
                    .as_bytes(),
                )?;
                environment.insert("ENV".into(), file.into());
            }
            _ => {}
        }
        Ok(())
    }
}

/// `value` as one word of a POSIX shell.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn private_directory(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::other("a launcher folder is not a folder"));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// Write `name` whole or not at all, readable by this user alone.
fn replace(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temporary = directory.join(format!(".{name}.new"));
    let _ = fs::remove_file(&temporary);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&temporary)?;
    file.write_all(bytes)?;
    fs::rename(temporary, directory.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn program(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_shells_startup_files_leave_cate_first_on_path() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root();
        let cli = root.join("install/cate");
        program(&cli, "#!/bin/sh\necho \"$CATE_SOCKET $CATE_TOKEN $*\"\n");
        program(&root.join("foreign/cate"), "#!/bin/sh\necho foreign\n");
        program(&root.join("foreign/pi"), "#!/bin/sh\necho foreign\n");
        program(&root.join("agents/pi"), "#!/bin/sh\necho followed\n");
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        // Every startup file puts the other `cate` in front.
        for file in [
            ".zshenv",
            ".zshrc",
            ".zprofile",
            ".bashrc",
            ".profile",
            "own-env",
        ] {
            let foreign = root.join("foreign");
            fs::write(
                home.join(file),
                format!("PATH={}:$PATH; export PATH\n", foreign.display()),
            )
            .unwrap();
        }
        let shells = [
            ("/bin/zsh", vec!["-i"]),
            ("/bin/zsh", vec!["-l", "-i"]),
            ("/bin/bash", vec!["-i"]),
            ("/bin/bash", vec!["-l", "-i"]),
            ("/bin/dash", vec!["-i"]),
            ("/usr/bin/fish", vec!["-i"]),
            ("/opt/homebrew/bin/fish", vec!["-i"]),
        ];
        for (shell, args) in shells {
            let shell = Path::new(shell);
            if !shell.exists() {
                continue;
            }
            let launcher = Launcher::write(
                root,
                "panel-1",
                Some(&cli),
                OsStr::new("/a socket's/path"),
                "token",
                &[root.join("agents")],
            )
            .unwrap();
            let mut args: Vec<OsString> = args.into_iter().map(Into::into).collect();
            let mut environment: BTreeMap<OsString, OsString> = BTreeMap::from([
                ("HOME".into(), home.clone().into()),
                ("ENV".into(), home.join("own-env").into()),
                (
                    "PATH".into(),
                    format!("{}:/usr/bin:/bin", root.join("foreign").display()).into(),
                ),
            ]);
            launcher
                .put_on_path(Some(shell), &mut args, &mut environment)
                .unwrap();
            let mut child = Command::new(shell)
                .args(&args)
                .env_clear()
                .envs(&environment)
                .current_dir(&home)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"cate panel list\npi\nexit\n")
                .unwrap();
            let said = child.wait_with_output().unwrap();
            let said = String::from_utf8_lossy(&said.stdout);
            assert!(
                said.contains("/a socket's/path token panel list") && said.contains("followed"),
                "{shell:?} {args:?}: {said}"
            );
        }
    }

    #[test]
    fn a_launcher_is_private_and_goes_with_its_terminal_unless_a_newer_one_owns_it() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root();
        let write = |token| {
            Launcher::write(
                root,
                "panel",
                Some(Path::new("/bin/true")),
                OsStr::new("s"),
                token,
                &[],
            )
            .unwrap()
        };
        let older = write("older");
        let newer = write("newer");
        let file = root.join("cli/panel/cate");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o700);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        drop(older);
        assert!(fs::read_to_string(&file).unwrap().contains("newer"));
        drop(newer);
        assert!(!file.parent().unwrap().exists());
        for name in ["", ".", "..", "a/b"] {
            assert!(Launcher::write(root, name, None, OsStr::new("s"), "t", &[]).is_err());
        }
    }
}
