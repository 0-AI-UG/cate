use super::{AgentProvider, configure};
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{fs, path::Path};

const BRIDGE: &str = "/fixture/Cate Development.app/bin/cate";

#[test]
fn disabling_workspace_hooks_preserves_the_users_hooks_and_permissions() {
    let fixture = TestRun::new().unwrap();
    let workspace = fixture.root().canonicalize().unwrap();
    let settings = workspace.join(".claude/settings.local.json");
    assert!(
        configure(
            &workspace,
            AgentProvider::ClaudeCode,
            Some(Path::new(BRIDGE))
        )
        .unwrap()
    );
    assert!(
        settings.is_file(),
        "explicit installation must work without a config folder"
    );

    let user = json!({
        "permissions": {"allow": ["Bash(ls:*)"]},
        "hooks": {
            "Stop": [{"hooks": [{"type":"command", "command":"/fixture/user-owned-hook"}]}]
        }
    });
    fs::write(&settings, serde_json::to_vec(&user).unwrap()).unwrap();
    assert!(
        configure(
            &workspace,
            AgentProvider::ClaudeCode,
            Some(Path::new(BRIDGE))
        )
        .unwrap()
    );
    let enabled: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert_eq!(enabled["permissions"], user["permissions"]);
    assert_eq!(enabled["hooks"]["Stop"][0], user["hooks"]["Stop"][0]);
    assert!(
        enabled["hooks"]["SessionStart"]
            .as_array()
            .is_some_and(|hooks| !hooks.is_empty())
    );

    assert!(configure(&workspace, AgentProvider::ClaudeCode, None).unwrap());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&settings).unwrap()).unwrap(),
        user
    );
    assert!(!configure(&workspace, AgentProvider::ClaudeCode, None).unwrap());
}

#[test]
fn malformed_workspace_hook_settings_are_preserved_byte_for_byte() {
    let fixture = TestRun::new().unwrap();
    let workspace = fixture.root().canonicalize().unwrap();
    let path = workspace.join(".claude/settings.local.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    let malformed = b"{broken json\n";
    fs::write(&path, malformed).unwrap();

    for bridge in [Some(Path::new(BRIDGE)), None] {
        let error = configure(&workspace, AgentProvider::ClaudeCode, bridge).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), malformed);
    }
}

#[test]
fn writing_hooks_without_a_repository_does_not_create_git_metadata() {
    let fixture = TestRun::new().unwrap();
    let workspace = fixture.root().canonicalize().unwrap();
    assert!(
        configure(
            &workspace,
            AgentProvider::ClaudeCode,
            Some(Path::new(BRIDGE))
        )
        .unwrap()
    );
    assert!(workspace.join(".claude/settings.local.json").is_file());
    assert!(!workspace.join(".git").exists());
    assert!(
        !configure(
            &workspace,
            AgentProvider::ClaudeCode,
            Some(Path::new(BRIDGE))
        )
        .unwrap()
    );
    assert!(!workspace.join(".git").exists());
}

#[test]
#[ignore = "gap: legacy-hook-publication-git-exclude"]
fn published_workspace_hook_files_are_excluded_from_git_exactly_once() {
    let fixture = TestRun::new().unwrap();
    let workspace = fixture.root().canonicalize().unwrap();
    let exclude = workspace.join(".git/info/exclude");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    fs::write(&exclude, b"/user-cache\n").unwrap();
    let providers = [
        (AgentProvider::ClaudeCode, ".claude/settings.local.json"),
        (AgentProvider::Codex, ".codex/hooks.json"),
        (AgentProvider::Cursor, ".cursor/hooks.json"),
        (AgentProvider::Grok, ".grok/hooks/cate-hook.json"),
        (AgentProvider::Kiro, ".kiro/hooks/cate-hook.json"),
        (AgentProvider::OpenCode, ".opencode/plugin/cate-hook.js"),
        (AgentProvider::Pi, ".pi/extensions/cate-hook.ts"),
    ];
    for (provider, path) in providers {
        fs::create_dir_all(workspace.join(path).parent().unwrap()).unwrap();
        assert!(configure(&workspace, provider, Some(Path::new(BRIDGE))).unwrap());
        assert!(workspace.join(path).is_file());
        assert!(!configure(&workspace, provider, Some(Path::new(BRIDGE))).unwrap());
    }
    let rules = fs::read_to_string(exclude).unwrap();
    assert!(rules.lines().any(|line| line == "/user-cache"));
    let incorrect: Vec<_> = providers
        .into_iter()
        .filter_map(|(_, path)| {
            let rule = format!("/{path}");
            let count = rules.lines().filter(|line| *line == rule.as_str()).count();
            (count != 1).then_some((rule, count))
        })
        .collect();
    assert!(
        incorrect.is_empty(),
        "expected one exclusion per managed hook: {incorrect:?}"
    );
}
