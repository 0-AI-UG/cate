use cate_foundation::{ConfinedFileWriter, FileContentVersion, FileReplacementState};
use cate_model::AgentProvider;
use serde_json::{Map, Value, json};
use std::{io, path::Path};
#[path = "agent_hook_dedicated.rs"]
mod dedicated;

const MAX_SETTINGS_BYTES: usize = 1024 * 1024;

struct HookSettings {
    path: &'static str,
    events: &'static [&'static str],
}

fn settings(provider: AgentProvider) -> io::Result<HookSettings> {
    let (path, events): (_, &[_]) = match provider {
        AgentProvider::ClaudeCode => (
            ".claude/settings.local.json",
            &[
                "SessionStart",
                "UserPromptSubmit",
                "PermissionRequest",
                "Notification",
                "PreToolUse",
                "PostToolUse",
                "PostToolUseFailure",
                "PermissionDenied",
                "Stop",
                "StopFailure",
                "Interrupt",
                "PreCompact",
                "PostCompact",
                "SessionEnd",
                "SubagentStart",
                "SubagentStop",
            ],
        ),
        AgentProvider::Codex => (
            ".codex/hooks.json",
            &[
                "SessionStart",
                "UserPromptSubmit",
                "PermissionRequest",
                "PreToolUse",
                "PostToolUse",
                "PreCompact",
                "PostCompact",
                "Stop",
                "Interrupt",
            ],
        ),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "workspace hooks are unavailable for this provider",
            ));
        }
    };
    Ok(HookSettings { path, events })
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

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid workspace hook settings",
    )
}

/// The main checkout of the linked Git worktree whose top folder is `folder`:
/// its `.git` file points at `.git/worktrees/<name>`, whose `commondir` leads
/// to the main checkout's `.git`. Codex reads the hooks there.
pub(crate) fn main_checkout(folder: &Path) -> Option<std::path::PathBuf> {
    let pointer = std::fs::read_to_string(folder.join(".git")).ok()?;
    let git = folder.join(pointer.lines().next()?.strip_prefix("gitdir:")?.trim());
    let common = std::fs::read_to_string(git.join("commondir")).ok()?;
    let common = git.join(common.trim()).canonicalize().ok()?;
    let main = (common.file_name()? == ".git").then(|| common.parent())??;
    Some(main.to_path_buf())
}

pub(crate) fn configure(
    root: &Path,
    provider: AgentProvider,
    bridge: Option<&Path>,
) -> io::Result<bool> {
    configure_in(root, None, provider, bridge)
}

pub(crate) fn configure_matching(
    root: &Path,
    identity: (u64, u64),
    provider: AgentProvider,
    bridge: Option<&Path>,
) -> io::Result<bool> {
    configure_in(root, Some(identity), provider, bridge)
}

fn configure_in(
    root: &Path,
    expected_identity: Option<(u64, u64)>,
    provider: AgentProvider,
    bridge: Option<&Path>,
) -> io::Result<bool> {
    let bridge = bridge.map(bridge_path).transpose()?;
    let writer = match expected_identity {
        Some(identity) => ConfinedFileWriter::open_matching(root, identity),
        None => ConfinedFileWriter::open(root),
    }?;
    let settings = if matches!(provider, AgentProvider::OpenCode | AgentProvider::Pi) {
        None
    } else {
        Some(settings(provider)?)
    };
    let changed = match &settings {
        None => dedicated::configure(&writer, provider, bridge)?,
        Some(settings) => configure_shared(&writer, settings, provider, bridge)?,
    };
    // Ours stays out of the project's Git status.
    if bridge.is_some() {
        exclude(
            root,
            settings.map_or_else(|| dedicated::path(provider), |settings| settings.path),
        );
    }
    Ok(changed)
}

fn configure_shared(
    writer: &ConfinedFileWriter,
    settings: &HookSettings,
    provider: AgentProvider,
    bridge: Option<&str>,
) -> io::Result<bool> {
    let marker = format!("CATE_HOOK_PROVIDER={} ", provider.as_str());
    let command = bridge.map(|path| shell_command(&marker, path));
    let path = Path::new(settings.path);
    let existing = read_settings(writer, path)?;
    if existing.is_none() && command.is_none() {
        return Ok(false);
    }
    let original: Map<String, Value> = match &existing {
        Some(bytes) => serde_json::from_slice(bytes).map_err(|_| invalid())?,
        None => Map::new(),
    };
    let mut document = original.clone();
    edit(
        &mut document,
        settings,
        provider,
        &marker,
        command.as_deref(),
    )?;
    if document == original {
        return Ok(false);
    }
    let bytes = json_bytes(&document)?;
    publish(writer, path, existing.as_deref(), &bytes)?;
    Ok(true)
}

