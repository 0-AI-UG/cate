//! Names of the programs shells run in the foreground of their PTYs, for
//! terminal titles and close confirmation. The kernel reports the foreground
//! process group cheaply; its leader's name is read once per group off the
//! process worker (`/proc` on Linux, the system in process on macOS), so a
//! catalog never waits on it and shows the program unnamed until the name arrives.

use super::TrustedProcessId;
use cate_protocol::terminal_rpc::{ForegroundProgram, MAX_PROGRAM_NAME_BYTES};
use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct ForegroundNames {
    by_process: BTreeMap<TrustedProcessId, Lookup>,
}

struct Lookup {
    group: u32,
    name: Arc<OnceLock<Option<String>>>,
}

impl Lookup {
    fn start(group: u32, resolve: fn(u32) -> Option<String>) -> Self {
        let name = Arc::new(OnceLock::new());
        let slot = Arc::clone(&name);
        let spawned = thread::Builder::new()
            .name("cate-terminal-program".into())
            .spawn(move || {
                let _ = slot.set(resolve(group));
            });
        if spawned.is_err() {
            let _ = name.set(None);
        }
        Self { group, name }
    }
}

impl ForegroundNames {
    /// The program leading `group` in the foreground of process `id`'s PTY.
    pub(super) fn program(&mut self, id: TrustedProcessId, group: u32) -> ForegroundProgram {
        self.program_with(id, group, started_name)
    }

    fn program_with(
        &mut self,
        id: TrustedProcessId,
        group: u32,
        resolve: fn(u32) -> Option<String>,
    ) -> ForegroundProgram {
        let lookup = self
            .by_process
            .entry(id)
            .or_insert_with(|| Lookup::start(group, resolve));
        if lookup.group != group {
            *lookup = Lookup::start(group, resolve);
        }
        ForegroundProgram {
            name: lookup.name.get().cloned().flatten(),
        }
    }

    /// As `program`, but `None` until the name has been read.
    pub(super) fn read_program(
        &mut self,
        id: TrustedProcessId,
        group: u32,
    ) -> Option<ForegroundProgram> {
        let program = self.program(id, group);
        self.by_process.get(&id)?.name.get()?;
        Some(program)
    }

    /// Forgets processes no longer at a prompt-less foreground.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&TrustedProcessId) -> bool) {
        self.by_process.retain(|id, _| keep(id));
    }
}

/// The name of a program that may just start: until its `exec` it is a fork of
/// the shell and has the shell's name, so a shell's name is read again for a
/// moment. A script keeps it.
fn started_name(pid: u32) -> Option<String> {
    let mut name = program_name(pid)?;
    for _ in 0..10 {
        if !SHELLS.contains(&name.as_str()) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
        name = program_name(pid)?;
    }
    Some(name)
}

/// The executable name of process `pid`, as `ps -o comm=` names it.
pub(in crate::workspace::trust) fn program_name(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    let raw = linux_name(pid)?;
    #[cfg(not(target_os = "linux"))]
    let raw = macos_name(pid)?;
    clean_name(&raw)
}

