//! Names of the programs shells run in the foreground of their PTYs, for
//! terminal titles and close confirmation. The kernel reports the foreground
//! process group cheaply; its leader's name is read once per group off the
//! process worker (`/proc` on Linux, one `ps` elsewhere), so a catalog never
//! waits on it and shows the program unnamed until the name arrives.

use super::TrustedProcessId;
use cate_protocol::terminal_rpc::{ForegroundProgram, MAX_PROGRAM_NAME_BYTES};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
    thread,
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
        self.program_with(id, group, program_name)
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

/// The executable name of process `pid`, as `ps -o comm=` names it.
pub(super) fn program_name(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    let raw = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    #[cfg(not(target_os = "linux"))]
    let raw = {
        let output = std::process::Command::new("/bin/ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    clean_name(&raw)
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