/// Names `file` of the checkout `folder` in its repository's
/// `info/exclude`, which every linked worktree shares. Best effort.
fn exclude(folder: &Path, file: &str) {
    let Some(repository) = folder
        .ancestors()
        .find(|folder| folder.join(".git").exists())
    else {
        return;
    };
    let mut git = repository.join(".git");
    if git.is_file() {
        let Some(linked) = std::fs::read_to_string(&git).ok().and_then(|text| {
            Some(
                text.lines()
                    .next()?
                    .strip_prefix("gitdir:")?
                    .trim()
                    .to_owned(),
            )
        }) else {
            return;
        };
        git = repository.join(linked);
    }
    if let Ok(common) = std::fs::read_to_string(git.join("commondir")) {
        git = git.join(common.trim());
    }
    let Some(relative) = folder
        .strip_prefix(repository)
        .ok()
        .and_then(|relative| relative.join(file).to_str().map(str::to_owned))
    else {
        return;
    };
    let line = format!("/{relative}");
    let path = git.join("info/exclude");
    let mut text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(_) => return,
    };
    if text.lines().any(|existing| existing == line) {
        return;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    if std::fs::create_dir_all(git.join("info")).is_ok() {
        let _ = std::fs::write(path, text);
    }
}

fn bridge_path(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|p| !p.contains(['\0', '\n', '\r']))
        .filter(|_| crate::terminal_shell::absolute(path))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid hook bridge path"))
}

fn shell_command(marker: &str, path: &str) -> String {
    format!("{marker}'{}' agent-hook", path.replace('\'', "'\\''"))
}

fn read_settings(writer: &ConfinedFileWriter, path: &Path) -> io::Result<Option<Vec<u8>>> {
    match writer.read_unaliased(path, MAX_SETTINGS_BYTES) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn json_bytes(value: &impl serde::Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn publish(
    writer: &ConfinedFileWriter,
    path: &Path,
    existing: Option<&[u8]>,
    bytes: &[u8],
) -> io::Result<()> {
    if bytes.len() > MAX_SETTINGS_BYTES {
        return Err(invalid());
    }
    let replacement = FileContentVersion::of(bytes);
    let plan = if let Some(existing) = existing {
        writer.prepare(path, FileContentVersion::of(existing), replacement)?
    } else {
        writer.ensure_directories(path.parent().expect("provider settings has a parent"))?;
        writer.prepare_recreate(path, FileContentVersion::of(&[]), replacement)?
    };
    writer.stage(&plan, bytes)?;
    if !matches!(
        writer.publish(&plan)?,
        FileReplacementState::Published { .. }
    ) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "hook settings changed during publication",
        ));
    }
    writer.cleanup(&plan, true)
}

