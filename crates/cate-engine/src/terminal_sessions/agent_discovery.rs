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

pub(super) struct Discovery {
    hook_bridge: Option<PathBuf>,
    pub found: BTreeMap<AgentProvider, AgentLaunchProfile>,
}

impl Discovery {
    pub fn new(hook_bridge: Option<PathBuf>) -> Self {
        Self {
            hook_bridge,
            found: BTreeMap::new(),
        }
    }

    pub fn hook_bridge(&self) -> Option<PathBuf> {
        self.hook_bridge.clone().filter(|bridge| executable(bridge))
    }

    /// Re-resolve every provider against the shell environment. Without a
    /// shell nothing is launchable, so nothing is found.
    pub fn refresh(&mut self, environment: Option<&BTreeMap<String, String>>) {
        self.found = environment
            .map(|environment| discover(environment, self.hook_bridge.as_deref()))
            .unwrap_or_default();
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
pub(super) fn find(environment: &BTreeMap<String, String>, name: &str) -> Option<PathBuf> {
    find_program(environment.get("PATH")?, name)
}

pub(crate) fn find_program(path: &str, name: &str) -> Option<PathBuf> {
    path.split(':')
        .map(Path::new)
        .filter(|dir| crate::terminal_shell::absolute(dir))
        .take(MAX_PATH_ENTRIES)
        .map(|dir| dir.join(name))
        .find(|candidate| executable(candidate))
}

fn discover(
    environment: &BTreeMap<String, String>,
    hook_bridge: Option<&Path>,
) -> BTreeMap<AgentProvider, AgentLaunchProfile> {
    let hook_bridge = hook_bridge.filter(|bridge| executable(bridge));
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
                    hook_bridge: hook_bridge.map(Path::to_path_buf),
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
        let bridge = root.root().join("cate");
        script(&bridge, 0o755);
        let environment = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!("relative:{}:{}", first.display(), second.display()),
            ),
            ("HOME".to_owned(), root.root().display().to_string()),
        ]);

        let mut discovery = Discovery::new(Some(bridge.clone()));
        discovery.refresh(Some(&environment));

        assert_eq!(
            discovery.found.keys().copied().collect::<Vec<_>>(),
            [AgentProvider::ClaudeCode, AgentProvider::Codex]
        );
        let codex = &discovery.found[&AgentProvider::Codex];
        assert_eq!(codex.executable, first.join("codex"));
        assert_eq!(codex.environment, environment);
        assert_eq!(codex.hook_bridge.as_deref(), Some(bridge.as_path()));
        assert_eq!(
            discovery.found[&AgentProvider::ClaudeCode].executable,
            second.join("claude")
        );

        // A missing bridge leaves hooks to the saved Auto/Off policy.
        let mut unbridged = Discovery::new(Some(root.root().join("missing-cate")));
        unbridged.refresh(Some(&environment));
        assert!(unbridged.found.values().all(|p| p.hook_bridge.is_none()));

        discovery.refresh(None);
        assert!(discovery.found.is_empty());
    }
}