/// What the program was started as, which is what `ps` shows. A process of
/// another user keeps that to itself: only `ps`, which may read it, is asked.
#[cfg(not(target_os = "linux"))]
fn macos_name(pid: u32) -> Option<String> {
    let found = inspect(pid, true);
    if let Some(started_as) = (found.as_ref()).and_then(|(_, arguments)| arguments.first()) {
        return Some(started_as.clone());
    }
    let output = std::process::Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Electron's `SHELLS`: a shell of one of these names at its prompt is no
/// program.
const SHELLS: [&str; 7] = ["zsh", "bash", "fish", "sh", "tcsh", "ksh", "dash"];

/// How long an answer about a prompt is shown again before it is read anew.
const PROMPT_KEPT: Duration = Duration::from_millis(250);

/// A terminal's last [`at_prompt`] answer: titles, the catalog and keep awake
/// ask far more often than a shell changes.
#[derive(Default)]
pub(super) struct Prompt(Cell<Option<(u32, Instant, bool)>>);

impl Prompt {
    pub(super) fn holds(&self, group: u32, shell: u32) -> bool {
        match self.0.get() {
            Some((seen, read, answer)) if seen == group && read.elapsed() < PROMPT_KEPT => answer,
            _ => {
                let answer = at_prompt(group, shell);
                self.0.set(Some((group, Instant::now(), answer)));
                answer
            }
        }
    }

    /// The next answer is read anew: for a decision that would end work.
    pub(super) fn forget(&self) {
        self.0.set(None);
    }
}

/// Whether `pid`, which leads the foreground of a terminal that started
/// `shell`, is a shell that waits for a person. A shell started inside that
/// one does not while it has a script or command to run, or is a fork of it
/// (a subshell). A process that cannot be read is not at a prompt: this
/// decides what may end without asking.
///
/// Read at once, unlike titles: after `exec` the same process is a program.
pub(super) fn at_prompt(pid: u32, shell: u32) -> bool {
    let nested = pid != shell;
    let Some((name, arguments)) = inspect(pid, nested) else {
        return false;
    };
    let name = name.strip_prefix('-').unwrap_or(&name).to_ascii_lowercase();
    SHELLS.contains(&name.as_str())
        && (!nested
            || arguments
                .iter()
                .skip(1)
                .all(|argument| argument.starts_with('-'))
                && inspect(shell, true).is_none_or(|(_, own)| own != arguments))
}

/// `comm`, except where a runtime such as Node labels its main thread there:
/// then, as Electron, the launcher's `argv[0]` names the program.
#[cfg(target_os = "linux")]
fn linux_name(pid: u32) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    if name.trim() != "MainThread" {
        return Some(name);
    }
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let first = cmdline.split(|byte| *byte == 0).next().unwrap_or_default();
    let launcher = std::path::Path::new(std::str::from_utf8(first).unwrap_or_default()).file_name();
    Some(launcher.map_or(name, |launcher| launcher.to_string_lossy().into_owned()))
}

/// The name of `pid`, and its arguments when asked for.
#[cfg(target_os = "linux")]
fn inspect(pid: u32, arguments: bool) -> Option<(String, Vec<String>)> {
    let name = linux_name(pid)?;
    let arguments = if arguments {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .ok()?
            .split(|byte| *byte == 0)
            .filter(|argument| !argument.is_empty())
            .map(|argument| String::from_utf8_lossy(argument).into_owned())
            .collect()
    } else {
        Vec::new()
    };
    Some((name.trim().to_owned(), arguments))
}

/// The name of `pid`, and its arguments when asked for.
#[cfg(target_os = "macos")]
fn inspect(pid: u32, arguments: bool) -> Option<(String, Vec<String>)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    let kind = if arguments {
        ProcessRefreshKind::new().with_cmd(UpdateKind::Always)
    } else {
        ProcessRefreshKind::new()
    };
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), kind);
    let process = system.process(pid)?;
    let arguments = process
        .cmd()
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    Some((process.name().to_string_lossy().into_owned(), arguments))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn inspect(_: u32, _: bool) -> Option<(String, Vec<String>)> {
    None
}

