//! The account shell a desktop-started local runtime gives its terminals,
//! ported from the legacy `shellResolver` and `loginEnv`. The runtime never
//! reads ambient account state, so the desktop composition root resolves the
//! shell and home once from its own environment and passes them to `serve`
//! with the login environment dumper; the runtime then captures the login
//! shell's environment (PATH from `~/.zprofile`, nvm, pyenv...) for every
//! terminal and agent it starts.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

/// Shells the runtime supports, by executable name.
const SHELL_NAMES: [&str; 6] = ["bash", "zsh", "sh", "fish", "dash", "ksh"];

#[cfg(target_os = "macos")]
const FALLBACKS: &[&str] = &["/bin/zsh", "/bin/bash", "/bin/sh"];
#[cfg(not(target_os = "macos"))]
const FALLBACKS: &[&str] = &[
    "/bin/bash",
    "/usr/bin/bash",
    "/bin/sh",
    "/usr/bin/sh",
    "/bin/dash",
];

/// The `env` the login shell runs to print its environment (`env -0`).
const ENVIRONMENT_DUMPER: &str = "/usr/bin/env";

#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeShell {
    program: PathBuf,
    home: PathBuf,
    login_environment: Option<PathBuf>,
    /// The socket of the user's SSH agent. macOS sets it for the desktop
    /// session, so no shell startup file provides it.
    ssh_agent: Option<PathBuf>,
}

impl RuntimeShell {
    /// The desktop user's shell (`SHELL`, else the platform's) and home.
    /// Composition roots only: this reads the desktop's own environment.
    pub fn discover() -> Option<Self> {
        Self::resolve(
            std::env::var_os("SHELL"),
            std::env::var_os("HOME"),
            FALLBACKS,
            Path::new(ENVIRONMENT_DUMPER),
        )
        .map(Self::with_desktop_agent)
    }

    fn with_desktop_agent(self) -> Self {
        self.with_agent(std::env::var_os("SSH_AUTH_SOCK"))
    }

    fn with_agent(mut self, socket: Option<OsString>) -> Self {
        self.ssh_agent = socket
            .map(PathBuf::from)
            .filter(|socket| socket.is_absolute() && socket.to_str().is_some());
        self
    }

    /// Like `discover`, but prefers this device's default shell setting
    /// (legacy `defaultShellPath`) when it names a usable shell.
    pub fn discover_preferring(default_shell: Option<&Path>) -> Option<Self> {
        default_shell
            .filter(|shell| usable_shell(shell))
            .and_then(|shell| {
                Self::resolve(
                    Some(shell.as_os_str().to_owned()),
                    std::env::var_os("HOME"),
                    FALLBACKS,
                    Path::new(ENVIRONMENT_DUMPER),
                )
            })
            .map(Self::with_desktop_agent)
            .or_else(Self::discover)
    }

    fn resolve(
        preferred: Option<OsString>,
        home: Option<OsString>,
        fallbacks: &[&str],
        dumper: &Path,
    ) -> Option<Self> {
        let home = PathBuf::from(home?);
        if !home.is_absolute() || home.to_str().is_none() || !home.is_dir() {
            return None;
        }
        let program = preferred
            .map(PathBuf::from)
            .into_iter()
            .chain(fallbacks.iter().map(PathBuf::from))
            .find(|candidate| usable_shell(candidate))?;
        // The runtime has no fish capture adapter; such a shell keeps the
        // runtime's own environment.
        let login_environment = (program.file_name().and_then(|name| name.to_str())
            != Some("fish")
            && executable(dumper))
        .then(|| dumper.to_path_buf());
        Some(Self {
            program,
            home,
            login_environment,
            ssh_agent: None,
        })
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The runtime `serve` arguments that configure this shell.
    pub(crate) fn apply(&self, command: &mut Command) {
        command
            .arg("--shell")
            .arg(&self.program)
            .arg("--shell-home")
            .arg(&self.home);
        if let Some(dumper) = &self.login_environment {
            command.arg("--login-environment-program").arg(dumper);
        }
        if let Some(socket) = &self.ssh_agent {
            let mut agent = OsString::from("SSH_AUTH_SOCK=");
            agent.push(socket);
            command.arg("--shell-env").arg(agent);
        }
    }
}

fn usable_shell(candidate: &Path) -> bool {
    candidate.is_absolute()
        && candidate.to_str().is_some()
        && candidate
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| SHELL_NAMES.contains(&name))
        && executable(candidate)
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    struct Fixture {
        run: cate_test_support::TestRun,
        root: PathBuf,
    }

    impl Fixture {
        fn new(_name: &str) -> Self {
            let run = cate_test_support::TestRun::new().unwrap();
            let root = run.root().to_path_buf();
            fs::create_dir_all(root.join("home")).unwrap();
            fs::create_dir_all(root.join("bin")).unwrap();
            Self { run, root }
        }

