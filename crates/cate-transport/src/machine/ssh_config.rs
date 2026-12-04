use super::{MachineTarget, SshTarget, ssh_input::words, valid_host};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    num::NonZeroU16,
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 128;
const MAX_DEPTH: usize = 8;
const MAX_CONFIG_BYTES: u64 = 256 * 1024;

/// A concrete SSH alias and optional display hints from its config stanza.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConfigHost {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<NonZeroU16>,
}

impl SshConfigHost {
    /// Delegate resolution of the alias and all its options to system SSH.
    pub fn target(&self) -> MachineTarget {
        MachineTarget::Ssh(SshTarget {
            destination: self.alias.clone(),
            port: None,
            identity_file: None,
            jump: None,
        })
    }
}

/// List concrete aliases in the injected home directory's SSH config.
/// This reads configuration files without evaluating SSH directives.
pub fn list_ssh_hosts(home: &Path) -> io::Result<Vec<SshConfigHost>> {
    if !home.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SSH home must be absolute",
        ));
    }
    let mut discovery = Discovery {
        home,
        seen: BTreeSet::new(),
        aliases: BTreeSet::new(),
        hosts: Vec::new(),
        files_left: MAX_FILES,
    };
    discovery.read(&home.join(".ssh/config"), 0)?;
    Ok(discovery.hosts)
}

struct Discovery<'a> {
    home: &'a Path,
    seen: BTreeSet<PathBuf>,
    aliases: BTreeSet<String>,
    hosts: Vec<SshConfigHost>,
    files_left: usize,
}

impl Discovery<'_> {
    fn read(&mut self, file: &Path, depth: usize) -> io::Result<()> {
        if depth > MAX_DEPTH || self.files_left == 0 {
            return Ok(());
        }
        self.files_left -= 1;
        let canonical = match file.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) if depth > 0 => return Ok(()),
            Err(error) => return Err(error),
        };
        if !self.seen.insert(canonical.clone()) {
            return Ok(());
        }
        let config = match read_config(&canonical) {
            Ok(text) => text,
            Err(_) if depth > 0 => return Ok(()),
            Err(error) => return Err(error),
        };
        let (hosts, includes) = parse(&config);
        self.hosts.extend(
            hosts
                .into_iter()
                .filter(|host| self.aliases.insert(host.alias.clone())),
        );
        for pattern in includes {
            if self.files_left == 0 {
                break;
            }
            let path = Path::new(&pattern);
            let path = if path.is_absolute() {
                path.to_owned()
            } else if let Ok(relative) = path.strip_prefix("~") {
                self.home.join(relative)
            } else {
                self.home.join(".ssh").join(path)
            };
            for include in include_paths(path, self.files_left) {
                self.read(&include, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn read_config(file: &Path) -> io::Result<String> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SSH config is not a regular file",
        ));
    }
    let mut text = String::new();
    fs::File::open(file)?
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SSH config is too large",
        ));
    }
    Ok(text)
}

fn parse(text: &str) -> (Vec<SshConfigHost>, Vec<String>) {
    let mut hosts = Vec::<SshConfigHost>::new();
    let mut indices = BTreeMap::new();
    let mut current = BTreeSet::new();
    let mut includes = Vec::new();
    let mut in_match = false;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        let Some(end) = line.find(|ch: char| ch.is_ascii_whitespace() || ch == '=') else {
            continue;
        };
        let (key, value) = line.split_at(end);
        let key = key.to_ascii_lowercase();
        let value = value.trim_start();
        let value = value.strip_prefix('=').unwrap_or(value);
        let Some(args) = words(value, true) else {
            continue;
        };
        match key.as_str() {
            "host" => {
                in_match = false;
                current.clear();
                for alias in args
                    .into_iter()
                    .filter(|alias| valid_host(alias) && !alias.contains('@'))
                {
                    let index = *indices.entry(alias.clone()).or_insert_with(|| {
                        let index = hosts.len();
                        hosts.push(SshConfigHost {
                            alias,
                            hostname: None,
                            user: None,
                            port: None,
                        });
                        index
                    });
                    current.insert(index);
                }
            }
            "match" => {
                in_match = true;
                current.clear();
            }
            "include" if !in_match => {
                includes.extend(args.into_iter().filter(|arg| !arg.is_empty()))
            }
            "hostname" | "user" | "port" => {
                if let Some(value) = args.first() {
                    for &index in &current {
                        let host = &mut hosts[index];
                        match key.as_str() {
                            "hostname" => {
                                host.hostname.get_or_insert_with(|| value.clone());
                            }
                            "user" => {
                                host.user.get_or_insert_with(|| value.clone());
                            }
                            "port" if host.port.is_none() => host.port = value.parse().ok(),
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (hosts, includes)
}

fn include_paths(path: PathBuf, limit: usize) -> Vec<PathBuf> {
    let Some((parent, name)) = path
        .parent()
        .zip(path.file_name().and_then(|name| name.to_str()))
    else {
        return vec![path];
    };
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let pattern: Vec<_> = name.chars().collect();
    let mut matches = BTreeSet::new();
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| pattern_matches(&pattern, name))
        {
            matches.insert(entry.path());
            if matches.len() > limit {
                matches.pop_last();
            }
        }
    }
    matches.into_iter().collect()
}

fn pattern_matches(pattern: &[char], name: &str) -> bool {
    let name: Vec<_> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut wildcard = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                wildcard = Some((p + 1, n));
                p += 1;
            }
            Some(ch) if *ch == '?' || *ch == name[n] => {
                p += 1;
                n += 1;
            }
            _ => {
                let Some((after, matched)) = wildcard.as_mut() else {
                    return false;
                };
                *matched += 1;
                (p, n) = (*after, *matched);
            }
        }
    }
    pattern[p..].iter().all(|ch| *ch == '*')
}

#[cfg(test)]
#[path = "ssh_config/phase2_legacy_config.rs"]
mod phase2_legacy_config;