/// The basename of a `comm` (a full path on macOS), without a login shell's
/// leading dash, bounded for the wire.
fn clean_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let base = raw.rsplit('/').next().unwrap_or(raw);
    let base = base.strip_prefix('-').unwrap_or(base);
    let mut name = String::new();
    for ch in base.chars().filter(|ch| !ch.is_control()) {
        if name.len() + ch.len_utf8() > MAX_PROGRAM_NAME_BYTES {
            break;
        }
        name.push(ch);
    }
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn comm_names_are_basenames_without_login_dashes_or_controls() {
        assert_eq!(clean_name("/usr/bin/vim\n").as_deref(), Some("vim"));
        assert_eq!(clean_name("-zsh").as_deref(), Some("zsh"));
        assert_eq!(clean_name("np\u{7}m").as_deref(), Some("npm"));
        assert_eq!(clean_name("  \n"), None);
        let long = clean_name(&"é".repeat(MAX_PROGRAM_NAME_BYTES)).unwrap();
        assert_eq!(long.len(), MAX_PROGRAM_NAME_BYTES);
    }

    #[test]
    fn legacy_process_names_keep_spaces_and_parentheses_from_the_separate_name_lookup() {
        for (raw, expected) in [
            ("  /sbin/launchd\n", "launchd"),
            ("zsh\n", "zsh"),
            ("  npm run dev\n", "npm run dev"),
            ("  Web Content (1)\n", "Web Content (1)"),
            ("  claude-code\n", "claude-code"),
            ("abcdefghijklmno\n", "abcdefghijklmno"),
        ] {
            assert_eq!(clean_name(raw).as_deref(), Some(expected));
        }
    }

    #[test]
    fn the_running_test_process_has_a_name() {
        let name = program_name(std::process::id()).unwrap();
        assert!(!name.is_empty() && !name.contains('/'), "{name}");
    }

    #[test]
    fn a_program_is_named_and_placed_as_it_was_started() {
        use std::os::unix::process::CommandExt;
        let fixture = cate_test_support::TestRun::new().unwrap();
        let folder = fixture.root().canonicalize().unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg0("/somewhere/agent-title")
            .arg("30")
            .current_dir(&folder)
            .spawn()
            .unwrap();
        let name = program_name(child.id());
        let directory = super::super::links::working_directory(child.id());
        let _ = child.kill();
        let _ = child.wait();
        #[cfg(target_os = "macos")]
        assert_eq!(name.as_deref(), Some("agent-title"));
        #[cfg(target_os = "linux")]
        assert_eq!(name.as_deref(), Some("sleep"));
        assert_eq!(directory, Some(folder));
    }

    #[test]
    fn a_shell_waits_at_its_prompt_until_a_program_replaces_it_or_it_runs_a_script() {
        use std::{
            os::unix::process::CommandExt,
            process::{Child, Command, Stdio},
        };
        struct Running(Child);
        impl Drop for Running {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let start = |command: &mut Command| {
            Running(
                command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        };
        let until = |read: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !read() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
        };

        // Waiting for input: the terminal's shell, also as a login shell, and
        // one started inside it.
        let shell = start(&mut Command::new("/bin/sh"));
        let login = start(Command::new("/bin/bash").arg0("-bash"));
        until(&|| at_prompt(shell.0.id(), shell.0.id()) && at_prompt(login.0.id(), login.0.id()));
        until(&|| at_prompt(shell.0.id(), login.0.id()) && at_prompt(login.0.id(), shell.0.id()));
        // A process with the shell's own command line is a fork of it.
        let fork = start(&mut Command::new("/bin/sh"));
        until(&|| program_name(fork.0.id()).is_some());
        // The name can be there a moment before the command line.
        until(&|| !at_prompt(fork.0.id(), shell.0.id()));

        // What `exec sleep` leaves in the shell's place.
        let replaced = start(Command::new("/bin/sh").args(["-c", "exec /bin/sleep 30"]));
        until(&|| program_name(replaced.0.id()).as_deref() == Some("sleep"));
        assert!(!at_prompt(replaced.0.id(), replaced.0.id()));
        assert!(!at_prompt(replaced.0.id(), shell.0.id()));

        // A script is work of the shell it was started in.
        let script = start(Command::new("/bin/sh").args(["-c", "/bin/sleep 30; :"]));
        assert!(!at_prompt(script.0.id(), shell.0.id()));
        // No such process.
        assert!(!at_prompt(u32::MAX - 1, u32::MAX - 1));
    }

    #[test]
    fn a_program_is_named_after_it_replaced_the_fork_of_its_shell() {
        let script = "i=0; while [ $i -lt 30000 ]; do i=$((i+1)); done; exec /bin/sleep 30";
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .spawn()
            .unwrap();
        let name = started_name(child.id());
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(name.as_deref(), Some("sleep"));
    }

    #[test]
    fn a_group_is_named_once_and_a_new_group_starts_unnamed() {
        fn named(group: u32) -> Option<String> {
            Some(format!("program-{group}"))
        }
        let mut names = ForegroundNames::default();
        let id = TrustedProcessId(1);
        let deadline = Instant::now() + Duration::from_secs(5);
        let wait = |names: &mut ForegroundNames, group| loop {
            let program = names.program_with(id, group, named);
            if program.name.is_some() || Instant::now() > deadline {
                return program.name;
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(wait(&mut names, 40).as_deref(), Some("program-40"));
        assert_eq!(wait(&mut names, 41).as_deref(), Some("program-41"));
        names.retain(|_| false);
        assert!(names.by_process.is_empty());
    }
}
