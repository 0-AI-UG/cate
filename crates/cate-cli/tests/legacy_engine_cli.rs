use std::process::{Command, Output};

fn cate(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cate"))
        .args(arguments)
        .env_clear()
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn native_help_and_version_are_available_without_a_runtime() {
    let version = cate(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        stdout(&version).trim_end(),
        format!("cate {}", cate_model::PRODUCT_VERSION)
    );

    let top = cate(&["--help"]);
    assert!(top.status.success());
    let top = stdout(&top);
    for group in ["agent", "browser", "panel", "serve", "terminal", "version"] {
        assert!(
            top.lines()
                .any(|line| line.split_whitespace().next() == Some(group))
        );
    }

    let agent = cate(&["help", "agent"]);
    assert!(agent.status.success());
    let agent = stdout(&agent);
    assert!(agent.contains("Usage: cate agent"));
    assert!(
        agent
            .lines()
            .any(|line| line.split_whitespace().next() == Some("wait"))
    );
    assert!(!agent.contains("Usage: cate panels"));

    let unknown = cate(&["help", "definitely-unknown"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr(&unknown).contains("definitely-unknown"));
}

#[test]
fn each_declared_command_renders_its_native_synopsis_and_summary() {
    for spec in cate_protocol::external_api::COMMANDS {
        let [group, action] = spec.words;
        let words: Vec<_> = action.split(' ').collect();
        let output = cate(&[&[group], words.as_slice(), &["--help"]].concat());
        assert!(
            output.status.success(),
            "{group} {action}: {}",
            stderr(&output)
        );
        let help = stdout(&output);
        assert!(help.contains(&format!("Usage: cate {group} {action}")));
        // Clap wraps a long summary.
        let unwrapped = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(unwrapped.contains(spec.help), "{group} {action}: {help}");
        assert!(help.contains("--json"), "{group} {action}: {help}");
        assert!(!help.contains('\u{1b}'));
    }
    let wait = stdout(&cate(&["agent", "wait", "--help"]));
    assert!(wait.contains("--wait-timeout <MS>"));
    assert!(wait.contains("[default: 30000]"));
}

#[test]
fn malformed_commands_exit_with_usage_before_caller_admission() {
    let cases: &[(&[&str], &str)] = &[
        (&["not-a-command"], "not-a-command"),
        (&["panel", "unknown-panel-command"], "unknown-panel-command"),
        (&["panel", "list", "unexpected"], "unexpected"),
        (&["panel", "set"], "<PANEL"),
        (&["panel", "close"], "<PANEL"),
        (&["panel", "title"], "<TITLE>"),
        (&["canvas", "note"], "canvas note"),
        (&["canvas", "note", "add"], "<TEXT>"),
        (&["canvas", "note", "remove"], "<ID>"),
        (&["canvas", "skill"], "canvas skill"),
        (&["canvas", "skill", "add"], "<NAME>"),
        (&["canvas", "skill", "remove"], "<ID>"),
        (&["panels", "list"], "'panels'"),
        (&["terminal", "read", "--target", "p"], "--target"),
        (&["agent", "read"], "<PANEL>"),
        (&["agent", "wait", "--wrong"], "--wrong"),
        (&["agent", "wait", "--wait-timeout"], "--wait-timeout"),
        (&["agent", "wait", "--wait-timeout", "abc"], "abc"),
        (&["agent", "wait", "--wait-timeout", "100"], "100"),
        (&["terminal", "type"], "<TEXT>"),
        (&["terminal", "press"], "<KEY>"),
        (&["terminal", "send", "--text", "x"], "'send'"),
    ];
    for (arguments, diagnostic) in cases {
        let output = cate(arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(output.stdout.is_empty());
        let message = stderr(&output);
        assert!(message.contains(diagnostic), "{message}");
        assert!(!message.contains("CATE_SOCKET"), "{message}");
    }
}

#[test]
#[ignore = "gap: cli-browser-grouped-tab-handle"]
fn native_browser_tab_group_rejects_bare_numeric_handles() {
    let invalid = cate(&["browser", "tab", "select", "2"]);
    assert_eq!(invalid.status.code(), Some(2), "{}", stderr(&invalid));
    assert!(stderr(&invalid).contains("tab handles look like t2"));
}

#[test]
fn native_browser_exposes_snapshot_output_in_command_help() {
    let controls = cate(&["browser", "tab", "list", "--help"]);
    assert!(controls.status.success(), "{}", stderr(&controls));
    let snapshot = cate(&["browser", "snapshot", "--help"]);
    assert!(snapshot.status.success(), "{}", stderr(&snapshot));
    assert!(stdout(&snapshot).contains("Usage: cate browser snapshot"));
}

#[test]
fn native_each_visible_json_option_explains_its_output() {
    for spec in cate_protocol::external_api::COMMANDS {
        let [group, action] = spec.words;
        let words: Vec<_> = action.split(' ').collect();
        let output = cate(&[&[group], words.as_slice(), &["--help"]].concat());
        assert!(output.status.success());
        let help = stdout(&output);
        let option = help
            .lines()
            .find(|line| line.trim_start().starts_with("--json"));
        assert!(
            option.is_some_and(|line| !line.trim()["--json".len()..].trim().is_empty()),
            "{group} {action} has no explanation for its visible --json option:\n{help}"
        );
    }
}

#[test]
fn native_help_wraps_long_arguments_at_sixty_columns() {
    let color = Command::new(env!("CARGO_BIN_EXE_cate"))
        .args(["panel", "list", "--help"])
        .env_clear()
        .env("CLICOLOR_FORCE", "1")
        .output()
        .unwrap();
    assert!(color.status.success());
    assert!(stdout(&color).contains("\x1b[1m\x1b[4mUsage:"));
    assert!(!stdout(&cate(&["panel", "list", "--help"])).contains('\x1b'));
    let output = Command::new(env!("CARGO_BIN_EXE_cate"))
        .args(["agent", "start", "--help"])
        .env_clear()
        .env("COLUMNS", "60")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = stdout(&output);
    let widest = help
        .lines()
        .filter(|line| !line.starts_with("Usage:"))
        .max_by_key(|line| line.chars().count())
        .unwrap();
    assert!(
        widest.chars().count() <= 60,
        "help line exceeds 60 columns: {widest}"
    );
}

#[test]
fn native_usage_names_the_command_group_and_suggests_nearby_commands() {
    for (arguments, context, suggestion) in [
        (&["panl"][..], "Usage: cate <COMMAND>", Some("'panel'")),
        (
            &["panel", "lits"][..],
            "Usage: cate panel <COMMAND>",
            Some("'list'"),
        ),
        (&["zzzzzz"][..], "Usage: cate <COMMAND>", None),
    ] {
        let output = cate(arguments);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let diagnostic = stderr(&output);
        assert!(diagnostic.contains(context), "{diagnostic}");
        let tip = diagnostic
            .lines()
            .find(|line| line.contains("similar subcommand"));
        if let Some(suggestion) = suggestion {
            assert!(
                tip.is_some_and(|line| line.contains(suggestion)),
                "{diagnostic}"
            );
        } else {
            assert!(tip.is_none(), "{diagnostic}");
        }
    }
    let missing = cate(&["panel", "set", "--panel"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(stderr(&missing).contains("--panel"));
}

#[test]
fn native_browser_click_accepts_role_and_name_without_an_element_id() {
    let coordinate = cate(&["browser", "click", "40", "80"]);
    assert_eq!(coordinate.status.code(), Some(3));
    assert!(stderr(&coordinate).contains("CATE_SOCKET"));
    let locator = cate(&["browser", "click", "--role", "button", "--name", "Save"]);
    assert_eq!(locator.status.code(), Some(3), "{}", stderr(&locator));
    assert!(stderr(&locator).contains("CATE_SOCKET"));
    for arguments in [
        &["browser", "fill", "--name", "Email", "me@x.test"][..],
        &[
            "browser", "attr", "--role", "link", "--name", "Docs", "href",
        ][..],
    ] {
        let output = cate(arguments);
        assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
        assert!(stderr(&output).contains("CATE_SOCKET"));
    }
}

#[test]
#[ignore = "gap: cli-browser-signup-password-argument"]
fn native_browser_signup_admits_an_omitted_or_nonempty_synthetic_password() {
    for arguments in [
        &[
            "browser",
            "signup",
            "--user",
            "fixture-user",
            "--password",
            "fixture-value",
        ][..],
        &["browser", "signup", "--user", "fixture-user"][..],
    ] {
        let output = cate(arguments);
        assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
        assert!(stderr(&output).contains("CATE_SOCKET"));
    }
    let empty = cate(&[
        "browser",
        "signup",
        "--user",
        "fixture-user",
        "--password",
        "",
    ]);
    assert_eq!(empty.status.code(), Some(2));
    assert!(stderr(&empty).contains("--password"));
}

#[cfg(unix)]
mod caller {
    use super::*;
    use cate_model::{AgentProvider, AgentStatus, PanelId};
    use cate_protocol::{
        CallerToken, Message, Reply, RpcError, RpcErrorCode, RpcMethod, VersionInfo,
        agent_rpc::PromptState,
        external_api::{
            AgentPromptCounts, AgentPromptEntry, AgentPromptId, AgentPromptList,
            AgentPromptReceipt, AgentPromptSend, AgentPromptTarget, AgentRun, AgentStartRequest,
            AgentStarted, AgentWaitReply, AgentWaitRequest, ListAgentPrompts, ListAgents,
            PromptSent, SendAgentPrompt, StartAgent, WaitForAgents,
        },
    };
    use cate_transport::{Frame, LocalListener, NegotiatedConnection};
    use std::{
        fs::{self, DirBuilder},
        os::unix::fs::DirBuilderExt,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        thread,
        time::Duration,
    };
    use tokio::time::{Instant, timeout_at};

    struct Endpoint(PathBuf);

    impl Endpoint {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = PathBuf::from("/tmp").join(format!(
                "cate-cli-contract-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Endpoint {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn native_standalone_serve_is_listed_and_dispatches_without_a_caller() {
        let help = cate(&["help", "serve"]);
        assert!(help.status.success());
        assert!(stdout(&help).contains("Usage: cate serve"));
        assert!(
            stdout(&cate(&["--help"]))
                .lines()
                .any(|line| line.trim_start().starts_with("serve "))
        );
        let direct = cate(&["serve", "--help"]);
        assert!(direct.status.success(), "{}", stderr(&direct));
        assert_eq!(direct.stdout, help.stdout);
        assert!(direct.stderr.is_empty());
    }

    fn exchange<M: RpcMethod>(arguments: &[&str], params: &M::Params, reply: Reply) -> Output {
        exchange_with_input::<M>(arguments, &[], None, params, reply)
    }

    fn exchange_with_input<M: RpcMethod>(
        arguments: &[&str],
        input: &[u8],
        hook_provider: Option<&str>,
        params: &M::Params,
        reply: Reply,
    ) -> Output {
        exchange_in_fixture::<M>(
            &Endpoint::new(),
            arguments,
            input,
            hook_provider,
            params,
            reply,
        )
    }

    fn exchange_in_fixture<M: RpcMethod>(
        fixture: &Endpoint,
        arguments: &[&str],
        input: &[u8],
        hook_provider: Option<&str>,
        params: &M::Params,
        reply: Reply,
    ) -> Output {
        exchange_then_stored::<M>(
            fixture,
            arguments,
            input,
            hook_provider,
            params,
            reply,
            None,
        )
    }

    /// The exchange, after which the CLI may hand the runtime what it cannot
    /// print: `stored` is the name and bytes it must send, kept in the fixture.
    fn exchange_then_stored<M: RpcMethod>(
        fixture: &Endpoint,
        arguments: &[&str],
        input: &[u8],
        hook_provider: Option<&str>,
        params: &M::Params,
        reply: Reply,
        stored: Option<(&str, &[u8])>,
    ) -> Output {
        use std::{io::Write, process::Stdio};

        let address = fixture.0.join("s");
        let token = CallerToken::new(&"0".repeat(32), [32; 32]).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_cate"));
        command
            .args(arguments)
            .env_clear()
            .env("CATE_SOCKET", &address)
            .env("CATE_TOKEN", token.as_str())
            .env("TMPDIR", &fixture.0)
            .current_dir(&fixture.0);
        if let Some(provider) = hook_provider {
            command
                .env("CATE_HOOK_PROVIDER", provider)
                .env("CATE_AGENT_PROVIDER", provider);
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = LocalListener::bind(&address).unwrap();
            let input = input.to_vec();
            let probe = thread::spawn(move || {
                let mut child = command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child.stdin.take().unwrap().write_all(&input).unwrap();
                child.wait_with_output().unwrap()
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let (request, expected) = timeout_at(deadline, async {
                let accepted = listener.accept().await.unwrap();
                let connection =
                    NegotiatedConnection::accept(accepted, VersionInfo::default(), deadline)
                        .await
                        .unwrap();
                assert_eq!(connection.peer_caller(), Some(&token));
                let (mut read, mut write) = connection.into_parts();
                let Some(Frame::Control(request @ Message::Request { id, .. })) =
                    read.next_frame().await.unwrap()
                else {
                    panic!("the real CLI did not send its typed API request");
                };
                write
                    .enqueue(&Frame::Control(Message::Response { id, reply }))
                    .unwrap();
                write.flush().await.unwrap();
                if let Some((name, bytes)) = stored {
                    use base64::{Engine, engine::general_purpose::STANDARD};
                    use cate_protocol::external_api::{
                        StoreOutput, StoreOutputRequest, StoredOutput,
                    };
                    let kept = fixture.0.join(name);
                    std::fs::write(&kept, bytes).unwrap();
                    let accepted = listener.accept().await.unwrap();
                    let (mut read, mut write) =
                        NegotiatedConnection::accept(accepted, VersionInfo::default(), deadline)
                            .await
                            .unwrap()
                            .into_parts();
                    let Some(Frame::Control(sent @ Message::Request { id, .. })) =
                        read.next_frame().await.unwrap()
                    else {
                        panic!("the real CLI did not store its output");
                    };
                    let expected = StoreOutputRequest {
                        name: name.into(),
                        data: STANDARD.encode(bytes),
                    };
                    assert_eq!(sent, StoreOutput::request(id, &expected).unwrap());
                    let path = kept.to_str().unwrap().into();
                    let reply = StoreOutput::reply(&StoredOutput { path }).unwrap();
                    write
                        .enqueue(&Frame::Control(Message::Response { id, reply }))
                        .unwrap();
                    write.flush().await.unwrap();
                }
                (request, M::request(id, params).unwrap())
            })
            .await
            .expect("exact native caller exchange before the deadline");
            let output = probe.join().unwrap();
            assert_eq!(request, expected);
            output
        })
    }

    fn prompt_hook_output(provider: &str) -> Output {
        use cate_protocol::external_api::{AgentHookReply, AgentHookReport, ReportAgentHook};

        let payload = serde_json::json!({
            "hook_event_name":"UserPromptSubmit",
            "session_id":"fixture-session",
            "prompt":"Check the linked panel",
        });
        exchange_with_input::<ReportAgentHook>(
            &["agent-hook"],
            &serde_json::to_vec(&payload).unwrap(),
            Some(provider),
            &AgentHookReport {
                provider: cate_model::AgentProvider::ALL
                    .into_iter()
                    .find(|known| known.as_str() == provider),
                payload: payload.as_object().unwrap().clone(),
            },
            ReportAgentHook::reply(&AgentHookReply {
                prompt_context: Some("Read the linked panel before answering.".into()),
            })
            .unwrap(),
        )
    }

    /// Cate leaves the hook files of an agent it no longer supports in the
    /// repository; that agent still runs them in a plain terminal.
    #[test]
    fn a_leftover_hook_of_a_former_agent_reports_nothing_and_succeeds() {
        let output = Command::new(env!("CARGO_BIN_EXE_cate"))
            .arg("agent-hook")
            .env_clear()
            .env("CATE_SOCKET", "/nonexistent/cate.sock")
            .env(
                "CATE_TOKEN",
                CallerToken::new(&"0".repeat(32), [32; 32])
                    .unwrap()
                    .as_str(),
            )
            .env("CATE_HOOK_PROVIDER", "kiro")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }

    #[test]
    fn a_hook_file_run_by_hand_is_silent_where_no_runtime_takes_it() {
        // Outside Cate, and in a Cate terminal whose runtime refuses it.
        for environment in [
            vec![],
            vec![
                ("CATE_SOCKET", "/nonexistent/cate.sock".to_owned()),
                (
                    "CATE_TOKEN",
                    CallerToken::new(&"0".repeat(32), [32; 32])
                        .unwrap()
                        .as_str()
                        .to_owned(),
                ),
            ],
        ] {
            let mut child = Command::new(env!("CARGO_BIN_EXE_cate"))
                .arg("agent-hook")
                .env_clear()
                .envs(environment)
                .env("CATE_HOOK_PROVIDER", "claude-code")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"{}").unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success(), "{}", stderr(&output));
            assert!(output.stdout.is_empty() && output.stderr.is_empty());
        }
    }

    #[test]
    fn claude_and_codex_prompt_hooks_emit_the_exact_additional_context_envelope() {
        for provider in ["claude-code", "codex"] {
            let output = prompt_hook_output(provider);
            assert!(output.status.success(), "{}", stderr(&output));
            assert!(output.stderr.is_empty());
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
                serde_json::json!({
                    "hookSpecificOutput": {
                        "hookEventName":"UserPromptSubmit",
                        "additionalContext":"Read the linked panel before answering.",
                    }
                })
            );
        }
    }

    #[test]
    fn native_editor_open_admits_a_workspace_relative_file_line_and_column() {
        use cate_protocol::{
            external_api::{EditorOpenRequest, EditorOpened, OpenEditorFile},
            file_rpc::FilePath,
        };

        let fixture = Endpoint::new();
        let cwd = fixture.0.canonicalize().unwrap();
        let relative = cwd.join("src/app.tsx");
        let absolute = cwd.join("absolute.ts");
        let opened = EditorOpened {
            panel: PanelId::new("editor-fixture").unwrap(),
            created: true,
        };
        type OpenCase<'a> = (&'a [&'a str], &'a std::path::Path, Option<u32>, Option<u32>);
        let cases: &[OpenCase<'_>] = &[
            (
                &["editor", "open", "src/app.tsx:42:7"],
                &relative,
                Some(42),
                Some(7),
            ),
            (
                &["editor", "open", absolute.to_str().unwrap()],
                &absolute,
                None,
                None,
            ),
        ];
        for &(arguments, path, line, column) in cases {
            let output = exchange_in_fixture::<OpenEditorFile>(
                &fixture,
                arguments,
                &[],
                None,
                &EditorOpenRequest {
                    path: FilePath::Utf8(path.to_str().unwrap().into()),
                    line,
                    column,
                },
                OpenEditorFile::reply(&opened).unwrap(),
            );
            assert!(output.status.success(), "{}", stderr(&output));
            assert!(output.stderr.is_empty());
            assert_eq!(stdout(&output), "editor-fixture\n");
        }
    }

    fn terminal_read_output(arguments: &[&str], lines: Option<u32>) -> Output {
        use cate_model::{EpochId, PanelKind};
        use cate_protocol::{
            external_api::{
                ApiPanel, PanelReply, PanelResolution, ReadTerminal, TargetSource,
                TerminalReadReply, TerminalReadRequest, TerminalText,
            },
            presence_rpc::PresenceCursor,
            terminal_rpc::SessionId,
        };

        let epoch = EpochId::new("terminal-read").unwrap();
        let reply = TerminalReadReply {
            selection: PanelReply {
                caller: SessionId {
                    epoch: epoch.clone(),
                    panel: PanelId::new("caller").unwrap(),
                    generation: 1,
                },
                sequence: 1,
                focus: PresenceCursor { epoch, revision: 1 },
                observed_at_ms: 10,
                resolution: PanelResolution::Resolved {
                    panel: ApiPanel {
                        id: PanelId::new("terminal-fixture").unwrap(),
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                    },
                    source: TargetSource::Unique,
                },
            },
            text: Some(TerminalText {
                alternate: false,
                text: "hi".into(),
                truncated: false,
            }),
        };
        exchange::<ReadTerminal>(
            arguments,
            &TerminalReadRequest {
                selector: None,
                lines,
            },
            ReadTerminal::reply(&reply).unwrap(),
        )
    }

    #[test]
    fn native_terminal_read_sends_the_requested_line_limit() {
        let output = terminal_read_output(&["terminal", "read", "--lines", "20"], Some(20));
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(output.stderr.is_empty());
        assert_eq!(stdout(&output), "hi\n");
    }

    #[test]
    fn native_terminal_read_json_prints_the_legacy_text_envelope() {
        let output = terminal_read_output(&["terminal", "read", "--json"], None);
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(output.stderr.is_empty());
        assert_eq!(stdout(&output), "{\"text\":\"hi\"}\n");
    }

    #[test]
    fn a_created_panel_prints_its_id_and_reads_its_file_from_this_directory() {
        use cate_protocol::{
            external_api::{CreatePanel, PanelCreateRequest, PanelCreated},
            file_rpc::FilePath,
        };

        let fixture = Endpoint::new();
        let cwd = fixture.0.canonicalize().unwrap();
        let created = PanelCreated {
            panel: PanelId::new("panel-7").unwrap(),
        };
        let request = |kind: &str, url: Option<&str>, file: Option<&str>| PanelCreateRequest {
            kind: kind.into(),
            url: url.map(str::to_owned),
            file: file.map(|file| FilePath::Utf8(cwd.join(file).to_str().unwrap().into())),
        };
        let cases: [(&[&str], PanelCreateRequest); 4] = [
            (&["terminal"], request("terminal", None, None)),
            (
                &["editor", "--file", "a.md"],
                request("editor", None, Some("a.md")),
            ),
            (
                &["browser", "localhost:5173/x"],
                request("browser", Some("http://localhost:5173/x"), None),
            ),
            // The runtime refuses what it does not know.
            (&["spreadsheet"], request("spreadsheet", None, None)),
        ];
        for (words, request) in cases {
            let arguments: Vec<_> = ["panel", "create"].iter().chain(words).copied().collect();
            let output = exchange_in_fixture::<CreatePanel>(
                &fixture,
                &arguments,
                &[],
                None,
                &request,
                CreatePanel::reply(&created).unwrap(),
            );
            assert!(output.status.success(), "{}", stderr(&output));
            assert_eq!(stdout(&output), "panel-7\n");
        }
    }

    #[test]
    fn canvas_notes_and_areas_print_as_electron_lists_them() {
        use cate_model::{AreaId, NoteId, WorktreeId};
        use cate_protocol::external_api::{
            AddNote, AreaRow, EditNote, ListAreas, ListNotes, NoteAddRequest, NoteEditRequest,
            NoteNamed, NoteRow,
        };

        let named = NoteNamed {
            note: NoteId::new("note-7").unwrap(),
        };
        let add = NoteAddRequest {
            text: "Use pnpm here".into(),
        };
        let words = ["canvas", "note", "add", "Use", "pnpm", "here"];
        let added = exchange::<AddNote>(&words, &add, AddNote::reply(&named).unwrap());
        assert_eq!(stdout(&added), "noteId  note-7\n");
        let edit = NoteEditRequest {
            note: "note-7".into(),
            text: "New text".into(),
        };
        let words = ["canvas", "note", "edit", "--json", "note-7", "New text"];
        let edited = exchange::<EditNote>(&words, &edit, EditNote::reply(&named).unwrap());
        assert_eq!(stdout(&edited), "{\"noteId\":\"note-7\"}\n");

        let note = |id: &str, text: &str, author: Option<&str>, area: Option<&str>| NoteRow {
            id: NoteId::new(id).unwrap(),
            text: text.into(),
            author: author.map(str::to_owned),
            area: area.map(str::to_owned),
        };
        let notes = vec![
            note(
                "note-aaaaaaaa1",
                "Use pnpm\nnot npm",
                Some("Anna"),
                Some("API"),
            ),
            note("note-bbbbbbbb2", "Loose", None, None),
        ];
        let words = ["canvas", "note", "list"];
        let listed = exchange::<ListNotes>(&words, &(), ListNotes::reply(&notes).unwrap());
        assert_eq!(
            stdout(&listed),
            "ID             AREA  AUTHOR  TEXT\n\
             note-aaaaaaaa  API   Anna    Use pnpm\n\
             note-bbbbbbbb                Loose\n"
        );
        let none = exchange::<ListNotes>(&words, &(), ListNotes::reply(&Vec::new()).unwrap());
        assert_eq!(stdout(&none), "(no notes)\n");

        let area = |id: &str, title: &str, worktree: Option<&str>, here| AreaRow {
            id: AreaId::new(id).unwrap(),
            title: title.into(),
            worktree: worktree.map(|id| WorktreeId::new(id).unwrap()),
            here,
        };
        let areas = vec![
            area("outer", "Feature", None, false),
            area("inner", "API", Some("wt"), true),
        ];
        let words = ["canvas", "area", "list"];
        let listed = exchange::<ListAreas>(&words, &(), ListAreas::reply(&areas).unwrap());
        assert_eq!(
            stdout(&listed),
            "   ID     WORKTREE  TITLE\n   outer            Feature\n*  inner  wt        API\n"
        );
        let none = exchange::<ListAreas>(&words, &(), ListAreas::reply(&Vec::new()).unwrap());
        assert_eq!(stdout(&none), "(no areas)\n");
    }

    #[test]
    fn canvas_skills_print_as_electron_lists_them() {
        use cate_model::CanvasSkillId;
        use cate_protocol::external_api::{
            AddCanvasSkill, CanvasSkillAddRequest, CanvasSkillNamed, CanvasSkillRemoveRequest,
            CanvasSkillRow, ListCanvasSkills, RemoveCanvasSkill,
        };

        let named = CanvasSkillNamed {
            skill: CanvasSkillId::new("skill-7").unwrap(),
        };
        let add = CanvasSkillAddRequest { name: "pdf".into() };
        let words = ["canvas", "skill", "add", "pdf"];
        let reply = AddCanvasSkill::reply(&named).unwrap();
        let added = exchange::<AddCanvasSkill>(&words, &add, reply);
        assert_eq!(stdout(&added), "skillId  skill-7\n");
        let remove = CanvasSkillRemoveRequest {
            skill: "skill-".into(),
        };
        let words = ["canvas", "skill", "remove", "--json", "skill-"];
        let reply = RemoveCanvasSkill::reply(&named).unwrap();
        let removed = exchange::<RemoveCanvasSkill>(&words, &remove, reply);
        assert_eq!(stdout(&removed), "{\"skillId\":\"skill-7\"}\n");

        let row = |id: &str, names: &[&str], area: Option<&str>| CanvasSkillRow {
            id: CanvasSkillId::new(id).unwrap(),
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            area: area.map(str::to_owned),
        };
        let rows = vec![
            row("skill-aaaaaaaa1", &["pdf", "review"], Some("API")),
            row("skill-bbbbbbbb2", &["pdf"], None),
        ];
        let words = ["canvas", "skill", "list"];
        let list = |rows: &Vec<CanvasSkillRow>, words: &[&str]| {
            let reply = ListCanvasSkills::reply(rows).unwrap();
            stdout(&exchange::<ListCanvasSkills>(words, &(), reply)).to_owned()
        };
        assert_eq!(
            list(&rows, &words),
            "ID              AREA  SKILLS\n\
             skill-aaaaaaaa  API   pdf, review\n\
             skill-bbbbbbbb        pdf\n"
        );
        assert_eq!(list(&Vec::new(), &words), "(no skills on the canvas)\n");
        assert_eq!(
            list(&rows[..1].to_vec(), &["canvas", "skill", "list", "--json"]),
            "[{\"area\":\"API\",\"names\":[\"pdf\",\"review\"],\"skillId\":\"skill-aaaaaaaa1\"}]\n"
        );
    }

    #[test]
    fn a_renamed_panel_prints_its_exact_id_and_title() {
        use cate_protocol::external_api::{PanelTitleRequest, PanelTitled, RenamePanel};

        let request = PanelTitleRequest {
            target: Some("p-1".into()),
            title: "API tests".into(),
        };
        let reply = PanelTitled {
            panel: PanelId::new("p-1").unwrap(),
            title: "API tests".into(),
        };
        let words = ["panel", "title", "API", "tests", "--id", "p-1"];
        let plain = exchange::<RenamePanel>(&words, &request, RenamePanel::reply(&reply).unwrap());
        assert!(plain.status.success(), "{}", stderr(&plain));
        assert_eq!(stdout(&plain), "panelId  p-1\ntitle    API tests\n");
    }

    #[test]
    fn agent_send_binds_positional_and_flag_selectors_to_the_same_typed_request() {
        let request = AgentPromptSend {
            target_panel_id: "fixture-panel".into(),
            prompt: "Add a test".into(),
            now: false,
        };
        let receipt = AgentPromptReceipt {
            prompt_id: "fixture-epoch:1:1".parse::<AgentPromptId>().unwrap(),
            state: PromptSent::Queued,
        };
        for args in [
            &["agent", "send", "fixture-panel", "Add", "a", "test"][..],
            &[
                "agent",
                "send",
                "--panel",
                "fixture-panel",
                "Add",
                "a",
                "test",
            ],
        ] {
            let output = exchange::<SendAgentPrompt>(
                args,
                &request,
                SendAgentPrompt::reply(&receipt).unwrap(),
            );
            assert!(output.status.success(), "{}", stderr(&output));
            assert_eq!(stdout(&output).trim(), "fixture-epoch:1:1");
            assert!(stderr(&output).starts_with("queued: the agent has NOT seen it"));
        }
        let output = exchange::<SendAgentPrompt>(
            &[
                "agent",
                "send",
                "fixture-panel",
                "--now",
                "Add",
                "a",
                "test",
            ],
            &AgentPromptSend {
                now: true,
                ..request
            },
            SendAgentPrompt::reply(&AgentPromptReceipt {
                state: PromptSent::Interrupting,
                ..receipt
            })
            .unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(stdout(&output).trim(), "fixture-epoch:1:1");
        assert!(stderr(&output).starts_with("interrupting: "));
    }

    #[test]
    fn agent_start_sends_both_flag_spellings_and_preserves_the_returned_panel_identity() {
        let request = AgentStartRequest {
            prompt: "Fix it".into(),
            agent_id: Some(AgentProvider::Codex),
            title: None,
            worktree_id: None,
            canvas_panel_id: None,
            terminal_panel_id: None,
            new_worktree: None,
            position: None,
        };
        let started = AgentStarted {
            panel_id: PanelId::new("fixture-started-agent").unwrap(),
            agent_id: AgentProvider::Codex,
        };
        let output = exchange::<StartAgent>(
            &["agent", "start", "--agent=codex", "Fix", "it"],
            &request,
            StartAgent::reply(&started).unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(stdout(&output).trim(), started.panel_id.as_str());

        let output = exchange::<StartAgent>(
            &["agent", "start", "--agent", "codex", "--json", "Fix", "it"],
            &request,
            StartAgent::reply(&started).unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(
            serde_json::from_slice::<AgentStarted>(&output.stdout).unwrap(),
            started
        );
    }

    #[test]
    fn agent_start_names_an_idle_terminal_and_a_worktree_to_create() {
        let args = [
            "agent",
            "start",
            "--panel",
            "idle",
            "--new-worktree",
            "side work",
            "Fix",
            "it",
        ];
        let output = exchange::<StartAgent>(
            &args,
            &AgentStartRequest {
                prompt: "Fix it".into(),
                agent_id: None,
                terminal_panel_id: Some("idle".into()),
                title: None,
                worktree_id: None,
                new_worktree: Some("side work".into()),
                canvas_panel_id: None,
                position: None,
            },
            StartAgent::reply(&AgentStarted {
                panel_id: PanelId::new("idle").unwrap(),
                agent_id: AgentProvider::Codex,
            })
            .unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(output.stdout, b"idle\n");
    }

    #[test]
    fn agent_start_recognizes_long_options_after_the_prompt_words() {
        let output = exchange::<StartAgent>(
            &["agent", "start", "Fix", "it", "--agent", "codex", "--json"],
            &AgentStartRequest {
                prompt: "Fix it".into(),
                agent_id: Some(AgentProvider::Codex),
                title: None,
                worktree_id: None,
                canvas_panel_id: None,
                terminal_panel_id: None,
                new_worktree: None,
                position: None,
            },
            StartAgent::reply(&AgentStarted {
                panel_id: PanelId::new("fixture-started-agent").unwrap(),
                agent_id: AgentProvider::Codex,
            })
            .unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(serde_json::from_slice::<AgentStarted>(&output.stdout).is_ok());
    }

    #[test]
    fn agent_wait_sends_requested_or_default_timeout_and_reports_a_typed_timeout() {
        let timed_out = WaitForAgents::reply(&AgentWaitReply {
            agents: vec![],
            timed_out: true,
        })
        .unwrap();
        let output = exchange::<WaitForAgents>(
            &[
                "agent",
                "wait",
                "a1",
                "b2",
                "--wait-timeout",
                "10000",
                "--json",
            ],
            &AgentWaitRequest {
                panels: vec!["a1".into(), "b2".into()],
                timeout_ms: 10_000,
            },
            timed_out,
        );
        assert_eq!(output.status.code(), Some(1));
        let actual: AgentWaitReply = serde_json::from_slice(&output.stdout).unwrap();
        assert!(actual.timed_out && actual.agents.is_empty());

        let completed = AgentWaitReply {
            agents: vec![],
            timed_out: false,
        };
        let output = exchange::<WaitForAgents>(
            &["agent", "wait", "--json"],
            &AgentWaitRequest {
                panels: vec![],
                timeout_ms: 30_000,
            },
            WaitForAgents::reply(&completed).unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(
            serde_json::from_slice::<AgentWaitReply>(&output.stdout).unwrap(),
            completed
        );
    }

    #[test]
    fn panels_list_authenticates_the_default_request_and_prints_exact_fields() {
        use cate_model::{EpochId, PanelKind};
        use cate_protocol::{
            external_api::{MAX_PANELS, PanelRow, Panels, PanelsReply, PanelsRequest},
            terminal_rpc::SessionId,
        };

        let epoch = EpochId::new("cli-list-epoch").unwrap();
        let reply = PanelsReply {
            caller: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("own-terminal").unwrap(),
                generation: 1,
            },
            epoch,
            sequence: 10,
            panels: vec![
                PanelRow {
                    id: PanelId::new("1234567890").unwrap(),
                    kind: PanelKind::Terminal,
                    title: "zsh".into(),
                    focused: true,
                    worktree: None,
                    file: None,
                    url: None,
                },
                PanelRow {
                    id: PanelId::new("web").unwrap(),
                    kind: PanelKind::Browser,
                    title: "Example".into(),
                    focused: false,
                    worktree: None,
                    file: None,
                    url: Some("https://example.com/".into()),
                },
            ],
            next: None,
        };
        let request = PanelsRequest {
            after: None,
            limit: MAX_PANELS,
        };
        let text = exchange::<Panels>(&["panel", "list"], &request, Panels::reply(&reply).unwrap());
        assert!(text.status.success(), "{}", stderr(&text));
        assert_eq!(
            stdout(&text),
            "   ID          TYPE      TITLE\n\
             *  1234567890  terminal  zsh\n   \
             web         browser   https://example.com/\n"
        );
        let json = exchange::<Panels>(
            &["panel", "list", "--json"],
            &request,
            Panels::reply(&reply).unwrap(),
        );
        assert!(json.status.success(), "{}", stderr(&json));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&json.stdout).unwrap(),
            serde_json::json!([
                {"panelId": "1234567890", "type": "terminal", "title": "zsh", "focused": true},
                {"panelId": "web", "type": "browser", "title": "Example", "focused": false,
                 "url": "https://example.com/"},
            ])
        );
    }

    #[test]
    fn browser_click_targets_active_tab_using_typed_coordinates_and_prints_its_receipt() {
        use cate_model::{EpochId, PanelKind};
        use cate_protocol::{
            browser_data_rpc::{PageAction, PagePoint},
            external_api::{
                ApiPanel, BrowserDrive, BrowserDriveOutcome, BrowserDriveReply,
                BrowserDriveRequest, TargetSource,
            },
            presence_rpc::PresenceCursor,
            terminal_rpc::SessionId,
        };

        let epoch = EpochId::new("cli-click-epoch").unwrap();
        let reply = BrowserDriveReply {
            notices: Vec::new(),
            caller: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("own-terminal").unwrap(),
                generation: 1,
            },
            sequence: 11,
            focus: PresenceCursor { epoch, revision: 1 },
            outcome: BrowserDriveOutcome::Done {
                panel: ApiPanel {
                    id: PanelId::new("browser-panel").unwrap(),
                    kind: PanelKind::Browser,
                    title: "Example".into(),
                },
                source: TargetSource::Unique,
                tab: 4,
                navigation: 9,
                result: None,
            },
        };
        let output = exchange::<BrowserDrive>(
            &["browser", "click", "40", "80"],
            &BrowserDriveRequest {
                tab: None,
                target: None,
                action: PageAction::Click {
                    at: PagePoint { x: 40, y: 80 },
                    options: Default::default(),
                },
            },
            BrowserDrive::reply(&reply).unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(stdout(&output), "click: dispatched\n");
    }

    fn browser_page_output(
        fixture: &Endpoint,
        arguments: &[&str],
        action: cate_protocol::browser_data_rpc::PageAction,
        result: Option<cate_protocol::browser_data_rpc::PageResult>,
        stored: Option<(&str, &[u8])>,
    ) -> Output {
        use cate_model::{EpochId, PanelKind};
        use cate_protocol::{
            external_api::{
                ApiPanel, BrowserDrive, BrowserDriveOutcome, BrowserDriveReply,
                BrowserDriveRequest, TargetSource,
            },
            presence_rpc::PresenceCursor,
            terminal_rpc::SessionId,
        };

        let epoch = EpochId::new("cli-page-output").unwrap();
        let reply = BrowserDriveReply {
            notices: Vec::new(),
            caller: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("own-terminal").unwrap(),
                generation: 1,
            },
            sequence: 11,
            focus: PresenceCursor { epoch, revision: 1 },
            outcome: BrowserDriveOutcome::Done {
                panel: ApiPanel {
                    id: PanelId::new("browser-panel").unwrap(),
                    kind: PanelKind::Browser,
                    title: "Example".into(),
                },
                source: TargetSource::Unique,
                tab: 4,
                navigation: 9,
                result,
            },
        };
        exchange_then_stored::<BrowserDrive>(
            fixture,
            arguments,
            &[],
            None,
            &BrowserDriveRequest {
                tab: None,
                target: None,
                action,
            },
            BrowserDrive::reply(&reply).unwrap(),
            stored,
        )
    }

    #[test]
    fn native_browser_tab_group_dispatches_prefixed_handles() {
        use cate_model::{BrowserTab, EpochId, PanelKind};
        use cate_protocol::{
            external_api::{
                ApiPanel, BrowserEdit, BrowserEditAction, BrowserEditOutcome, BrowserEditReply,
                BrowserEditRequest, TargetSource,
            },
            presence_rpc::PresenceCursor,
            terminal_rpc::SessionId,
        };

        let epoch = EpochId::new("cli-browser-tab").unwrap();
        let request = BrowserEditRequest {
            target: None,
            action: BrowserEditAction::SelectTab { tab: 2 },
        };
        let reply = BrowserEditReply {
            notices: Vec::new(),
            caller: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("own-terminal").unwrap(),
                generation: 1,
            },
            sequence: 11,
            focus: PresenceCursor { epoch, revision: 1 },
            outcome: BrowserEditOutcome::Applied {
                closed: None,
                panel: ApiPanel {
                    id: PanelId::new("browser-panel").unwrap(),
                    kind: PanelKind::Browser,
                    title: "Example".into(),
                },
                source: TargetSource::Unique,
                tab: 2,
                active_tab: 2,
                tabs: vec![BrowserTab {
                    opener: None,
                    id: 2,
                    url: "https://example.test/".into(),
                    navigation: 9,
                    pinned: false,
                    title: None,
                }],
            },
        };
        for arguments in [
            &["browser", "tab", "select", "t2"][..],
            &["browser", "tab", "select", "2"],
        ] {
            let output =
                exchange::<BrowserEdit>(arguments, &request, BrowserEdit::reply(&reply).unwrap());
            assert!(output.status.success(), "{}", stderr(&output));
            assert!(output.stderr.is_empty());
            assert!(stdout(&output).contains("t2\thttps://example.test/\t"));
        }
    }

    #[test]
    fn native_browser_select_and_upload_admit_omitted_element_ids() {
        use cate_protocol::browser_data_rpc::{PageAction, PageLocator, PageTarget};

        let select = Endpoint::new();
        let upload = Endpoint::new();
        let upload_targeted = Endpoint::new();
        let pdf = |fixture: &Endpoint| {
            fixture
                .0
                .canonicalize()
                .unwrap()
                .join("a.pdf")
                .into_os_string()
                .into_string()
                .unwrap()
        };
        let cases = [
            (
                &select,
                &["browser", "select", "--name", "Country", "de", "fr"][..],
                PageAction::Select {
                    target: PageTarget::Locator {
                        locator: PageLocator {
                            role: None,
                            name: Some("Country".into()),
                            exact: false,
                        },
                    },
                    values: vec!["de".into(), "fr".into()],
                },
            ),
            (
                &upload,
                &["browser", "upload", "a.pdf"],
                PageAction::Upload {
                    target: None,
                    files: vec![pdf(&upload)],
                    drop: false,
                },
            ),
            (
                &upload_targeted,
                &["browser", "upload", "7", "a.pdf"],
                PageAction::Upload {
                    target: Some(PageTarget::Element { id: 7 }),
                    files: vec![pdf(&upload_targeted)],
                    drop: false,
                },
            ),
        ];
        for (fixture, arguments, action) in cases {
            let output = browser_page_output(fixture, arguments, action, None, None);
            assert!(
                output.status.success(),
                "{arguments:?}: {}",
                stderr(&output)
            );
            assert!(output.stderr.is_empty());
        }
    }

    fn browser_snapshot_output(
        fixture: &Endpoint,
        text: String,
        stored: Option<(&str, &[u8])>,
    ) -> Output {
        use cate_protocol::browser_data_rpc::{PageAction, PageResult};

        browser_page_output(
            fixture,
            &["browser", "snapshot"],
            PageAction::Snapshot {
                element: None,
                baseline: None,
            },
            Some(PageResult::Text { text }),
            stored,
        )
    }

    #[test]
    fn native_browser_snapshot_prints_the_typed_page_text() {
        let text = concat!(
            "The page in t1 opened tab t2 (https://login.test/).\n",
            "Page: Example (https://example.test/)\n",
            "- button \"Save\" [id=1]\n",
        );
        let output = browser_snapshot_output(&Endpoint::new(), text.into(), None);
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(output.stderr.is_empty());
        assert_eq!(stdout(&output), text);
    }

    #[test]
    fn native_browser_snapshot_bounds_long_stdout_and_reports_a_full_text_file() {
        use std::fmt::Write;

        let mut tree = String::new();
        for row in 0..2000 {
            writeln!(tree, "- link \"Article {row}\" [id={row}]").unwrap();
        }
        let fixture = Endpoint::new();
        let output =
            browser_snapshot_output(&fixture, tree.clone(), Some(("page.txt", tree.as_bytes())));
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(output.stderr.is_empty());
        let printed = stdout(&output);
        assert!(
            printed.len() < 7_000,
            "the 2,000-row snapshot printed {} bytes",
            printed.len(),
        );
        let (_, notice) = printed
            .trim_end()
            .lines()
            .last()
            .and_then(|line| line.split_once("The full text is in "))
            .expect("short output must report the complete snapshot file");
        let file = PathBuf::from(notice).canonicalize().unwrap();
        assert!(file.starts_with(fixture.0.canonicalize().unwrap()));
        assert_eq!(fs::read_to_string(file).unwrap(), tree);
    }

    #[test]
    fn native_browser_screenshot_writes_typed_png_bytes_to_the_reported_file() {
        use cate_protocol::browser_data_rpc::{PageAction, PageImageFormat, PageResult};

        // An opaque blue, one-pixel RGBA PNG.
        let png = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0x70, 0x68, 0xf8, 0xff, 0x1f, 0x00, 0x05, 0x82, 0x02, 0xbf, 0xe3, 0xae,
            0x7e, 0x51, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let fixture = Endpoint::new();
        let output = browser_page_output(
            &fixture,
            &["browser", "screenshot"],
            PageAction::Screenshot,
            Some(PageResult::image(PageImageFormat::Png, 1, 1, &png).unwrap()),
            Some(("screenshot.png", &png)),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(output.stderr.is_empty());
        let printed = stdout(&output);
        let path = printed
            .trim_end()
            .strip_prefix("screenshot 1x1 saved to ")
            .expect("screenshot output names the file and dimensions");
        let file = PathBuf::from(path).canonicalize().unwrap();
        assert!(file.starts_with(fixture.0.canonicalize().unwrap()));
        assert_eq!(file.extension().unwrap(), "png");
        assert_eq!(fs::read(file).unwrap(), png);
    }

    fn browser_drive_refusal(
        reason: cate_protocol::external_api::BrowserDriveRefusal,
    ) -> std::process::Output {
        use cate_model::{EpochId, PanelKind};
        use cate_protocol::{
            browser_data_rpc::{PageAction, PagePoint},
            external_api::{
                ApiPanel, BrowserDrive, BrowserDriveOutcome, BrowserDriveReply, BrowserDriveRequest,
            },
            presence_rpc::PresenceCursor,
            terminal_rpc::SessionId,
        };
        let epoch = EpochId::new("cli-click-refusal").unwrap();
        let request = BrowserDriveRequest {
            tab: None,
            target: Some("browser-panel".into()),
            action: PageAction::Click {
                at: PagePoint { x: 1200, y: 80 },
                options: Default::default(),
            },
        };
        let reply = BrowserDriveReply {
            notices: Vec::new(),
            caller: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("own-terminal").unwrap(),
                generation: 1,
            },
            sequence: 11,
            focus: PresenceCursor { epoch, revision: 1 },
            outcome: BrowserDriveOutcome::Refused {
                panel: ApiPanel {
                    id: PanelId::new("browser-panel").unwrap(),
                    kind: PanelKind::Browser,
                    title: "Example".into(),
                },
                tab: 4,
                reason,
            },
        };
        let output = exchange::<BrowserDrive>(
            &["browser", "click", "1200", "80", "--panel", "browser-panel"],
            &request,
            BrowserDrive::reply(&reply).unwrap(),
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        output
    }

    #[test]
    fn browser_refusal_text_distinguishes_unmounted_page_stale_tab_and_timeout() {
        use cate_protocol::external_api::BrowserDriveRefusal::*;
        for (reason, detail) in [
            (NoDriver, "no client shows the tab"),
            (Stale, "the tab changed first"),
            (NoRenderer, "the page is not running"),
            (Timeout, "the driving client did not answer"),
        ] {
            let output = browser_drive_refusal(reason);
            assert_eq!(
                stderr(&output),
                format!(
                    "cate: Browser panel browser-panel tab t4 did not run the operation ({detail})\n"
                )
            );
        }
    }

    #[test]
    #[ignore = "gap: browser-point-refusal-lacks-specific-recovery"]
    fn a_browser_point_outside_the_viewport_has_a_specific_recovery_message() {
        use cate_protocol::external_api::BrowserDriveRefusal;
        // The native worker uses this same refusal for an out-of-bounds click
        // and for a busy host. The CLI has no typed way to tell them apart.
        let output = browser_drive_refusal(BrowserDriveRefusal::Refused);
        assert!(
            stderr(&output).contains("That point is outside the viewport"),
            "expected the specific point diagnostic for the target tab: {}",
            stderr(&output)
        );
    }

    #[test]
    fn agent_list_and_prompt_queue_render_the_returned_agent_and_prompt_identities() {
        let panel_id = PanelId::new("fixture-agent-panel").unwrap();
        let agents = vec![AgentRun {
            panel_id: panel_id.clone(),
            title: "Backend".into(),
            agent_id: AgentProvider::Codex,
            state: AgentStatus::Idle,
            can_receive_prompt: true,
            blocked: None,
            prompts: AgentPromptCounts {
                queued: 1,
                failed: 1,
                ..Default::default()
            },
        }];
        let output =
            exchange::<ListAgents>(&["agent", "list"], &(), ListAgents::reply(&agents).unwrap());
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(
            stdout(&output),
            concat!(
                "ID\tSTATE\tPROMPTS\tPROVIDER\tTITLE\n",
                "fixture-agent-panel\tidle\t1 failed, 1 queued\tCodex\tBackend\n",
            )
        );

        let queue = AgentPromptList {
            panel_id,
            prompts: vec![
                AgentPromptEntry {
                    prompt_id: "fixture-epoch:1:1".parse().unwrap(),
                    prompt: "Add a test".into(),
                    state: PromptState::Failed,
                    error: None,
                },
                AgentPromptEntry {
                    prompt_id: "fixture-epoch:1:2".parse().unwrap(),
                    prompt: "Then docs".into(),
                    state: PromptState::Queued,
                    error: None,
                },
            ],
        };
        let request = AgentPromptTarget {
            target_panel_id: "fixture-agent-panel".into(),
        };
        let output = exchange::<ListAgentPrompts>(
            &["agent", "prompts", "fixture-agent-panel"],
            &request,
            ListAgentPrompts::reply(&queue).unwrap(),
        );
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(
            stdout(&output),
            "fixture-epoch:1:1\tfailed\tAdd a test\nfixture-epoch:1:2\tqueued\tThen docs\n"
        );
    }

    #[test]
    fn rejected_native_api_request_exits_one_without_a_success_payload() {
        let output = exchange::<SendAgentPrompt>(
            &["agent", "send", "fixture-panel", "test"],
            &AgentPromptSend {
                target_panel_id: "fixture-panel".into(),
                prompt: "test".into(),
                now: false,
            },
            Reply::Error(RpcError {
                code: RpcErrorCode::Unauthorized,
                message: "fixture denied".into(),
            }),
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(stderr(&output).contains("API request rejected (Unauthorized)"));
    }

    #[test]
    fn a_native_caller_command_without_credentials_has_a_distinct_exit_status() {
        let fixture = Endpoint::new();
        let address = fixture.0.join("s");
        let missing_token = Command::new(env!("CARGO_BIN_EXE_cate"))
            .args(["agent", "list"])
            .env_clear()
            .env("CATE_SOCKET", address)
            .output()
            .unwrap();
        for (output, missing) in [
            (cate(&["agent", "list"]), "CATE_SOCKET"),
            (missing_token, "CATE_TOKEN"),
        ] {
            assert!(output.stdout.is_empty());
            let diagnostic = stderr(&output);
            assert!(diagnostic.contains(missing), "{diagnostic}");
            assert_eq!(output.status.code(), Some(3), "{diagnostic}");
        }
    }
}
