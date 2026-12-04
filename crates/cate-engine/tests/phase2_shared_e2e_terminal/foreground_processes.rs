use super::*;
use std::process::Command;

fn executable_alias(root: &Path, original: &str, name: &str) {
    let alias = root.join(name);
    fs::copy(original, &alias).unwrap();
    let signature = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(alias)
        .output()
        .unwrap();
    assert!(
        signature.status.success(),
        "cannot sign private executable alias: {}",
        String::from_utf8_lossy(&signature.stderr)
    );
}

async fn process_name(pid: u32) -> String {
    timeout(WAIT, async {
        loop {
            let result = Command::new("/bin/ps")
                .args(["-p", &pid.to_string(), "-o", "comm="])
                .output()
                .unwrap();
            assert!(result.status.success(), "fixture process {pid} exited");
            let path = std::str::from_utf8(&result.stdout).unwrap().trim();
            let name = path.rsplit('/').next().unwrap();
            if !name.is_empty() {
                return name.to_owned();
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("fixture process did not expose a comm value")
}

async fn fixture_pids(workspace: &Path, expected: &[&str]) {
    timeout(WAIT, async {
        loop {
            if let Ok(line) = fs::read_to_string(workspace.join("processes")) {
                let pids: Vec<u32> = line
                    .split_ascii_whitespace()
                    .map(|pid| pid.parse().unwrap())
                    .collect();
                if pids.len() == expected.len() {
                    let mut names_match = true;
                    for (&pid, &name) in pids.iter().zip(expected) {
                        names_match &= process_name(pid).await == name;
                    }
                    if names_match {
                        return;
                    }
                }
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the launched fixture process tree did not reach its expected live images");
}

async fn assert_generic_foreground(fixture: &mut SharedTerminal, expected: &str) {
    for peer in [&mut fixture.a, &mut fixture.b] {
        let catalog = await_terminal(peer, fixture.terminal, |entry| {
            entry
                .foreground
                .as_ref()
                .and_then(|program| program.name.as_deref())
                == Some(expected)
        })
        .await;
        assert!(catalog.exit.is_none());
        assert!(peer.agent_activity().await.unwrap().entries.is_empty());
    }
}

#[tokio::test]
async fn foreground_launchers_keep_their_own_names_when_descendants_resemble_providers() {
    let mut fixture = SharedTerminal::start().await;
    for name in ["npm exec grok", "npm run dev", "Electron"] {
        executable_alias(&fixture.workspace, "/bin/zsh", name);
    }
    for name in ["grok-0.1.2", "claude", "codex", "opencode"] {
        executable_alias(&fixture.workspace, "/bin/sleep", name);
    }
    fs::write(
        fixture.workspace.join("probe-launcher"),
        r#"
./claude 60 & claude=$!
./codex 60 & first_codex=$!
./codex 60 & second_codex=$!
./opencode 60 & opencode=$!
printf '%s %s %s %s %s %s\n' "$1" "$$" "$claude" "$first_codex" "$second_codex" "$opencode" > processes
wait
"#,
    )
    .unwrap();
    let grok = br#"./'npm exec grok' -f -c './grok-0.1.2 60 & printf "%s %s\n" "$$" "$!" > processes; wait'"#;
    let probes = br#"./'npm run dev' -f -c './Electron -f ./probe-launcher "$$"; wait'"#;
    for (command, processes) in [
        (grok.as_slice(), ["npm exec grok", "grok-0.1.2"].as_slice()),
        (
            probes.as_slice(),
            [
                "npm run dev",
                "Electron",
                "claude",
                "codex",
                "codex",
                "opencode",
            ]
            .as_slice(),
        ),
    ] {
        let mut line = command.to_vec();
        line.push(b'\r');
        raw_input(&mut fixture.a, fixture.terminal, &line).await;
        fixture_pids(&fixture.workspace, processes).await;
        assert_generic_foreground(&mut fixture, processes[0]).await;
        raw_input(&mut fixture.a, fixture.terminal, &[3]).await;
        await_terminal(&mut fixture.b, fixture.terminal, |entry| {
            entry.exit.is_none() && entry.foreground.is_none()
        })
        .await;
        fs::remove_file(fixture.workspace.join("processes")).unwrap();
    }
    raw_input(&mut fixture.a, fixture.terminal, b"./codex 60\r").await;
    assert_generic_foreground(&mut fixture, "codex").await;
    fixture.finish().await;
}

#[tokio::test]
async fn bare_and_absolute_agent_commands_resolve_from_the_native_foreground_name() {
    use cate_model::AgentProvider;

    let mut fixture = SharedTerminal::start().await;
    for name in ["claude", "codex"] {
        executable_alias(&fixture.workspace, "/bin/sleep", name);
    }
    let cursor_path = fixture.workspace.join("Cursor tools");
    fs::create_dir(&cursor_path).unwrap();
    executable_alias(&cursor_path, "/bin/sleep", "cursor-agent");
    executable_alias(&fixture.workspace, "/bin/zsh", "kiro-cli");
    fs::write(fixture.workspace.join("chat"), "/bin/sleep 60\nexit 0\n").unwrap();
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"export PATH=\"$PWD:$PATH\"; echo fixture-path-$((1+1))\r",
    )
    .await;
    wait_screen(&mut fixture.b, fixture.b_screen, "fixture-path-2").await;

    for (command, name, provider) in [
        ("claude 60", "claude", AgentProvider::ClaudeCode),
        (r#""$PWD/codex" 60"#, "codex", AgentProvider::Codex),
        (
            r#""$PWD/Cursor tools/cursor-agent" 60"#,
            "cursor-agent",
            AgentProvider::Cursor,
        ),
        (r#""$PWD/kiro-cli" chat"#, "kiro-cli", AgentProvider::Kiro),
    ] {
        raw_input(
            &mut fixture.a,
            fixture.terminal,
            format!("{command}\r").as_bytes(),
        )
        .await;
        for peer in [&mut fixture.a, &mut fixture.b] {
            let observed = await_terminal(peer, fixture.terminal, |entry| {
                entry
                    .foreground
                    .as_ref()
                    .and_then(|program| program.name.as_deref())
                    == Some(name)
            })
            .await;
            assert!(observed.exit.is_none());
            let observed_name = observed.foreground.unwrap().name.unwrap();
            let resolved = AgentProvider::ALL
                .into_iter()
                .find(|candidate| candidate.matches_process_name(&observed_name));
            assert_eq!(resolved, Some(provider));
            assert!(peer.agent_activity().await.unwrap().entries.is_empty());
        }
        raw_input(&mut fixture.a, fixture.terminal, &[3]).await;
        await_terminal(&mut fixture.b, fixture.terminal, |entry| {
            entry.exit.is_none() && entry.foreground.is_none()
        })
        .await;
    }
    fixture.finish().await;
}

#[tokio::test]
async fn a_real_login_shell_at_its_prompt_is_idle_in_both_catalogs() {
    let mut fixture = SharedTerminal::start().await;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"exec -l /bin/bash --noprofile --norc -i\r",
    )
    .await;
    raw_input(
        &mut fixture.a,
        fixture.terminal,
        b"printf '%s\\n' \"$0\" > login-shell-argv; echo login-ready-$((1+1))\r",
    )
    .await;
    wait_screen(&mut fixture.b, fixture.b_screen, "login-ready-2").await;
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("login-shell-argv"))
            .unwrap()
            .trim(),
        "-/bin/bash"
    );
    for peer in [&mut fixture.a, &mut fixture.b] {
        let live = await_terminal(peer, fixture.terminal, |entry| {
            entry.exit.is_none() && !entry.blocked
        })
        .await;
        assert_eq!(live.foreground, None);
        assert!(peer.agent_activity().await.unwrap().entries.is_empty());
    }
    fixture.finish().await;
}

#[tokio::test]
#[ignore = "gap: terminal-foreground-ignores-exec-replacement"]
async fn an_agent_named_exec_replacement_is_generic_foreground_without_its_helpers() {
    let mut fixture = SharedTerminal::start().await;
    executable_alias(&fixture.workspace, "/bin/zsh", "claude");
    executable_alias(&fixture.workspace, "/bin/sleep", "caffeinate");
    let command = br#"exec ./claude -f -c './caffeinate 60 & printf "%s %s\n" "$$" "$!" > processes; echo exec-replacement-$((1+1)); wait'"#;
    let mut line = command.to_vec();
    line.push(b'\r');
    raw_input(&mut fixture.a, fixture.terminal, &line).await;
    wait_screen(&mut fixture.b, fixture.b_screen, "exec-replacement-2").await;
    fixture_pids(&fixture.workspace, &["claude", "caffeinate"]).await;
    let info = await_terminal(&mut fixture.b, fixture.terminal, |entry| {
        entry.exit.is_none() && !entry.blocked
    })
    .await;
    assert!(fixture.b.agent_activity().await.unwrap().entries.is_empty());
    fixture.finish().await;
    assert_eq!(
        info.foreground.and_then(|program| program.name).as_deref(),
        Some("claude"),
        "replacing the shell in its original foreground group hides the live command"
    );
}
