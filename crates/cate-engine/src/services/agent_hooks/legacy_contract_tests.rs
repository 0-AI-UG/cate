use super::*;
use cate_test_support::TestRun;
use std::fs;

const BRIDGE: &str = "/fixture/cate";

fn fixture() -> (TestRun, std::path::PathBuf) {
    let run = TestRun::new().unwrap();
    let root = run.root().canonicalize().unwrap();
    (run, root)
}

fn command_for(provider: AgentProvider) -> String {
    format!(
        "CATE_HOOK_PROVIDER={} '{BRIDGE}' agent-hook",
        provider.as_str()
    )
}

#[test]
fn shared_provider_hook_files_register_the_exact_native_events_and_commands() {
    let (_run, root) = fixture();
    for (provider, path, events) in [
        (
            AgentProvider::ClaudeCode,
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
                "SessionEnd",
            ][..],
        ),
        (
            AgentProvider::Codex,
            ".codex/hooks.json",
            &[
                "SessionStart",
                "UserPromptSubmit",
                "PermissionRequest",
                "PreToolUse",
                "PostToolUse",
                "Stop",
                "Interrupt",
            ][..],
        ),
        (
            AgentProvider::Cursor,
            ".cursor/hooks.json",
            &[
                "sessionStart",
                "beforeSubmitPrompt",
                "postToolUse",
                "afterFileEdit",
                "stop",
                "sessionEnd",
            ][..],
        ),
    ] {
        assert!(configure(&root, provider, Some(Path::new(BRIDGE))).unwrap());
        let installed = fs::read(root.join(path)).unwrap();
        let document: Value = serde_json::from_slice(&installed).unwrap();
        let hooks = document["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), events.len());
        let command = command_for(provider);
        if provider == AgentProvider::Cursor {
            assert_eq!(document["version"], 1);
        }
        for event in events {
            let handler = match provider {
                AgentProvider::ClaudeCode => {
                    json!([{"hooks":[{"type":"command","command":command}]}])
                }
                AgentProvider::Codex => {
                    let timeout = if *event == "Interrupt" { 3 } else { 60 };
                    json!([{"hooks":[{"type":"command","command":command,"timeout":timeout}]}])
                }
                AgentProvider::Cursor => json!([{"command":command}]),
                _ => unreachable!(),
            };
            assert_eq!(hooks.get(*event), Some(&handler), "{provider:?}: {event}");
        }
        assert!(!configure(&root, provider, Some(Path::new(BRIDGE))).unwrap());
        assert_eq!(fs::read(root.join(path)).unwrap(), installed);
        fs::write(root.join(path), b"{not json").unwrap();
        assert_eq!(
            configure(&root, provider, Some(Path::new(BRIDGE)))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(root.join(path)).unwrap(), b"{not json");
    }
}