fn edit(
    document: &mut Map<String, Value>,
    settings: &HookSettings,
    provider: AgentProvider,
    marker: &str,
    command: Option<&str>,
) -> io::Result<()> {
    if command.is_none() && !document.contains_key("hooks") {
        return Ok(());
    }
    // An empty array names no hooks; legacy replaced it with the event map.
    if document
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        document.insert("hooks".into(), json!({}));
    }
    let hooks = document
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid)?;
    let owned = |entry: &Value| {
        entry["command"]
            .as_str()
            .is_some_and(|command| command.starts_with(marker) && command.ends_with("' agent-hook"))
    };
    for event in settings.events {
        if command.is_none() && !hooks.contains_key(*event) {
            continue;
        }
        let entries = hooks
            .entry(*event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(invalid)?;
        let before = entries.len();
        entries.retain_mut(|group| {
            let only_hooks = group.as_object().is_some_and(|group| group.len() == 1);
            let Some(commands) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let count = commands.len();
            commands.retain(|entry| !owned(entry));
            !(only_hooks && count > 0 && commands.is_empty())
        });
        if let Some(command) = command {
            let entry = match provider {
                AgentProvider::Codex => {
                    json!({"type":"command","command":command,"timeout":if *event == "Interrupt" { 3 } else { 60 }})
                }
                AgentProvider::ClaudeCode => json!({"type":"command","command":command}),
                AgentProvider::OpenCode | AgentProvider::Pi => {
                    unreachable!("extension provider")
                }
            };
            entries.push(json!({"hooks":[entry]}));
        } else if before > 0 && entries.is_empty() {
            hooks.remove(*event);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, symlink},
    };

    #[test]
    fn hooks_refuse_a_replaced_checkout_even_when_the_path_is_canonical() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap().join("checkout");
        fs::create_dir(&root).unwrap();
        let metadata = fs::symlink_metadata(&root).unwrap();
        let expected = (metadata.dev(), metadata.ino());
        let original = root.with_file_name("original-checkout");
        fs::rename(&root, &original).unwrap();
        fs::create_dir(&root).unwrap();
        assert_eq!(
            configure_matching(
                &root,
                expected,
                AgentProvider::Codex,
                Some(Path::new("/fixture/cate"))
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::PermissionDenied,
        );
        for directory in [root, original] {
            assert!(!directory.join(".codex").exists());
        }
    }

    #[test]
    fn shared_hooks_can_be_relocated_and_removed_without_overwriting_user_entries() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        for (provider, path, event, existing) in [
            (
                AgentProvider::Codex,
                ".codex/hooks.json",
                "Stop",
                json!({"hooks":{
                    "Stop":[{"hooks":[{"type":"command","command":"local task"}]}],
                    "Other":[{"hooks":[{"command":"untouched"}]}]
                }}),
            ),
            (
                AgentProvider::ClaudeCode,
                ".claude/settings.local.json",
                "Stop",
                json!({"permissions":{"allow":["Read"]},"hooks":{
                    "Stop":[{"matcher":"custom","hooks":[{"type":"command","command":"local task"}]}],
                    "Other":[{"hooks":[{"command":"untouched"}]}]
                }}),
            ),
        ] {
            let root = &fs::canonicalize(fixture.root()).unwrap();
            let path = root.join(path);
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(&path, serde_json::to_vec(&existing).unwrap()).unwrap();
            let first = Path::new("/Applications/Cate Preview.app/cate");
            assert!(configure(root, provider, Some(first)).unwrap());
            let installed = fs::read(&path).unwrap();
            assert!(!configure(root, provider, Some(first)).unwrap());
            assert_eq!(fs::read(&path).unwrap(), installed);
            assert!(
                configure(
                    root,
                    provider,
                    Some(Path::new("/Applications/Cate.app/cate"))
                )
                .unwrap()
            );
            let relocated: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let entries = relocated["hooks"][event].as_array().unwrap();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0], existing["hooks"][event][0]);
            assert!(configure(root, provider, None).unwrap());
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
                existing
            );
            assert!(!configure(root, provider, None).unwrap());
            assert!(path.parent().unwrap().read_dir().unwrap().count() == 1);
        }
    }

    #[test]
    fn malformed_settings_and_aliases_are_left_intact() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = &fs::canonicalize(fixture.root()).unwrap();
        let other = root.join("other");
        fs::create_dir(&other).unwrap();
        let bridge = Path::new("/Applications/Cate.app/cate");
        symlink("other", root.join(".codex")).unwrap();
        assert!(configure(root, AgentProvider::Codex, Some(bridge)).is_err());
        assert!(!other.join("hooks.json").exists());
        fs::remove_file(root.join(".codex")).unwrap();
        fs::create_dir(root.join(".codex")).unwrap();
        let path = root.join(".codex/hooks.json");
        let invalid = br#"{"hooks":["not an event map"]}"#;
        fs::write(&path, invalid).unwrap();
        assert!(configure(root, AgentProvider::Codex, Some(bridge)).is_err());
        assert_eq!(fs::read(&path).unwrap(), invalid);
    }

    #[test]
    fn dedicated_layouts_update_and_remove_only_cate_files() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fs::canonicalize(fixture.root()).unwrap();
        for (provider, name, marker) in [
            (
                AgentProvider::OpenCode,
                ".opencode/plugin/cate-hook.js",
                "permission.replied",
            ),
            (
                AgentProvider::Pi,
                ".pi/extensions/cate-hook.ts",
                "agent_settled",
            ),
        ] {
            let path = root.join(name);
            assert!(!configure(&root, provider, None).unwrap());
            let first = Path::new("/Applications/Cate Preview.app/cate");
            assert!(configure(&root, provider, Some(first)).unwrap());
            let installed = fs::read_to_string(&path).unwrap();
            assert!(installed.contains(marker));
            assert!(installed.contains(first.to_str().unwrap()));
            assert!(!configure(&root, provider, Some(first)).unwrap());
            let neighbor = path.with_file_name("user-hook");
            fs::write(&neighbor, b"user hook").unwrap();
            assert!(
                configure(
                    &root,
                    provider,
                    Some(Path::new("/Applications/Cate.app/cate"))
                )
                .unwrap()
            );
            assert!(configure(&root, provider, None).unwrap());
            assert!(!path.exists());
            assert_eq!(fs::read(&neighbor).unwrap(), b"user hook");
            assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 1);
            fs::write(&path, b"user-managed").unwrap();
            assert!(configure(&root, provider, Some(first)).is_err());
            assert!(configure(&root, provider, None).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"user-managed");
        }
    }
}

#[cfg(test)]
#[path = "agent_hooks/legacy_contract_tests.rs"]
mod legacy_contract_tests;

#[cfg(test)]
#[path = "agent_hooks/phase2_agent_hooks_contract.rs"]
mod phase2_agent_hooks;

#[cfg(test)]
#[path = "agent_hooks/phase2_hook_lifecycle_matrix.rs"]
mod phase2_hook_lifecycle_matrix;