        fn program(&self, name: &str, mode: u32) -> PathBuf {
            let path = self.root.join("bin").join(name);
            fs::write(&path, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            path
        }

        fn home(&self) -> Option<OsString> {
            let _ = &self.run;
            Some(self.root.join("home").into_os_string())
        }
    }

    fn args(shell: &RuntimeShell) -> Vec<String> {
        let mut command = Command::new("cate-engine");
        shell.apply(&mut command);
        command
            .get_args()
            .map(|arg| arg.to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn the_preferred_shell_and_home_configure_login_capture() {
        let fixture = Fixture::new("preferred");
        let zsh = fixture.program("zsh", 0o755);
        let env = fixture.program("env", 0o755);
        let shell =
            RuntimeShell::resolve(Some(zsh.clone().into()), fixture.home(), &[], &env).unwrap();
        let home = fixture.root.join("home");
        assert_eq!(
            args(&shell),
            [
                "--shell",
                zsh.to_str().unwrap(),
                "--shell-home",
                home.to_str().unwrap(),
                "--login-environment-program",
                env.to_str().unwrap(),
            ]
        );
    }

    #[test]
    fn the_shell_gets_the_desktop_sessions_ssh_agent() {
        let fixture = Fixture::new("agent");
        let sh = fixture.program("sh", 0o755);
        let env = fixture.program("env", 0o755);
        let shell = RuntimeShell::resolve(Some(sh.into()), fixture.home(), &[], &env).unwrap();
        let given = |socket: Option<&str>| args(&shell.clone().with_agent(socket.map(Into::into)));
        assert!(given(Some("/private/agent")).ends_with(&[
            "--shell-env".to_owned(),
            "SSH_AUTH_SOCK=/private/agent".to_owned()
        ]));
        for unusable in [None, Some(""), Some("relative")] {
            assert_eq!(given(unusable), args(&shell));
        }
    }

    #[test]
    fn unusable_preferred_shells_fall_back_in_order() {
        let fixture = Fixture::new("fallback");
        let env = fixture.program("env", 0o755);
        let bash = fixture.program("bash", 0o755);
        let not_executable = fixture.program("ksh", 0o644);
        let disallowed = fixture.program("python3", 0o755);
        let missing = fixture.root.join("bin/zsh");
        let fallbacks = [missing.to_str().unwrap(), bash.to_str().unwrap()];
        for preferred in [
            Some(not_executable.into_os_string()),
            Some(disallowed.into_os_string()),
            Some(OsString::from("zsh")),
            None,
        ] {
            let shell =
                RuntimeShell::resolve(preferred.clone(), fixture.home(), &fallbacks, &env).unwrap();
            assert_eq!(shell.program(), bash, "{preferred:?}");
        }
        assert!(RuntimeShell::resolve(None, fixture.home(), &[], &env).is_none());
    }

    #[test]
    #[ignore = "spawned only with a disposable account shell and home"]
    fn inspect_blank_preference_child() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let account_shell = PathBuf::from(std::env::var_os("SHELL").unwrap());
        assert!(account_shell.starts_with(home.parent().unwrap()));
        let shell = RuntimeShell::discover_preferring(Some(Path::new("   "))).unwrap();
        assert_eq!(shell.program(), account_shell);
        assert_eq!(shell.home, home);
        assert_eq!(
            args(&shell),
            [
                "--shell",
                account_shell.to_str().unwrap(),
                "--shell-home",
                home.to_str().unwrap(),
                "--login-environment-program",
                "/usr/bin/env",
            ]
        );
    }

    #[test]
    fn a_whitespace_device_preference_uses_the_injected_account_shell() {
        let fixture = Fixture::new("blank-preference");
        let account_shell = fixture.program("zsh", 0o700);
        let child = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("HOME", fixture.home().unwrap())
            .env("SHELL", account_shell)
            .args([
                "--ignored",
                "--exact",
                "runtime_shell::tests::inspect_blank_preference_child",
            ])
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed;"),
            "private account shell assertion failed: {}",
            String::from_utf8_lossy(&child.stdout)
        );
    }

    #[test]
    fn a_missing_home_or_dumper_and_fish_are_explicit() {
        let fixture = Fixture::new("limits");
        let env = fixture.program("env", 0o755);
        let sh = fixture.program("sh", 0o755);
        let fish = fixture.program("fish", 0o755);
        assert!(RuntimeShell::resolve(Some(sh.clone().into()), None, &[], &env).is_none());
        assert!(
            RuntimeShell::resolve(Some(sh.clone().into()), Some("relative".into()), &[], &env)
                .is_none()
        );
        let missing_dumper = fixture.root.join("bin/none");
        let shell =
            RuntimeShell::resolve(Some(sh.into()), fixture.home(), &[], &missing_dumper).unwrap();
        assert!(shell.login_environment.is_none());
        let shell = RuntimeShell::resolve(Some(fish.into()), fixture.home(), &[], &env).unwrap();
        assert!(shell.login_environment.is_none());
        assert!(!args(&shell).contains(&"--login-environment-program".to_owned()));
    }
}
