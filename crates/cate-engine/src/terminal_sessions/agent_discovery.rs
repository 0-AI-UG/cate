//! Installed provider CLIs found on the terminal shell's PATH. Used when the host
//! supplies no explicit catalog, so a new terminal can start any agent the user
//! could start by typing its command.

use super::AgentLaunchProfile;
use cate_model::AgentProvider;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Bounds the PATH walk; longer PATH values are truncated, not rejected.
const MAX_PATH_ENTRIES: usize = 64;

#[derive(Default)]
pub(crate) struct Discovery {
    pub found: BTreeMap<AgentProvider, AgentLaunchProfile>,
}

impl Discovery {
    /// Re-resolve every provider against the shell environment. Without a
    /// shell nothing is launchable, so nothing is found.
    pub fn refresh(&mut self, environment: Option<&BTreeMap<String, String>>) {
        self.found = environment.map(discover).unwrap_or_default();
    }
}

pub(super) fn executable(path: &Path) -> bool {
    crate::terminal_shell::absolute(path)
        && std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
        && rustix::fs::accessat(
            rustix::fs::CWD,
            path,
            rustix::fs::Access::EXEC_OK,
            rustix::fs::AtFlags::EACCESS,
        )
        .is_ok()
}

/// The first executable called `name` on the environment's PATH.
pub(crate) fn find(environment: &BTreeMap<String, String>, name: &str) -> Option<PathBuf> {
    environment
        .get("PATH")?
        .split(':')
        .map(Path::new)
        .filter(|dir| crate::terminal_shell::absolute(dir))
        .take(MAX_PATH_ENTRIES)
        .map(|dir| dir.join(name))
        .find(|candidate| executable(candidate))
}

pub(crate) fn discover(
    environment: &BTreeMap<String, String>,
) -> BTreeMap<AgentProvider, AgentLaunchProfile> {
    AgentProvider::ALL
        .into_iter()
        .filter_map(|provider| {
            let name = provider.definition().executable;
            let found = find(environment, name)?;
            Some((
                provider,
                AgentLaunchProfile {
                    executable: found,
                    environment: environment.clone(),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, mode: u32) {
        std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn finds_first_executable_provider_on_shell_path() {
        let root = cate_test_support::TestRun::new().unwrap();
        let first = root.root().join("first");
        let second = root.root().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        script(&first.join("codex"), 0o755);
        script(&second.join("codex"), 0o755);
        // Not executable: skipped, the later directory wins.
        script(&first.join("claude"), 0o644);
        script(&second.join("claude"), 0o755);
        // A directory with the provider's name is not a CLI.
        std::fs::create_dir(first.join("pi")).unwrap();
        let environment = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!("relative:{}:{}", first.display(), second.display()),
            ),
            ("HOME".to_owned(), root.root().display().to_string()),
        ]);

        let mut discovery = Discovery::default();
        discovery.refresh(Some(&environment));

        assert_eq!(
            discovery.found.keys().copied().collect::<Vec<_>>(),
            [AgentProvider::ClaudeCode, AgentProvider::Codex]
        );
        let codex = &discovery.found[&AgentProvider::Codex];
        assert_eq!(codex.executable, first.join("codex"));
        assert_eq!(codex.environment, environment);
        assert_eq!(
            discovery.found[&AgentProvider::ClaudeCode].executable,
            second.join("claude")
        );

        discovery.refresh(None);
        assert!(discovery.found.is_empty());
    }
}
