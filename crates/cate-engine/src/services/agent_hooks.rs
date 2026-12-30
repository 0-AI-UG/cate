//! Cate's own code inside the agent CLIs. It lies in the workspace's data,
//! never in a project, and a terminal's environment brings each CLI to it: a
//! variable the CLI reads, or a launcher under the CLI's own name first on the
//! PATH. There it reports to [`endpoint`] and waits for what Cate wants of the
//! agent ([`links`]).

#[path = "agent_hooks/endpoint.rs"]
pub(crate) mod endpoint;
#[path = "agent_hooks/leftover.rs"]
mod leftover;
#[path = "agent_hooks/links.rs"]
pub(crate) mod links;

use cate_model::AgentProvider;
pub(crate) use leftover::clean as clean_checkout;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// Where Cate's code is, below a workspace's private data. A running CLI reads
/// its files there, so they stay.
const DIRECTORY: &str = "agents/hooks";

const ENDPOINT: &str = "CATE_HOOK_ENDPOINT";
const TOKEN: &str = "CATE_HOOK_TOKEN";
const TERMINAL: &str = "CATE_TERMINAL_ID";
/// The `cate` that runs what a launcher starts.
const CLI: &str = "CATE_HOOK_CLI";
const OPENCODE_CONFIG: &str = "OPENCODE_CONFIG_CONTENT";
const OPENCODE_PLUGIN: &str = "cate-hook-opencode/cate-hook.js";

/// PATH of a terminal that was given none.
const SYSTEM_PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

type Environment = BTreeMap<OsString, OsString>;

/// What brings a CLI to its folder.
enum Via {
    Launcher,
    /// A list of folders.
    Folders(&'static str),
    /// OpenCode's configuration, which it reads beside the person's files.
    OpenCodeConfig,
}

struct Code {
    folder: &'static str,
    via: Via,
    files: &'static [(&'static str, &'static str)],
}

const fn code(provider: AgentProvider) -> Code {
    match provider {
        AgentProvider::ClaudeCode => Code {
            folder: "cate-hook-claude",
            via: Via::Folders("CLAUDE_CODE_PLUGIN_DIRS"),
            files: &[
                (
                    ".claude-plugin/plugin.json",
                    "{\n  \"name\": \"cate\",\n  \"version\": \"1.0.0\",\n  \"description\": \"Connects Claude Code to Cate.\"\n}\n",
                ),
                (
                    "hooks/hooks.json",
                    "{\n  \"modules\": [\n    \"./register.ts\"\n  ]\n}\n",
                ),
                ("hooks/register.ts", include_str!("agent_hooks/claude.ts")),
            ],
        },
        AgentProvider::Codex => Code {
            folder: "cate-hook-codex",
            via: Via::Launcher,
            files: &[("codex", include_str!("agent_hooks/codex.sh"))],
        },
        AgentProvider::OpenCode => Code {
            folder: "cate-hook-opencode",
            via: Via::OpenCodeConfig,
            files: &[("cate-hook.js", include_str!("agent_hooks/opencode.js"))],
        },
        AgentProvider::Pi => Code {
            folder: "cate-hook-pi",
            via: Via::Launcher,
            files: &[
                ("pi", include_str!("agent_hooks/pi.sh")),
                ("cate-hook.ts", include_str!("agent_hooks/pi.ts")),
            ],
        },
    }
}

/// The agent's own folder in a checkout: it is in use there.
pub(crate) const fn folder(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::ClaudeCode => ".claude",
        AgentProvider::Codex => ".codex",
        AgentProvider::OpenCode => ".opencode",
        AgentProvider::Pi => ".pi",
    }
}

/// What a terminal's environment brings to Cate's code.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Reach {
    pub agents: BTreeSet<AgentProvider>,
    /// The folders of the launchers, which stay first on the PATH.
    pub launchers: Vec<PathBuf>,
}

pub(crate) struct AgentHooks {
    directory: PathBuf,
    key: [u8; 32],
    /// Where the endpoint listens, once a terminal needed it.
    url: Mutex<Option<String>>,
    pub links: links::Links,
}

impl AgentHooks {
    pub(crate) fn new(data: &Path) -> io::Result<Self> {
        let mut key = [0; 32];
        cate_foundation::fill_random(&mut key)?;
        Ok(Self {
            directory: data.join(DIRECTORY),
            key,
            url: Mutex::new(None),
            links: links::Links::default(),
        })
    }