#[test]
fn codex_replaces_only_its_own_stale_commands_in_shared_hook_settings() {
    let (_run, root) = fixture();
    let path = root.join(".codex/hooks.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    let old = "CATE_HOOK_PROVIDER=codex '/fixture/old-cate' agent-hook";
    let user = json!({"hooks":[{"type":"command","command":"/fixture/user-hook","timeout":5}]});
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "notifications": true,
            "hooks": {
                "Stop": [user, {"hooks":[{"type":"command","command":old,"timeout":60}]}]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(configure(&root, AgentProvider::Codex, Some(Path::new(BRIDGE))).unwrap());
    let installed: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let command = command_for(AgentProvider::Codex);
    assert_eq!(installed["notifications"], true);
    assert_eq!(
        installed["hooks"]["Stop"],
        json!([user, {"hooks":[{"type":"command","command":command,"timeout":60}]}])
    );
    assert_eq!(
        installed["hooks"]["PermissionRequest"][0]["hooks"][0]["command"],
        command
    );
}

#[test]
fn cursor_replaces_its_stale_hook_and_keeps_untracked_user_events() {
    let (_run, root) = fixture();
    let path = root.join(".cursor/hooks.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    let old = "CATE_HOOK_PROVIDER=cursor '/fixture/old-cate' agent-hook";
    let user = json!({"command":"/fixture/user-hook"});
    let untracked = json!([{"command":"/fixture/user-event"}]);
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "version": 1,
            "hooks": {
                "stop": [user, {"command":old}],
                "beforeShellExecution": untracked,
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(configure(&root, AgentProvider::Cursor, Some(Path::new(BRIDGE))).unwrap());
    let installed: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let command = command_for(AgentProvider::Cursor);
    assert_eq!(installed["version"], 1);
    assert_eq!(
        installed["hooks"]["stop"],
        json!([user, {"command":command}])
    );
    assert_eq!(installed["hooks"]["beforeShellExecution"], untracked);
    assert_eq!(installed["hooks"]["sessionStart"][0]["command"], command);
}

#[test]
fn empty_hook_arrays_are_replaced_with_native_event_maps() {
    let mut failures = Vec::new();
    for (provider, path, event, shape) in [
        (
            AgentProvider::Codex,
            ".codex/hooks.json",
            "SessionStart",
            "/0/hooks/0/command",
        ),
        (
            AgentProvider::Cursor,
            ".cursor/hooks.json",
            "sessionStart",
            "/0/command",
        ),
    ] {
        let (_run, root) = fixture();
        let path = root.join(path);
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"hooks":[]}"#).unwrap();
        match configure(&root, provider, Some(Path::new(BRIDGE))) {
            Ok(true) => {
                let installed: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                assert!(installed["hooks"].is_object());
                assert_eq!(
                    installed["hooks"][event]
                        .pointer(shape)
                        .and_then(Value::as_str),
                    Some(command_for(provider).as_str())
                );
            }
            result => failures.push((provider, result)),
        }
    }
    assert!(
        failures.is_empty(),
        "hook arrays were left unchanged: {failures:?}"
    );
}

#[test]
fn dedicated_grok_and_kiro_hooks_have_their_native_event_shapes() {
    let (_run, root) = fixture();
    assert!(configure(&root, AgentProvider::Grok, Some(Path::new(BRIDGE))).unwrap());
    let grok: Value =
        serde_json::from_slice(&fs::read(root.join(".grok/hooks/cate-hook.json")).unwrap())
            .unwrap();
    let grok = grok["hooks"].as_object().unwrap();
    let events = [
        "Notification",
        "PostToolUse",
        "SessionEnd",
        "SessionStart",
        "Stop",
        "StopCancelled",
        "StopFailure",
        "UserPromptSubmit",
    ];
    assert_eq!(grok.len(), events.len());
    let command = command_for(AgentProvider::Grok);
    for event in events {
        assert_eq!(
            grok[event],
            json!([{"hooks":[{"type":"command","command":command,"timeout":60}]}])
        );
    }

    assert!(configure(&root, AgentProvider::Kiro, Some(Path::new(BRIDGE))).unwrap());
    let kiro: Value =
        serde_json::from_slice(&fs::read(root.join(".kiro/hooks/cate-hook.json")).unwrap())
            .unwrap();
    assert_eq!(kiro["version"], "v1");
    let triggers = [
        "SessionStart",
        "UserPromptSubmit",
        "PostToolUse",
        "Stop",
        "SessionEnd",
    ];
    let hooks = kiro["hooks"].as_array().unwrap();
    assert_eq!(hooks.len(), triggers.len());
    let command = command_for(AgentProvider::Kiro);
    for (hook, trigger) in hooks.iter().zip(triggers) {
        assert_eq!(
            hook,
            &json!({
                "name":format!("cate-hook-{trigger}"),
                "trigger":trigger,
                "action":{"type":"command","command":command}
            })
        );
    }
}

#[test]
fn opencode_writes_an_owned_plugin_that_filters_subsessions_and_relays_replies() {
    let (_run, root) = fixture();
    let path = root.join(".opencode/plugin/cate-hook.js");
    let provider = AgentProvider::OpenCode;
    let bridge = Path::new(BRIDGE);
    assert!(configure(&root, provider, Some(bridge)).unwrap());
    let source = fs::read_to_string(&path).unwrap();
    assert!(source.starts_with("// cate-hook generated by Cate for opencode\n"));
    assert!(source.contains("props.info?.parentID"));
    assert!(source.contains("permission.replied"));
    assert!(!configure(&root, provider, Some(bridge)).unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    assert!(configure(&root, provider, None).unwrap());
    assert!(!path.exists());

    fs::write(&path, b"// user plugin\n").unwrap();
    assert_eq!(
        configure(&root, provider, None).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&path).unwrap(), b"// user plugin\n");
}

#[test]
fn configuring_hooks_in_a_non_repository_creates_no_git_metadata() {
    let (_run, root) = fixture();
    assert!(configure(&root, AgentProvider::ClaudeCode, Some(Path::new(BRIDGE))).unwrap());
    assert!(root.join(".claude/settings.local.json").is_file());
    assert!(!root.join(".git").exists());
}

#[test]
#[ignore = "gap: legacy-hook-publication-git-exclude"]
fn linked_worktree_hooks_append_to_the_common_git_exclude_once() {
    let (_run, root) = fixture();
    let main = root.join("main");
    fs::create_dir(&main).unwrap();
    let git = |repo: &Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    git(&main, &["init", "-q"]);
    git(
        &main,
        &[
            "-c",
            "user.name=Private Hook Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "seed",
        ],
    );
    let checkout = root.join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "hook-fixture",
            checkout.to_str().unwrap(),
        ],
    );
    assert!(checkout.join(".git").is_file());
    let common = main.join(".git").canonicalize().unwrap();
    let admin = std::path::PathBuf::from(
        git(
            &checkout,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .trim(),
    );
    assert_eq!(admin.canonicalize().unwrap(), common);
    let exclude = common.join("info/exclude");
    fs::write(&exclude, "private-notes.txt\n").unwrap();
    let bridge = Path::new(BRIDGE);
    assert!(configure(&checkout, AgentProvider::ClaudeCode, Some(bridge)).unwrap());
    assert!(!configure(&checkout, AgentProvider::ClaudeCode, Some(bridge)).unwrap());
    assert!(checkout.join(".claude/settings.local.json").is_file());
    let excludes = fs::read_to_string(exclude).unwrap();
    assert!(excludes.lines().any(|line| line == "private-notes.txt"));
    assert_eq!(
        excludes
            .lines()
            .filter(|line| *line == "/.claude/settings.local.json")
            .count(),
        1,
        "{excludes}"
    );
}