    fn url(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.url.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The token a terminal's posts must carry. A process can report for its
    /// own terminal alone.
    fn token(&self, terminal: u64) -> String {
        cate_foundation::hmac_sha256(&self.key, terminal.to_string().as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn accepts(&self, terminal: u64, token: &str) -> bool {
        let mut tag = [0; 32];
        if token.len() != 64 || !token.is_ascii() {
            return false;
        }
        for (byte, digits) in tag.iter_mut().zip(token.as_bytes().as_chunks::<2>().0) {
            let Some(read) = std::str::from_utf8(digits)
                .ok()
                .and_then(|digits| u8::from_str_radix(digits, 16).ok())
            else {
                return false;
            };
            *byte = read;
        }
        cate_foundation::verify_hmac_sha256(&self.key, terminal.to_string().as_bytes(), &tag)
    }

    /// Writes what changed only: a running CLI loads a file anew when it is
    /// written.
    fn write_files(&self) -> io::Result<()> {
        for provider in AgentProvider::ALL {
            let Code { folder, via, files } = code(provider);
            for (name, text) in files {
                let file = self.directory.join(folder).join(name);
                if fs::read(&file).ok().as_deref() != Some(text.as_bytes()) {
                    fs::create_dir_all(file.parent().expect("a file in its folder"))?;
                    let next = file.with_extension("next");
                    fs::write(&next, text)?;
                    fs::rename(next, &file)?;
                }
                if matches!(via, Via::Launcher) {
                    fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
                }
            }
        }
        Ok(())
    }

    /// The environment of a terminal, with what brings the agents that are
    /// `on` to Cate's code. Without the endpoint it reaches none.
    pub(crate) fn plant(
        &self,
        terminal: u64,
        cli: Option<&Path>,
        on: impl Fn(AgentProvider) -> bool,
        environment: &mut Environment,
    ) -> Reach {
        without_inherited(environment);
        let mut reach = Reach::default();
        let Some(url) = self.url().clone() else {
            return reach;
        };
        environment.insert(ENDPOINT.into(), url.into());
        environment.insert(TOKEN.into(), self.token(terminal).into());
        environment.insert(TERMINAL.into(), terminal.to_string().into());
        if let Some(cli) = cli {
            environment.insert(CLI.into(), cli.into());
        }
        for provider in AgentProvider::ALL.into_iter().filter(|agent| on(*agent)) {
            let Code { folder, via, .. } = code(provider);
            let folder = self.directory.join(folder);
            match via {
                // Codex's launcher runs a command of the CLI's.
                Via::Launcher if provider == AgentProvider::Codex && cli.is_none() => continue,
                Via::Launcher => reach.launchers.push(folder),
                Via::Folders(name) => {
                    let mut value = environment.remove(OsStr::new(name)).unwrap_or_default();
                    if !value.is_empty() {
                        value.push(":");
                    }
                    value.push(folder);
                    environment.insert(name.into(), value);
                }
                Via::OpenCodeConfig => {
                    let Some(value) = self.opencode_config(environment) else {
                        continue;
                    };
                    environment.insert(OPENCODE_CONFIG.into(), value.into());
                }
            }
            reach.agents.insert(provider);
        }
        reach
    }

    /// The person's configuration with Cate's plugin; none when it does not
    /// parse and so cannot be kept.
    fn opencode_config(&self, environment: &Environment) -> Option<String> {
        let mut config = match environment.get(OsStr::new(OPENCODE_CONFIG)) {
            Some(value) => opencode_config(value.to_str()?)?,
            None => serde_json::Map::new(),
        };
        let plugin = file_url(&self.directory.join(OPENCODE_PLUGIN));
        let plugins = config
            .entry("plugin")
            .or_insert_with(|| serde_json::json!([]));
        plugins.as_array_mut()?.push(plugin.into());
        serde_json::to_string(&config).ok()
    }

    /// The launcher that runs `provider`, when that is how Cate reaches it.
    pub(crate) fn launcher(&self, provider: AgentProvider) -> Option<PathBuf> {
        let Code { folder, via, files } = code(provider);
        matches!(via, Via::Launcher).then(|| self.directory.join(folder).join(files[0].0))
    }
}

fn file_url(path: &Path) -> String {
    let mut url = "file://".to_owned();
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                url.push(byte as char);
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// `folders` first on the environment's PATH.
pub(crate) fn put_first(folders: &[PathBuf], environment: &mut Environment) {
    if folders.is_empty() {
        return;
    }
    let mut path = OsString::new();
    for folder in folders {
        path.push(folder);
        path.push(":");
    }
    match environment.get(OsStr::new("PATH")) {
        Some(before) if !before.is_empty() => path.push(before),
        _ => path.push(SYSTEM_PATH),
    }
    environment.insert("PATH".into(), path);
}

/// The configuration without Cate's plugin.
fn opencode_config(value: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let mut config = match value {
        "" => serde_json::Map::new(),
        value => serde_json::from_str::<serde_json::Map<_, _>>(value).ok()?,
    };
    match config.get_mut("plugin") {
        Some(serde_json::Value::Array(plugins)) => {
            let own = format!("/{OPENCODE_PLUGIN}");
            plugins.retain(|plugin| !plugin.as_str().is_some_and(|one| one.ends_with(&own)));
            if plugins.is_empty() {
                config.remove("plugin");
            }
        }
        Some(_) => {
            config.remove("plugin");
        }
        None => {}
    }
    Some(config)
}

/// Takes out what a terminal of Cate's gave this process: an app started in one
/// inherits it, and it is never valid for a child of its own.
pub(crate) fn without_inherited(environment: &mut Environment) {
    for name in [ENDPOINT, TOKEN, TERMINAL, CLI] {
        environment.remove(OsStr::new(name));
    }
    let mut strip = |name: &str, folder: &str| {
        let Some(value) = environment.get(OsStr::new(name)).and_then(|v| v.to_str()) else {
            return;
        };
        let own = |one: &&str| Path::new(one).file_name() != Some(OsStr::new(folder));
        if !value.contains(folder) {
            return;
        }
        let left = value.split(':').filter(own).collect::<Vec<_>>().join(":");
        if left.is_empty() {
            environment.remove(OsStr::new(name));
        } else {
            environment.insert(name.into(), left.into());
        }
    };
    let mut config = false;
    for provider in AgentProvider::ALL {
        let Code { folder, via, .. } = code(provider);
        match via {
            Via::Launcher => strip("PATH", folder),
            Via::Folders(name) => strip(name, folder),
            Via::OpenCodeConfig => config = true,
        }
    }
    let name = OsStr::new(OPENCODE_CONFIG);
    if config
        && let Some(value) = environment.get(name).and_then(|value| value.to_str())
        && value.contains(OPENCODE_PLUGIN)
        && let Some(left) = opencode_config(value)
    {
        if left.is_empty() {
            environment.remove(name);
        } else if let Ok(left) = serde_json::to_string(&left) {
            environment.insert(name.into(), left.into());
        }
    }
}

#[cfg(test)]
#[path = "agent_hooks/tests.rs"]
mod tests;
