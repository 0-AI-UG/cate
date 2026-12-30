use cate_model::BrowserTabOpener;
use cate_protocol::{
    browser_data_rpc::{PageAction, PageResult},
    external_api as api, terminal_rpc as terminal,
};
/// How long an action's effect is waited for before it is left out.
const OBSERVE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
use clap::{Arg, ArgAction, Command};
use std::{collections::BTreeMap, process::ExitCode};

mod browser_page;
mod canvas;
#[cfg(unix)]
mod codex_bridge;
#[cfg(test)]
mod named_commands;
mod panel;
#[cfg(unix)]
mod serve;
mod terminal_input;

const AGENT_HOOK_COMMAND: &str = "agent-hook";
/// Run by Cate's launcher for Codex; its words are Codex's own, not this CLI's.
const CODEX_BRIDGE_COMMAND: &str = "codex-bridge";
const BROWSER_TAB_ARG: &str = "tab";
const BROWSER_MINE_ARG: &str = "mine";
const BROWSER_URL_ARG: &str = "url";
const BROWSER_TEXT_ARG: &str = "text";

struct LaunchInput {
    selector: Option<String>,
    program: cate_protocol::file_rpc::FilePath,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
    history_lines: u16,
    size: cate_protocol::terminal_screen::Size,
}
struct ShellInput {
    selector: Option<String>,
    size: cate_protocol::terminal_screen::Size,
    history_lines: u16,
}
enum Input {
    AgentHook(api::AgentHookReport),
    StoreOutput(api::StoreOutputRequest),
    AgentStart(api::AgentStartRequest),
    AgentTypes,
    AgentSend(api::AgentPromptSend),
    AgentList,
    AgentRead(api::AgentPromptTarget),
    AgentWait(api::AgentWaitRequest),
    AgentPrompts(api::AgentPromptTarget),
    AgentInterrupt(api::AgentPromptTarget),
    AgentWithdraw(api::AgentPromptWithdraw),
    LoginStatus,
    CaptureLogin {
        program: String,
        timeout_ms: u32,
        operation: Option<u64>,
    },
    ShellProfile,
    Shell(ShellInput),
    Continue {
        selector: Option<String>,
        request: Option<Box<terminal::ContinueShellRequest>>,
    },
    Prepare(api::TerminalResolve),
    Launch(LaunchInput),
    Stop {
        selector: Option<String>,
        discard: bool,
    },
    PanelList,
    PanelCurrent,
    /// The panel to select; absent clears the selection.
    PanelSelect(Option<String>),
    PanelCreate(api::PanelCreateRequest),
    PanelClose(api::PanelCloseRequest),
    PanelTitle(api::PanelTitleRequest),
    NoteAdd(api::NoteAddRequest),
    NoteEdit(api::NoteEditRequest),
    NoteRemove(api::NoteRemoveRequest),
    NoteList,
    CanvasSkillAdd(api::CanvasSkillAddRequest),
    CanvasSkillRemove(api::CanvasSkillRemoveRequest),
    CanvasSkillList,
    AreaList,
    BrowserTabs(api::BrowserTabsRequest),
    BrowserEdit(api::BrowserEditRequest),
    BrowserDrive(api::BrowserDriveRequest),
    /// Page operations run in order until one does not complete.
    BrowserDrives(Vec<api::BrowserDriveRequest>),
    Inspect(api::TerminalResolve),
    Read(api::TerminalReadRequest),
    EditorOpen(api::EditorOpenRequest),
    EditorActive(api::EditorActiveRequest),
    ControlCursor,
    Send {
        selector: Option<String>,
        bytes: Vec<u8>,
    },
    Resize {
        selector: Option<String>,
        size: cate_protocol::terminal_screen::Size,
    },
}
enum Output {
    /// The receipt of a command that acted on a page, and what the page showed
    /// after it.
    Acted {
        receipt: Box<Output>,
        action: Option<(&'static str, &'static str)>,
        seen: Option<PageResult>,
    },
    AgentHook(api::AgentHookReply),
    StoredOutput(api::StoredOutput),
    AgentStarted(api::AgentStarted),
    AgentTypes(Vec<api::AgentType>),
    AgentSent(api::AgentPromptReceipt),
    Agents(Vec<api::AgentRun>),
    /// With the prompts that did not go out yet.
    AgentConversation(
        cate_protocol::agent_rpc::ConversationPage,
        Vec<api::AgentPromptEntry>,
    ),
    AgentWait(api::AgentWaitReply),
    AgentPrompts(api::AgentPromptList),
    AgentInterrupted,
    AgentWithdrawn(api::AgentPromptEntry),
    LoginStatus(terminal::LoginCaptureState),
    LoginSummary(terminal::LoginCaptureSummary),
    ShellProfile(cate_protocol::terminal_rpc::ShellProfileState),
    Shell(cate_protocol::terminal_rpc::ShellLaunchReply),
    Continued(terminal::ContinueShellReply),
    Prepared(api::SessionPreparation),
    Launched(cate_protocol::terminal_rpc::LaunchReply),
    Stopped(cate_protocol::terminal_rpc::StopReply),
    PanelList(Vec<api::PanelRow>),
    PanelTarget(Option<cate_model::PanelId>),
    PanelCleared,
    PanelCreated(api::PanelCreated),
    PanelsClosed(api::PanelsClosed),
    PanelTitled(api::PanelTitled),
    NoteNamed(api::NoteNamed),
    NoteList(Vec<api::NoteRow>),
    CanvasSkillNamed(api::CanvasSkillNamed),
    CanvasSkillList(Vec<api::CanvasSkillRow>),
    AreaList(Vec<api::AreaRow>),
    BrowserTabs(api::BrowserTabsReply),
    BrowserEdit(api::BrowserEditReply),
    BrowserDrive(api::BrowserDriveReply),
    BrowserDrives(Vec<api::BrowserDriveReply>),
    Terminal(api::TerminalInspection),
    TerminalText(api::TerminalReadReply),
    EditorOpened(api::EditorOpened),
    EditorActive(api::EditorActive),
    ControlCursor(api::ControlCursor),
    Control(api::ControlReply),
    Typed(cate_model::PanelId),
}
impl Output {
    fn success(&self) -> bool {
        match self {
            Self::LoginSummary(r) => {
                return matches!(r.outcome, terminal::LoginCaptureOutcome::Captured { .. });
            }
            Self::Shell(r) => {
                return matches!(
                    r.launch.outcome,
                    cate_protocol::terminal_rpc::LaunchOutcome::Started { .. }
                );
            }
            Self::Continued(r) => {
                return matches!(r.outcome, terminal::LaunchOutcome::Started { .. });
            }
            Self::Prepared(r) => {
                return matches!(r.outcome, api::SessionPreparationOutcome::Bound { .. });
            }
            Self::Launched(r) => {
                return matches!(
                    r.outcome,
                    cate_protocol::terminal_rpc::LaunchOutcome::Started { .. }
                );
            }
            Self::Stopped(r) => {
                return matches!(
                    r.outcome,
                    cate_protocol::terminal_rpc::StopOutcome::Stopped { .. }
                        | cate_protocol::terminal_rpc::StopOutcome::NoProcess
                );
            }
            Self::AgentWait(r) => return !r.timed_out,
            Self::Acted { receipt, .. } => return receipt.success(),
            Self::BrowserDrives(replies) => {
                return replies
                    .iter()
                    .all(|r| Self::BrowserDrive(r.clone()).success());
            }
            Self::Control(r) => {
                return matches!(
                    r.outcome,
                    api::ControlOutcome::Completed {
                        outcome: cate_protocol::terminal_rpc::TerminalOutcome::Resized
                    }
                );
            }
            Self::Terminal(r) => {
                return matches!(
                    r.selection.resolution,
                    api::PanelResolution::Resolved { .. }
                );
            }
            Self::TerminalText(r) => return r.text.is_some(),
            _ => {}
        }
        !matches!(
            self,
            Self::BrowserTabs(api::BrowserTabsReply {
                outcome: api::BrowserTabsOutcome::Rejected { .. },
                ..
            }) | Self::BrowserEdit(api::BrowserEditReply {
                outcome: api::BrowserEditOutcome::Rejected { .. }
                    | api::BrowserEditOutcome::Refused { .. },
                ..
            }) | Self::BrowserDrive(api::BrowserDriveReply {
                outcome: api::BrowserDriveOutcome::Rejected { .. }
                    | api::BrowserDriveOutcome::Refused { .. }
                    | api::BrowserDriveOutcome::Failed { .. },
                ..
            })
        )
    }
    fn json(&self) -> String {
        match self {
            Self::AgentHook(reply) => serde_json::to_string(reply),
            Self::StoredOutput(r) => serde_json::to_string(r),
            Self::AgentStarted(r) => serde_json::to_string(r),
            Self::AgentTypes(r) => serde_json::to_string(r),
            Self::AgentSent(r) => serde_json::to_string(r),
            Self::Agents(r) => serde_json::to_string(r),
            Self::AgentConversation(page, prompts) => {
                serde_json::to_value(page).and_then(|mut value| {
                    value["prompts"] = serde_json::to_value(prompts)?;
                    serde_json::to_string(&value)
                })
            }
            Self::AgentWait(r) => serde_json::to_string(r),
            Self::AgentPrompts(r) => serde_json::to_string(r),
            Self::AgentInterrupted => serde_json::to_string(&serde_json::json!({"ok": true})),
            Self::AgentWithdrawn(r) => serde_json::to_string(r),
            Self::LoginStatus(r) => serde_json::to_string(r),
            Self::LoginSummary(r) => serde_json::to_string(r),
            Self::ShellProfile(r) => serde_json::to_string(r),
            Self::Shell(r) => serde_json::to_string(r),
            Self::Continued(r) => serde_json::to_string(r),
            Self::Prepared(r) => serde_json::to_string(r),
            Self::Launched(r) => serde_json::to_string(r),
            Self::Stopped(r) => serde_json::to_string(r),
            Self::PanelList(rows) => {
                serde_json::to_string(&rows.iter().map(panel::json).collect::<Vec<_>>())
            }
            Self::PanelTarget(target) => {
                serde_json::to_string(&serde_json::json!({ "panelId": target }))
            }
            Self::PanelCleared => serde_json::to_string(&()),
            Self::PanelCreated(r) => {
                serde_json::to_string(&serde_json::json!({ "panelId": r.panel }))
            }
            Self::PanelsClosed(r) => {
                serde_json::to_string(&serde_json::json!({ "panelIds": r.panels }))
            }
            Self::PanelTitled(r) => {
                serde_json::to_string(&serde_json::json!({ "panelId": r.panel, "title": r.title }))
            }
            Self::NoteNamed(r) => serde_json::to_string(&serde_json::json!({ "noteId": r.note })),
            Self::NoteList(rows) => {
                serde_json::to_string(&rows.iter().map(canvas::note_json).collect::<Vec<_>>())
            }
            Self::CanvasSkillNamed(r) => {
                serde_json::to_string(&serde_json::json!({ "skillId": r.skill }))
            }
            Self::CanvasSkillList(rows) => {
                serde_json::to_string(&rows.iter().map(canvas::skill_json).collect::<Vec<_>>())
            }
            Self::AreaList(rows) => {
                serde_json::to_string(&rows.iter().map(canvas::area_json).collect::<Vec<_>>())
            }
            Self::BrowserTabs(r) => serde_json::to_string(r),
            Self::BrowserEdit(r) => serde_json::to_string(r),
            Self::Acted { receipt, seen, .. } => {
                serde_json::from_str::<serde_json::Value>(&receipt.json()).and_then(|mut value| {
                    if let Some(PageResult::Text { text }) = seen {
                        value["observation"] = text.clone().into();
                    }
                    serde_json::to_string(&value)
                })
            }
            Self::BrowserDrive(r) => serde_json::to_string(r),
            Self::BrowserDrives(r) => serde_json::to_string(r),
            Self::Terminal(r) => serde_json::to_string(r),
            // Legacy prints only the text; a reply without text keeps its
            // selection so the refusal stays visible.
            Self::TerminalText(api::TerminalReadReply {
                text: Some(text), ..
            }) => serde_json::to_string(&serde_json::json!({ "text": text.text })),
            Self::TerminalText(r) => serde_json::to_string(r),
            Self::EditorOpened(r) => serde_json::to_string(r),
            Self::EditorActive(r) => serde_json::to_string(
                &serde_json::json!({ "panelId": r.panel, "filePath": r.file, "dirty": r.dirty }),
            ),
            Self::ControlCursor(r) => serde_json::to_string(r),
            Self::Control(r) => serde_json::to_string(r),
            Self::Typed(panel) => serde_json::to_string(&serde_json::json!({ "panelId": panel })),
        }
        .expect("typed output encoding")
    }
    fn text(&self) {
        fn panel(p: &api::ApiPanel) {
            let title: String = p
                .title
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let kind = serde_json::to_string(&p.kind).expect("panel kind");
            println!("{}\t{}\t{}", p.id.as_str(), kind.trim_matches('"'), title);
        }
        fn rejected(r: &api::TargetRejection) {
            eprintln!("cate: {}", r.message);
        }
        fn agent_runs(runs: &[api::AgentRun]) {
            use cate_model::AgentStatus;
            if runs.is_empty() {
                println!("(no agent runs)");
                return;
            }
            println!("ID\tSTATE\tPROMPTS\tPROVIDER\tTITLE");
            for run in runs {
                let state = run.blocked.map_or_else(
                    || match run.state {
                        // Open, but not at its prompt yet.
                        AgentStatus::Unknown => "starting",
                        AgentStatus::Idle => "idle",
                        AgentStatus::Running => "running",
                        AgentStatus::AwaitingApproval => "awaiting approval",
                        AgentStatus::Exited => "exited",
                    },
                    |issue| issue.code(),
                );
                let counts = &run.prompts;
                let prompts = [
                    (counts.failed, "failed"),
                    (counts.queued, "queued"),
                    (counts.sending, "sending"),
                    (counts.awaiting_consumption, "awaiting consumption"),
                ]
                .into_iter()
                .filter(|(count, _)| *count != 0)
                .map(|(count, state)| format!("{count} {state}"))
                .collect::<Vec<_>>()
                .join(", ");
                println!(
                    "{}\t{state}\t{prompts}\t{}\t{}",
                    run.panel_id.as_str(),
                    run.agent_id.definition().display_name,
                    run.title.escape_debug()
                );
            }
        }
        match self {
            Self::AgentHook(_) => {}
            Self::StoredOutput(r) => println!("{}", r.path),
            Self::AgentStarted(started) => println!("{}", started.panel_id.as_str()),
            Self::AgentTypes(types) => {
                for agent in types {
                    println!(
                        "{}\t{}\t{}",
                        agent.agent_id.as_str(),
                        if agent.ready { "ready" } else { "not ready" },
                        agent.display_name
                    );
                }
            }
            Self::AgentSent(receipt) => println!("{}", receipt.prompt_id),
            Self::Agents(runs) => agent_runs(runs),
            Self::AgentConversation(page, prompts) => {
                use cate_protocol::agent_rpc::ConversationRole;
                println!(
                    "{}\t{}",
                    page.terminal.session.panel.as_str(),
                    page.provider.definition().display_name
                );
                for message in &page.messages {
                    let role = match message.role {
                        ConversationRole::User => "user",
                        ConversationRole::Assistant => "assistant",
                    };
                    let text: String = message
                        .text
                        .chars()
                        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                        .collect();
                    println!("\n[{role}]\n{text}");
                    if message.truncated {
                        println!("(message truncated)");
                    }
                }
                for entry in prompts {
                    println!(
                        "\n[prompt {} {}]\n{}",
                        prompt_state(entry.state),
                        entry.prompt_id,
                        entry
                            .prompt
                            .chars()
                            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                            .collect::<String>()
                    );
                    if let Some(error) = &entry.error {
                        println!("({error})");
                    }
                }
            }
            Self::AgentWait(reply) => {
                agent_runs(&reply.agents);
                if reply.timed_out {
                    println!("(timed out before every agent was ready)");
                }
            }
            Self::AgentPrompts(queue) => {
                if queue.prompts.is_empty() {
                    println!("No pending prompts");
                }
                for entry in &queue.prompts {
                    println!(
                        "{}\t{}\t{}",
                        entry.prompt_id,
                        prompt_state(entry.state),
                        entry.prompt.escape_debug()
                    );
                    if let Some(error) = &entry.error {
                        println!("({error})");
                    }
                }
            }
            Self::AgentWithdrawn(entry) => println!("{}", entry.prompt),
            Self::AgentInterrupted => println!("ok"),
            Self::LoginStatus(r) => {
                println!(
                    "Shell profile: {}; environment: {}",
                    if r.configured {
                        "configured"
                    } else {
                        "unconfigured"
                    },
                    if r.sealed { "sealed" } else { "unsealed" }
                );
                if let Some(summary) = &r.summary {
                    println!("Capture {}: {:?}", summary.operation, summary.outcome);
                }
            }
            Self::LoginSummary(r) => match r.outcome {
                terminal::LoginCaptureOutcome::Captured { entries } => {
                    println!("Captured {entries} environment entries")
                }
                terminal::LoginCaptureOutcome::Pending => eprintln!(
                    "cate: capture {} pending; inspect terminal login-status",
                    r.operation
                ),
                terminal::LoginCaptureOutcome::Failed { reason } => {
                    eprintln!("cate: capture {} failed ({reason:?})", r.operation)
                }
            },
            Self::ShellProfile(r) => match &r.resolution {
                Some(resolution) => {
                    let path = match &resolution.program {
                        cate_protocol::file_rpc::FilePath::Utf8(path) => path.as_str(),
                        cate_protocol::file_rpc::FilePath::UnixBytes(bytes) => {
                            std::str::from_utf8(bytes).expect("validated shell path")
                        }
                        cate_protocol::file_rpc::FilePath::WindowsUtf16(_) => {
                            unreachable!("unsupported shell profile")
                        }
                    };
                    let path: String = path
                        .chars()
                        .map(|c| if c.is_control() { ' ' } else { c })
                        .collect();
                    let source = match resolution.source {
                        cate_protocol::terminal_rpc::ShellSource::Preferred => "preferred",
                        cate_protocol::terminal_rpc::ShellSource::Fallback { .. } => "fallback",
                    };
                    println!("Configured shell: {path} ({source})");
                }
                None => println!("No configured shell"),
            },
            Self::Shell(r) => {
                if let Some(terminal::LoginCaptureSummary {
                    outcome: terminal::LoginCaptureOutcome::Failed { reason },
                    ..
                }) = &r.login_capture
                {
                    eprintln!(
                        "cate: login capture failed ({reason:?}); using the explicit profile environment"
                    );
                }
                match r.launch.outcome {
                    cate_protocol::terminal_rpc::LaunchOutcome::Started { .. } => {
                        println!("Started shell in {}", r.launch.session.panel.as_str())
                    }
                    cate_protocol::terminal_rpc::LaunchOutcome::Rejected { reason } => {
                        eprintln!("cate: shell launch rejected ({reason:?})")
                    }
                }
            }
            Self::Continued(r) => match r.outcome {
                terminal::LaunchOutcome::Started { .. } => {
                    println!("Continued command in {}", r.request.session.panel.as_str())
                }
                terminal::LaunchOutcome::Rejected { reason } => {
                    eprintln!("cate: continuation rejected ({reason:?})")
                }
            },
            Self::Prepared(r) => match &r.outcome {
                api::SessionPreparationOutcome::Bound { session } => println!(
                    "{} generation {} ({:?})",
                    session.id.panel.as_str(),
                    session.id.generation,
                    session.state
                ),
                api::SessionPreparationOutcome::Rejected { rejection } => rejected(rejection),
            },
            Self::Launched(r) => match r.outcome {
                cate_protocol::terminal_rpc::LaunchOutcome::Started { terminal } => {
                    println!(
                        "Started terminal {terminal} in {}",
                        r.session.panel.as_str()
                    )
                }
                cate_protocol::terminal_rpc::LaunchOutcome::Rejected { reason } => {
                    eprintln!("cate: launch rejected ({reason:?})")
                }
            },
            Self::Stopped(r) => match r.outcome {
                cate_protocol::terminal_rpc::StopOutcome::Stopped { .. } => {
                    println!("Stopped terminal {}", r.session.panel.as_str())
                }
                cate_protocol::terminal_rpc::StopOutcome::NoProcess => println!("No process"),
                cate_protocol::terminal_rpc::StopOutcome::Pending => {
                    eprintln!(
                        "cate: stop pending for {} generation {}; joined exit is unconfirmed",
                        r.session.panel.as_str(),
                        r.session.generation
                    )
                }
                cate_protocol::terminal_rpc::StopOutcome::DiscardRequired => {
                    eprintln!("cate: live terminal work requires --discard")
                }
            },
            Self::Terminal(r) => match &r.selection.resolution {
                api::PanelResolution::Rejected { rejection } => rejected(rejection),
                api::PanelResolution::Resolved { panel: p, .. } => {
                    panel(p);
                    if let Some(state) = &r.session {
                        println!("{:?}", state.state);
                    }
                    if let Some(native) = &r.native {
                        println!("{}x{}", native.size.rows, native.size.cols);
                    }
                }
            },
            Self::TerminalText(r) => match (&r.selection.resolution, &r.text) {
                (api::PanelResolution::Rejected { rejection }, _) => rejected(rejection),
                (_, Some(text)) => println!("{}", text.text),
                (_, None) => {}
            },
            Self::EditorOpened(r) => println!("{}", r.panel.as_str()),
            Self::EditorActive(r) => println!(
                "panelId   {}\nfilePath  {}\ndirty     {}",
                r.panel.as_str(),
                r.file.as_deref().unwrap_or("null"),
                r.dirty
            ),
            Self::ControlCursor(r) => println!("{}", r.sequence),
            Self::Control(r) => match &r.outcome {
                api::ControlOutcome::Completed {
                    outcome: cate_protocol::terminal_rpc::TerminalOutcome::Resized,
                } => println!("Resized"),
                _ => eprintln!("cate: terminal operation rejected"),
            },
            Self::Typed(panel) => println!("panelId  {}", panel.as_str()),
            Self::PanelList(rows) => println!("{}", panel::table(rows)),
            Self::PanelTarget(target) => println!(
                "{}",
                target
                    .as_ref()
                    .map_or("(no panel selected)", |panel| panel.as_str())
            ),
            Self::PanelCleared => println!("ok"),
            Self::PanelCreated(r) => println!("{}", r.panel.as_str()),
            Self::PanelsClosed(r) => {
                let ids: Vec<_> = r.panels.iter().map(|panel| panel.as_str()).collect();
                println!("panelIds  {}", ids.join(", "));
            }
            Self::PanelTitled(r) => {
                println!("panelId  {}\ntitle    {}", r.panel.as_str(), r.title);
            }
            Self::NoteNamed(r) => println!("noteId  {}", r.note.as_str()),
            Self::NoteList(rows) => println!("{}", canvas::note_table(rows)),
            Self::CanvasSkillNamed(r) => println!("skillId  {}", r.skill.as_str()),
            Self::CanvasSkillList(rows) => println!("{}", canvas::skill_table(rows)),
            Self::AreaList(rows) => println!("{}", canvas::area_table(rows)),
            Self::BrowserTabs(r) => {
                self.news();
                match &r.outcome {
                    api::BrowserTabsOutcome::Listed {
                        panel: p,
                        active_tab,
                        tabs,
                        ..
                    } => {
                        panel(p);
                        for tab in tabs {
                            let title: String = tab
                                .title
                                .as_deref()
                                .unwrap_or_default()
                                .chars()
                                .map(|c| if c.is_control() { ' ' } else { c })
                                .collect();
                            let opener = match &tab.opener {
                                None => "person".into(),
                                Some(BrowserTabOpener::Page(page)) => format!("page in t{page}"),
                                Some(BrowserTabOpener::Caller(caller)) => {
                                    match *caller == r.caller.panel {
                                        true => "you".into(),
                                        false => "agent".into(),
                                    }
                                }
                            };
                            println!(
                                "{}t{}\t{}\t{}\t{opener}",
                                if tab.id == *active_tab { "*" } else { " " },
                                tab.id,
                                tab.url,
                                title
                            );
                        }
                    }
                    api::BrowserTabsOutcome::Rejected { rejection } => rejected(rejection),
                }
            }
            Self::BrowserEdit(r) => {
                self.news();
                match &r.outcome {
                    api::BrowserEditOutcome::Applied {
                        panel: p,
                        tab,
                        tabs,
                        closed,
                        ..
                    } => {
                        panel(p);
                        if let Some(closed) = closed {
                            let closed: Vec<_> =
                                closed.iter().map(|tab| format!("t{tab}")).collect();
                            match closed.is_empty() {
                                true => println!("closed: none"),
                                false => println!("closed: {}", closed.join(", ")),
                            }
                            return;
                        }
                        match tabs.iter().find(|stored| stored.id == *tab) {
                            Some(stored) => println!(
                                "t{}\t{}\tnavigation {} recorded; the driving client loads it",
                                stored.id, stored.url, stored.navigation
                            ),
                            None => println!("t{tab}\tclosed"),
                        }
                    }
                    api::BrowserEditOutcome::Refused { panel: p, reason } => {
                        eprintln!(
                            "cate: Browser panel {} refused the edit ({reason:?})",
                            p.id.as_str()
                        );
                    }
                    api::BrowserEditOutcome::Rejected { rejection } => rejected(rejection),
                }
            }
            Self::BrowserDrive(r) => {
                self.news();
                match &r.outcome {
                    api::BrowserDriveOutcome::Done {
                        result: Some(result),
                        ..
                    } => {
                        if let Err(error) = browser_page::print_result(result, &store_output) {
                            eprintln!("cate: {error}");
                        }
                    }
                    api::BrowserDriveOutcome::Done {
                        panel: p,
                        tab,
                        navigation,
                        result: None,
                        ..
                    } => {
                        panel(p);
                        println!("t{tab}\tnavigation {navigation}\tthe page accepted the input");
                    }
                    api::BrowserDriveOutcome::Failed {
                        panel: p,
                        tab,
                        message,
                    } => {
                        eprintln!(
                            "cate: Browser panel {} tab t{tab}: {message}",
                            p.id.as_str()
                        );
                    }
                    api::BrowserDriveOutcome::Refused {
                        panel: p,
                        tab,
                        reason,
                    } => {
                        eprintln!(
                            "cate: Browser panel {} tab t{tab} did not run the operation ({})",
                            p.id.as_str(),
                            match reason {
                                api::BrowserDriveRefusal::NoDriver => "no client shows the tab",
                                api::BrowserDriveRefusal::Stale => "the tab changed first",
                                api::BrowserDriveRefusal::LeaseMoved =>
                                    "another client took over the tab",
                                api::BrowserDriveRefusal::NoRenderer => "the page is not running",
                                api::BrowserDriveRefusal::Refused =>
                                    "the page refused it or the point is outside the viewport",
                                api::BrowserDriveRefusal::Timeout =>
                                    "the driving client did not answer",
                            }
                        );
                    }
                    api::BrowserDriveOutcome::Rejected { rejection } => rejected(rejection),
                }
            }
            Self::Acted {
                receipt,
                action,
                seen,
            } => {
                let print = |result: &PageResult| {
                    if let Err(error) = browser_page::print_result(result, &store_output) {
                        eprintln!("cate: {error}");
                    }
                };
                // Where the receipt is not printed, its news still is.
                let quiet = match (receipt.as_ref(), action) {
                    (Self::BrowserDrive(reply), Some(_)) => {
                        matches!(reply.outcome, api::BrowserDriveOutcome::Done { .. })
                    }
                    (Self::BrowserDrive(_), None) => seen.is_some(),
                    _ => false,
                };
                if quiet {
                    receipt.news();
                }
                match (receipt.as_ref(), action) {
                    (Self::BrowserDrive(reply), Some((name, status))) => match &reply.outcome {
                        api::BrowserDriveOutcome::Done { result, .. } => {
                            println!("{name}: {status}");
                            result.iter().for_each(print);
                        }
                        _ => receipt.text(),
                    },
                    (Self::BrowserDrive(_), None) if seen.is_some() => {}
                    _ => receipt.text(),
                }
                seen.iter().for_each(print);
            }
            Self::BrowserDrives(replies) => {
                for reply in replies {
                    Self::BrowserDrive(reply.clone()).text();
                }
            }
        }
    }
}
impl Output {
    /// What happened to the tabs since the caller's last command.
    fn news(&self) {
        let notices = match self {
            Self::BrowserTabs(reply) => &reply.notices,
            Self::BrowserEdit(reply) => &reply.notices,
            Self::BrowserDrive(reply) => &reply.notices,
            _ => return,
        };
        notices.iter().for_each(|notice| println!("{notice}"));
    }
}
fn prompt_state(state: cate_protocol::agent_rpc::PromptState) -> &'static str {
    use cate_protocol::agent_rpc::PromptState;
    match state {
        PromptState::Queued => "queued",
        PromptState::Sending => "sending",
        PromptState::AwaitingConsumption => "awaiting consumption",
        PromptState::Failed => "failed",
    }
}

fn json_arg() -> Arg {
    Arg::new("json")
        .long("json")
        .action(ArgAction::SetTrue)
        .help("Print the reply as JSON")
}

/// Exit status for a shell without the Cate caller environment, as in legacy.
const EXIT_ENVIRONMENT: u8 = 3;

/// Help fits the terminal between 60 and 100 columns like legacy, and 80
/// columns when the output is not a terminal and `COLUMNS` is unset.
fn help_width(root: Command) -> Command {
    use std::io::IsTerminal;
    let columns = std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|columns| *columns > 0);
    match columns {
        Some(columns) => root.term_width(columns.clamp(60, 100)),
        None if std::io::stdout().is_terminal() => root.max_term_width(100),
        None => root.term_width(80),
    }
}

#[cfg(unix)]
fn serve_command() -> Command {
    serve::command()
}
#[cfg(not(unix))]
fn serve_command() -> Command {
    Command::new("serve").about("Serve a workspace (not available on this platform)")
}

/// A command of two words (`note add`) as its parent and its own name.
fn nested(words: &'static str) -> (Option<&'static str>, &'static str) {
    match words.split_once(' ') {
        Some((parent, action)) => (Some(parent), action),
        None => (None, words),
    }
}

fn commands() -> Command {
    let mut root = Command::new("cate")
        .version(cate_model::PRODUCT_VERSION)
        .about("Cate workspace CLI")
        .subcommand_required(true)
        .subcommand(Command::new(AGENT_HOOK_COMMAND).hide(true))
        .subcommand(
            Command::new(cate_protocol::api::VERSION)
                .about("Show versions without connecting")
                .arg(json_arg()),
        )
        .subcommand(serve_command());
    let mut groups = BTreeMap::new();
    // Commands of three words, such as `browser tab list`.
    for spec in api::COMMANDS {
        let group = groups
            .remove(spec.words[0])
            .unwrap_or_else(|| Command::new(spec.words[0]).subcommand_required(true));
        let (parent, action) = nested(spec.words[1]);
        let mut command = Command::new(action).about(spec.help).arg(json_arg());
        match spec.arguments {
            arguments @ (api::ApiArguments::BrowserClick
            | api::ApiArguments::BrowserSnapshot
            | api::ApiArguments::BrowserFind
            | api::ApiArguments::BrowserFill
            | api::ApiArguments::BrowserLogin
            | api::ApiArguments::BrowserSignup
            | api::ApiArguments::BrowserAttribute
            | api::ApiArguments::BrowserWait
            | api::ApiArguments::BrowserSelectText
            | api::ApiArguments::BrowserScreenshot
            | api::ApiArguments::BrowserHover
            | api::ApiArguments::BrowserCheck
            | api::ApiArguments::BrowserSelect
            | api::ApiArguments::BrowserPress
            | api::ApiArguments::BrowserScroll
            | api::ApiArguments::BrowserDrag
            | api::ApiArguments::BrowserUpload
            | api::ApiArguments::BrowserDialog
            | api::ApiArguments::BrowserConsole
            | api::ApiArguments::BrowserNetwork
            | api::ApiArguments::BrowserViewport
            | api::ApiArguments::BrowserResize
            | api::ApiArguments::BrowserDownload
            | api::ApiArguments::BrowserDownloads) => {
                command = browser_page::arguments(command, arguments);
                if !matches!(
                    arguments,
                    api::ApiArguments::BrowserViewport | api::ApiArguments::BrowserResize
                ) {
                    command = command.arg(shown_tab_argument());
                }
            }
            api::ApiArguments::AgentPrompts
            | api::ApiArguments::AgentInterrupt
            | api::ApiArguments::AgentRead
            | api::ApiArguments::AgentWithdraw => {
                let panel = Arg::new(api::AGENT_PANEL_ARG)
                    .long(api::AGENT_PANEL_ARG)
                    .value_name("PANEL")
                    .help("Agent panel ID or unique prefix");
                let positional_panel = Arg::new("panel-id")
                    .value_name("PANEL")
                    .required_unless_present(api::AGENT_PANEL_ARG)
                    .conflicts_with(api::AGENT_PANEL_ARG);
                command = command.arg(panel);
                if spec.arguments != api::ApiArguments::AgentWithdraw {
                    command = command.arg(positional_panel);
                } else {
                    command = command
                        .override_usage("cate agent withdraw [--json] <PANEL> <PROMPT_ID>\n       cate agent withdraw [--json] --panel <PANEL> <PROMPT_ID>")
                        .arg(Arg::new("withdraw-words").value_name("PANEL_OR_PROMPT_ID").num_args(1..=2).required(true));
                }
            }
            api::ApiArguments::AgentStart => {
                let agents = cate_model::AgentProvider::ALL.map(cate_model::AgentProvider::as_str);
                command = command
                    .arg(
                        Arg::new(api::AGENT_ID_ARG)
                            .long(api::AGENT_ID_ARG)
                            .value_name("ID")
                            .value_parser(clap::builder::PossibleValuesParser::new(agents))
                            .help("Agent CLI (default: the first installed one whose Cate integration is on here)"),
                    )
                    .arg(
                        Arg::new(api::AGENT_PANEL_ARG)
                            .long(api::AGENT_PANEL_ARG)
                            .value_name("PANEL")
                            .help("Run in this idle terminal panel instead of a new one (its shell is replaced)"),
                    )
                    .arg(
                        Arg::new(api::AGENT_TITLE_ARG)
                            .long(api::AGENT_TITLE_ARG)
                            .value_name("TITLE")
                            .help("Panel title, at most 80 characters"),
                    )
                    .arg(
                        Arg::new(api::AGENT_WORKTREE_ARG)
                            .long(api::AGENT_WORKTREE_ARG)
                            .value_name("ID")
                            .help("Run in this existing worktree (default: the calling panel's checkout)"),
                    )
                    .arg(
                        Arg::new(api::AGENT_NEW_WORKTREE_ARG)
                            .long(api::AGENT_NEW_WORKTREE_ARG)
                            .value_name("NAME")
                            .conflicts_with(api::AGENT_WORKTREE_ARG)
                            .help("Create a worktree with this name and run in it"),
                    )
                    .arg(
                        Arg::new(api::AGENT_CANVAS_ARG)
                            .long(api::AGENT_CANVAS_ARG)
                            .value_name("PANEL")
                            .help("Place the panel on this canvas panel's canvas (default: next to the calling panel)"),
                    )
                    .arg(
                        Arg::new(api::TEXT_ARG)
                            .value_name("PROMPT")
                            .num_args(1..)
                            .required(true)
                            .help("The first prompt"),
                    );
            }
            api::ApiArguments::AgentTypes => {}
            api::ApiArguments::AgentSend => {
                command = command
                    .override_usage(
                        "cate agent send [--json] [--now] <PANEL> <PROMPT>...\n       cate agent send [--json] [--now] --panel <PANEL> <PROMPT>...",
                    )
                    .arg(Arg::new("now").long("now").action(ArgAction::SetTrue).help(
                        "Do not wait for the turn: interrupt what the agent does and send this next",
                    ))
                    .arg(
                        Arg::new(api::AGENT_PANEL_ARG)
                            .long(api::AGENT_PANEL_ARG)
                            .value_name("ID_OR_PREFIX")
                            .help("Agent panel ID or unique prefix"),
                    )
                    .arg(
                        Arg::new(api::TEXT_ARG)
                            .value_name("PANEL_OR_PROMPT")
                            .num_args(1..)
                            .required(true),
                    );
            }
            api::ApiArguments::NoteList
            | api::ApiArguments::NoteAdd
            | api::ApiArguments::NoteEdit
            | api::ApiArguments::NoteRemove
            | api::ApiArguments::CanvasSkillAdd
            | api::ApiArguments::CanvasSkillList
            | api::ApiArguments::CanvasSkillRemove
            | api::ApiArguments::AreaList => {
                command = canvas::arguments(command, spec.arguments);
            }
            api::ApiArguments::PanelSet
            | api::ApiArguments::PanelClear
            | api::ApiArguments::PanelCreate
            | api::ApiArguments::PanelClose
            | api::ApiArguments::PanelTitle => {
                command = panel::arguments(command, spec.arguments);
            }
            api::ApiArguments::BrowserGoto
            | api::ApiArguments::BrowserOpenTab
            | api::ApiArguments::BrowserSelectTab
            | api::ApiArguments::BrowserCloseTab => {
                command = command.arg(
                    Arg::new(api::TARGET_ARG)
                        .long(api::TARGET_ARG)
                        .value_name("ID_OR_PREFIX")
                        .help("Browser panel ID or unique prefix"),
                );
                let tab = Arg::new(BROWSER_TAB_ARG)
                    .long(BROWSER_TAB_ARG)
                    .value_name("TAB")
                    .value_parser(browser_tab_handle);
                let url = Arg::new(BROWSER_URL_ARG)
                    .value_name("URL")
                    .help("URL or bare host (example.com, localhost:3000)");
                command = match spec.arguments {
                    api::ApiArguments::BrowserGoto => command
                        .arg(url.required(true))
                        .arg(tab.help("Tab to navigate (default: the active one)")),
                    api::ApiArguments::BrowserOpenTab => command.arg(url),
                    api::ApiArguments::BrowserSelectTab => command.arg(
                        tab.long(None::<&str>)
                            .required(true)
                            .help("Tab to make active"),
                    ),
                    _ => command
                        .arg(
                            tab.long(None::<&str>)
                                .help("Tab to close (default: the active one)"),
                        )
                        .arg(
                            Arg::new(BROWSER_MINE_ARG)
                                .long(BROWSER_MINE_ARG)
                                .action(ArgAction::SetTrue)
                                .help("Close every tab you opened with tab new"),
                        ),
                };
            }
            api::ApiArguments::BrowserBack
            | api::ApiArguments::BrowserForward
            | api::ApiArguments::BrowserReload
            | api::ApiArguments::BrowserType => {
                command = command.arg(
                    Arg::new(api::TARGET_ARG)
                        .long(api::TARGET_ARG)
                        .value_name("ID_OR_PREFIX")
                        .help("Browser panel ID or unique prefix"),
                );
                command = match spec.arguments {
                    api::ApiArguments::BrowserType => command.arg(
                        Arg::new(BROWSER_TEXT_ARG)
                            .required(true)
                            .value_name("TEXT")
                            .help("Text for the focused element (use press for Enter or Tab)"),
                    ),
                    _ => command,
                }
                .arg(shown_tab_argument());
            }
            api::ApiArguments::BrowserTabs => {
                command = command.arg(
                    Arg::new(api::TARGET_ARG)
                        .long(api::TARGET_ARG)
                        .value_name("ID_OR_PREFIX")
                        .help("Browser panel ID or unique prefix"),
                );
            }
            api::ApiArguments::LoginStatus => {}
            api::ApiArguments::LoginCapture => {
                command = command
                    .arg(
                        Arg::new(terminal::ENVIRONMENT_PROGRAM_ARG)
                            .long(terminal::ENVIRONMENT_PROGRAM_ARG)
                            .required(true)
                            .value_parser(clap::value_parser!(std::path::PathBuf)),
                    )
                    .arg(
                        Arg::new(terminal::LOGIN_TIMEOUT_ARG)
                            .long(terminal::LOGIN_TIMEOUT_ARG)
                            .default_value("8000")
                            .value_parser(
                                clap::value_parser!(u32)
                                    .range(1..=terminal::MAX_LOGIN_TIMEOUT_MS.into()),
                            ),
                    )
                    .arg(
                        Arg::new(terminal::LOGIN_OPERATION_ARG)
                            .long(terminal::LOGIN_OPERATION_ARG)
                            .value_parser(clap::value_parser!(u64).range(1..)),
                    );
            }
            api::ApiArguments::Continue => {
                command = command
                    .arg(
                        Arg::new(api::TARGET_ARG)
                            .long(api::TARGET_ARG)
                            .value_name("ID_OR_PREFIX")
                            .conflicts_with(api::CONTINUE_REQUEST_ARG),
                    )
                    .arg(
                        Arg::new(api::CONTINUE_REQUEST_ARG)
                            .long(api::CONTINUE_REQUEST_ARG)
                            .value_name("ORIGINAL_REQUEST_JSON"),
                    );
            }
            api::ApiArguments::ShellProfile => {}
            api::ApiArguments::Shell => {
                command = command
                    .arg(
                        Arg::new(api::TARGET_ARG)
                            .long(api::TARGET_ARG)
                            .value_name("ID_OR_PREFIX"),
                    )
                    .arg(
                        Arg::new(api::HISTORY_ARG)
                            .long(api::HISTORY_ARG)
                            .default_value("256")
                            .value_parser(clap::value_parser!(u16).range(
                                0..=i64::from(cate_protocol::terminal_screen::MAX_HISTORY_OFFSET),
                            )),
                    )
                    .arg(
                        Arg::new(api::ROWS_ARG)
                            .long(api::ROWS_ARG)
                            .default_value("24")
                            .value_parser(clap::value_parser!(u16).range(1..)),
                    )
                    .arg(
                        Arg::new(api::COLS_ARG)
                            .long(api::COLS_ARG)
                            .default_value("80")
                            .value_parser(clap::value_parser!(u16).range(1..)),
                    );
            }
            api::ApiArguments::Prepare | api::ApiArguments::Launch | api::ApiArguments::Stop => {
                command = command.arg(
                    Arg::new(api::TARGET_ARG)
                        .long(api::TARGET_ARG)
                        .value_name("ID_OR_PREFIX"),
                );
                if spec.arguments == api::ApiArguments::Launch {
                    command = command
                        .arg(
                            Arg::new(api::PROGRAM_ARG)
                                .long(api::PROGRAM_ARG)
                                .required(true)
                                .value_parser(clap::value_parser!(std::path::PathBuf)),
                        )
                        .arg(
                            Arg::new(api::ARG_ARG)
                                .long(api::ARG_ARG)
                                .action(ArgAction::Append)
                                .allow_hyphen_values(true),
                        )
                        .arg(
                            Arg::new(api::ENV_ARG)
                                .long(api::ENV_ARG)
                                .action(ArgAction::Append)
                                .value_name("NAME=VALUE"),
                        )
                        .arg(
                            Arg::new(api::HISTORY_ARG)
                                .long(api::HISTORY_ARG)
                                .default_value("256")
                                .value_parser(clap::value_parser!(u16).range(
                                    0..=i64::from(
                                        cate_protocol::terminal_screen::MAX_HISTORY_OFFSET,
                                    ),
                                )),
                        )
                        .arg(
                            Arg::new(api::ROWS_ARG)
                                .long(api::ROWS_ARG)
                                .default_value("24")
                                .value_parser(clap::value_parser!(u16).range(1..)),
                        )
                        .arg(
                            Arg::new(api::COLS_ARG)
                                .long(api::COLS_ARG)
                                .default_value("80")
                                .value_parser(clap::value_parser!(u16).range(1..)),
                        );
                } else if spec.arguments == api::ApiArguments::Stop {
                    command = command.arg(
                        Arg::new(api::DISCARD_ARG)
                            .long(api::DISCARD_ARG)
                            .action(ArgAction::SetTrue),
                    );
                }
            }
            api::ApiArguments::AgentWait => {
                command = command
                    .arg(
                        Arg::new(api::AGENT_WAIT_TIMEOUT_ARG)
                            .long(api::AGENT_WAIT_TIMEOUT_ARG)
                            .value_name("MS")
                            .default_value(api::AGENT_WAIT_DEFAULT_MS)
                            .value_parser(clap::value_parser!(u32).range(
                                i64::from(api::AGENT_WAIT_MIN_MS)
                                    ..=i64::from(api::AGENT_WAIT_MAX_MS),
                            )),
                    )
                    .arg(
                        Arg::new("agent-panels")
                            .value_name("PANEL")
                            .help("Panel IDs or unique prefixes. Defaults to every live agent")
                            .num_args(1..=cate_protocol::terminal_rpc::MAX_SESSIONS),
                    );
            }
            api::ApiArguments::TerminalRead => {
                command = command
                    .arg(
                        Arg::new(api::TARGET_ARG)
                            .long(api::TARGET_ARG)
                            .value_name("ID_OR_PREFIX")
                            .help("Target terminal panel (id or unique prefix)"),
                    )
                    .arg(
                        Arg::new(api::LINES_ARG)
                            .long(api::LINES_ARG)
                            .value_name("LINES")
                            .value_parser(clap::value_parser!(u32).range(1..))
                            .help("Print only the last <LINES> lines"),
                    );
            }
            api::ApiArguments::TerminalType | api::ApiArguments::TerminalPress => {
                command = terminal_input::arguments(command, spec.arguments);
            }
            api::ApiArguments::EditorActive => {
                command = command.arg(
                    Arg::new(api::TARGET_ARG)
                        .long(api::TARGET_ARG)
                        .value_name("PANEL")
                        .help("Editor panel: id or unique prefix"),
                );
            }
            api::ApiArguments::EditorOpen => {
                let position = |name: &'static str, help: &'static str| {
                    Arg::new(name)
                        .long(name)
                        .value_name(if name == api::EDITOR_LINE_ARG {
                            "LINE"
                        } else {
                            "COLUMN"
                        })
                        .value_parser(clap::value_parser!(u32).range(1..))
                        .help(help)
                };
                command = command
                    .arg(
                        Arg::new(api::EDITOR_PATH_ARG)
                            .value_name("PATH[:LINE[:COLUMN]]")
                            .required(true)
                            .help("File to open, relative to this directory"),
                    )
                    .arg(position(api::EDITOR_LINE_ARG, "Reveal this line"))
                    .arg(position(api::EDITOR_COLUMN_ARG, "Reveal this column"));
            }
            api::ApiArguments::None | api::ApiArguments::AgentList => {}
            api::ApiArguments::TerminalCursor => {}
            api::ApiArguments::TerminalResolve | api::ApiArguments::Resize => {
                command = command.arg(
                    Arg::new(api::TARGET_ARG)
                        .long(api::TARGET_ARG)
                        .value_name("ID_OR_PREFIX"),
                );
                if spec.arguments == api::ApiArguments::Resize {
                    command = command
                        .arg(
                            Arg::new(api::ROWS_ARG)
                                .long(api::ROWS_ARG)
                                .required(true)
                                .value_parser(clap::value_parser!(u16).range(1..)),
                        )
                        .arg(
                            Arg::new(api::COLS_ARG)
                                .long(api::COLS_ARG)
                                .required(true)
                                .value_parser(clap::value_parser!(u16).range(1..)),
                        );
                }
            }
        }
        let group = match parent {
            None => group.subcommand(command),
            Some(parent) if group.find_subcommand(parent).is_some() => {
                group.mut_subcommand(parent, |parent| parent.subcommand(command))
            }
            Some(parent) => {
                let parent = Command::new(parent).subcommand_required(true);
                group.subcommand(parent.subcommand(command))
            }
        };
        groups.insert(spec.words[0], group);
    }
    if let Some(canvas) = groups.remove("canvas") {
        groups.insert("canvas", canvas.about(api::CANVAS_HELP));
    }
    for group in groups.into_values() {
        root = root.subcommand(group);
    }
    help_width(root)
}

/// A tab as `tab list` prints it (`t2`) or its bare number.
/// `--tab` of the commands that work on the page.
fn shown_tab_argument() -> Arg {
    Arg::new(BROWSER_TAB_ARG)
        .long(BROWSER_TAB_ARG)
        .value_name("TAB")
        .value_parser(browser_tab_handle)
        .help("Fail if the panel does not show this tab")
}

fn browser_tab_handle(value: &str) -> Result<u64, String> {
    value
        .strip_prefix('t')
        .unwrap_or(value)
        .parse::<u64>()
        .ok()
        .filter(|tab| *tab != 0)
        .ok_or_else(|| format!("{value} is not a tab handle like t2"))
}

fn sent_note(state: api::PromptSent) -> &'static str {
    match state {
        api::PromptSent::Sent => "sent: the agent takes it now.",
        api::PromptSent::Interrupting => {
            "interrupting: what the agent does now is stopped, then it takes this."
        }
        api::PromptSent::Queued => {
            "queued: the agent has NOT seen it. It runs as a turn of its own once the agent is done with what it does now. If it cannot wait, withdraw it and send it with --now, which interrupts the agent."
        }
    }
}

fn main() -> ExitCode {
    let mut words = std::env::args_os().skip(1);
    if words
        .next()
        .is_some_and(|word| word == CODEX_BRIDGE_COMMAND)
    {
        #[cfg(unix)]
        return codex_bridge::run(words.collect());
        #[cfg(not(unix))]
        {
            eprintln!("cate: following Codex is not available on this platform");
            return ExitCode::FAILURE;
        }
    }
    let args = commands().get_matches();
    let (name, matches) = args.subcommand().expect("required command");
    if name == AGENT_HOOK_COMMAND {
        return match relay_agent_hook() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("cate: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if name == cate_protocol::api::VERSION {
        if matches.get_flag("json") {
            let mut metadata = serde_json::json!(cate_protocol::VersionInfo::default());
            metadata["artifact"] = cate_protocol::CLI_ARTIFACT.into();
            println!("{metadata}");
        } else {
            println!(
                "cate {} ({} compatibility {})",
                cate_model::PRODUCT_VERSION,
                cate_protocol::PROTOCOL_NAME,
                cate_protocol::COMPATIBILITY_VERSION
            );
        }
        return ExitCode::SUCCESS;
    }
    if name == "serve" {
        #[cfg(unix)]
        return serve::run(matches);
        #[cfg(not(unix))]
        {
            eprintln!("cate serve: serving a workspace is not available on this platform");
            return ExitCode::FAILURE;
        }
    }
    let (action, args) = matches.subcommand().expect("required action");
    let (parent, (action, args)) = match args.subcommand() {
        Some(nested) => (Some(action), nested),
        None => (None, (action, args)),
    };
    let spec = api::COMMANDS
        .iter()
        .find(|c| c.words[0] == name && nested(c.words[1]) == (parent, action))
        .expect("declared command");
    let input = match spec.arguments {
        arguments @ (api::ApiArguments::BrowserClick
        | api::ApiArguments::BrowserSnapshot
        | api::ApiArguments::BrowserFind
        | api::ApiArguments::BrowserFill
        | api::ApiArguments::BrowserLogin
        | api::ApiArguments::BrowserSignup
        | api::ApiArguments::BrowserAttribute
        | api::ApiArguments::BrowserWait
        | api::ApiArguments::BrowserSelectText
        | api::ApiArguments::BrowserScreenshot
        | api::ApiArguments::BrowserHover
        | api::ApiArguments::BrowserCheck
        | api::ApiArguments::BrowserSelect
        | api::ApiArguments::BrowserPress
        | api::ApiArguments::BrowserScroll
        | api::ApiArguments::BrowserDrag
        | api::ApiArguments::BrowserUpload
        | api::ApiArguments::BrowserDialog
        | api::ApiArguments::BrowserConsole
        | api::ApiArguments::BrowserNetwork
        | api::ApiArguments::BrowserDownload
        | api::ApiArguments::BrowserDownloads) => {
            let actions = match browser_page::actions(args, arguments) {
                Ok(actions) => actions,
                Err(problem) => {
                    eprintln!("cate: {problem}");
                    return ExitCode::FAILURE;
                }
            };
            let target = args.get_one::<String>(api::TARGET_ARG).cloned();
            // Viewport and resize declare no tab.
            let tab = args.get_one::<u64>(BROWSER_TAB_ARG).copied();
            let mut requests: Vec<_> = actions
                .into_iter()
                .map(|action| api::BrowserDriveRequest {
                    target: target.clone(),
                    tab,
                    action,
                })
                .collect();
            if !requests.iter().all(api::BrowserDriveRequest::valid) {
                eprintln!(
                    "cate: invalid target selector, element id, locator (1 to 512 bytes), text or timeout"
                );
                return ExitCode::FAILURE;
            }
            match requests.len() {
                1 => Input::BrowserDrive(requests.remove(0)),
                _ => Input::BrowserDrives(requests),
            }
        }
        arguments @ (api::ApiArguments::BrowserViewport | api::ApiArguments::BrowserResize) => {
            let edit = match arguments {
                api::ApiArguments::BrowserResize => browser_page::resize(args),
                _ => browser_page::viewport(args),
            };
            let request = match edit {
                Ok(action) => api::BrowserEditRequest {
                    target: args.get_one::<String>(api::TARGET_ARG).cloned(),
                    action,
                },
                Err(problem) => {
                    eprintln!("cate: {problem}");
                    return ExitCode::FAILURE;
                }
            };
            if !request.valid() {
                eprintln!("cate: invalid target selector or size");
                return ExitCode::FAILURE;
            }
            Input::BrowserEdit(request)
        }
        api::ApiArguments::AgentList => Input::AgentList,
        api::ApiArguments::AgentTypes => Input::AgentTypes,
        api::ApiArguments::AgentStart => {
            let worktree_id = match args.get_one::<String>(api::AGENT_WORKTREE_ARG) {
                Some(id) => match cate_model::WorktreeId::new(id.clone()) {
                    Ok(id) => Some(id),
                    Err(_) => {
                        eprintln!("cate: invalid worktree ID");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let request = api::AgentStartRequest {
                prompt: args
                    .get_many::<String>(api::TEXT_ARG)
                    .expect("required prompt words")
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" "),
                agent_id: args.get_one::<String>(api::AGENT_ID_ARG).map(|id| {
                    serde_json::from_value(serde_json::Value::String(id.clone()))
                        .expect("declared agent ID")
                }),
                terminal_panel_id: args.get_one::<String>(api::AGENT_PANEL_ARG).cloned(),
                title: args.get_one::<String>(api::AGENT_TITLE_ARG).cloned(),
                worktree_id,
                new_worktree: args.get_one::<String>(api::AGENT_NEW_WORKTREE_ARG).cloned(),
                canvas_panel_id: args.get_one::<String>(api::AGENT_CANVAS_ARG).cloned(),
                position: None,
            };
            if !request.valid() {
                eprintln!(
                    "cate: specify a nonempty prompt of at most {} bytes, a title of at most {} characters, valid panels and a worktree name",
                    api::MAX_AGENT_START_PROMPT_BYTES,
                    api::MAX_AGENT_START_TITLE_CHARS
                );
                return ExitCode::FAILURE;
            }
            Input::AgentStart(request)
        }
        api::ApiArguments::AgentWait => {
            let request = api::AgentWaitRequest {
                panels: args
                    .get_many::<String>("agent-panels")
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect(),
                timeout_ms: *args
                    .get_one::<u32>(api::AGENT_WAIT_TIMEOUT_ARG)
                    .expect("defaulted wait timeout"),
            };
            if !request.valid() {
                eprintln!("cate: invalid agent panel ID or prefix");
                return ExitCode::FAILURE;
            }
            Input::AgentWait(request)
        }
        api::ApiArguments::AgentPrompts
        | api::ApiArguments::AgentInterrupt
        | api::ApiArguments::AgentRead => {
            let target_panel_id = args
                .get_one::<String>(api::AGENT_PANEL_ARG)
                .or_else(|| args.get_one::<String>("panel-id"))
                .expect("required panel")
                .clone();
            if !api::valid_selector(&target_panel_id) {
                eprintln!("cate: invalid agent panel ID or prefix");
                return ExitCode::FAILURE;
            }
            let request = api::AgentPromptTarget { target_panel_id };
            match spec.arguments {
                api::ApiArguments::AgentPrompts => Input::AgentPrompts(request),
                api::ApiArguments::AgentInterrupt => Input::AgentInterrupt(request),
                _ => Input::AgentRead(request),
            }
        }
        api::ApiArguments::AgentWithdraw => {
            let mut words = args
                .get_many::<String>("withdraw-words")
                .expect("required withdrawal arguments");
            let target_panel_id = args
                .get_one::<String>(api::AGENT_PANEL_ARG)
                .unwrap_or_else(|| words.next().expect("required panel"))
                .clone();
            let prompt_id = words.next().and_then(|word| word.parse().ok());
            let Some(prompt_id) = prompt_id
                .filter(|_| words.next().is_none() && api::valid_selector(&target_panel_id))
            else {
                eprintln!(
                    "cate: specify an agent panel and prompt ID from cate agent send or cate agent prompts"
                );
                return ExitCode::FAILURE;
            };
            Input::AgentWithdraw(api::AgentPromptWithdraw {
                target_panel_id,
                prompt_id,
            })
        }
        api::ApiArguments::AgentSend => {
            let mut words = args
                .get_many::<String>(api::TEXT_ARG)
                .expect("required prompt words")
                .cloned();
            let target_panel_id = args
                .get_one::<String>(api::AGENT_PANEL_ARG)
                .cloned()
                .unwrap_or_else(|| words.next().expect("required panel"));
            let request = api::AgentPromptSend {
                target_panel_id,
                prompt: words.collect::<Vec<_>>().join(" "),
                now: args.get_flag("now"),
            };
            if !request.valid() {
                eprintln!(
                    "cate: specify a valid agent panel and nonempty prompt of at most {} bytes",
                    cate_protocol::agent_rpc::MAX_PROMPT_BYTES
                );
                return ExitCode::FAILURE;
            }
            Input::AgentSend(request)
        }
        api::ApiArguments::BrowserGoto
        | api::ApiArguments::BrowserOpenTab
        | api::ApiArguments::BrowserSelectTab
        | api::ApiArguments::BrowserCloseTab => {
            // Each subcommand declares only its own arguments; reading an
            // undeclared id panics in clap, so read per subcommand.
            let address = || match args.get_one::<String>(BROWSER_URL_ARG) {
                Some(input) => match api::browser_address(input) {
                    Some(url) => Ok(Some(url)),
                    None => Err(()),
                },
                None => Ok(None),
            };
            let tab = || args.get_one::<u64>(BROWSER_TAB_ARG).copied();
            let action = match spec.arguments {
                api::ApiArguments::BrowserGoto | api::ApiArguments::BrowserOpenTab => {
                    let Ok(url) = address() else {
                        eprintln!("cate: specify an http(s) URL or host without credentials");
                        return ExitCode::FAILURE;
                    };
                    if spec.arguments == api::ApiArguments::BrowserGoto {
                        api::BrowserEditAction::Goto {
                            url: url.expect("required URL"),
                            tab: tab(),
                        }
                    } else {
                        api::BrowserEditAction::OpenTab { url }
                    }
                }
                api::ApiArguments::BrowserSelectTab => api::BrowserEditAction::SelectTab {
                    tab: tab().expect("required tab"),
                },
                _ if args.get_flag(BROWSER_MINE_ARG) => {
                    if tab().is_some() {
                        eprintln!(
                            "cate: browser-close-tab-or-mine: name a tab or pass --mine, not both"
                        );
                        return ExitCode::FAILURE;
                    }
                    api::BrowserEditAction::CloseOwnTabs
                }
                _ => api::BrowserEditAction::CloseTab { tab: tab() },
            };
            let request = api::BrowserEditRequest {
                target: args.get_one::<String>(api::TARGET_ARG).cloned(),
                action,
            };
            if !request.valid() {
                eprintln!("cate: invalid target selector");
                return ExitCode::FAILURE;
            }
            Input::BrowserEdit(request)
        }
        api::ApiArguments::BrowserBack
        | api::ApiArguments::BrowserForward
        | api::ApiArguments::BrowserReload
        | api::ApiArguments::BrowserType => {
            let action = match spec.arguments {
                api::ApiArguments::BrowserBack => PageAction::Back,
                api::ApiArguments::BrowserForward => PageAction::Forward,
                api::ApiArguments::BrowserReload => PageAction::Reload,
                _ => PageAction::Type {
                    text: args
                        .get_one::<String>(BROWSER_TEXT_ARG)
                        .expect("required text")
                        .clone(),
                },
            };
            let request = api::BrowserDriveRequest {
                target: args.get_one::<String>(api::TARGET_ARG).cloned(),
                tab: args.get_one::<u64>(BROWSER_TAB_ARG).copied(),
                action,
            };
            if !request.valid() {
                eprintln!(
                    "cate: invalid target selector or text (1 to 4096 bytes, no control characters)"
                );
                return ExitCode::FAILURE;
            }
            Input::BrowserDrive(request)
        }
        api::ApiArguments::BrowserTabs => {
            let request = api::BrowserTabsRequest {
                target: args.get_one::<String>(api::TARGET_ARG).cloned(),
            };
            if !request.valid() {
                eprintln!("cate: invalid target selector");
                return ExitCode::FAILURE;
            }
            Input::BrowserTabs(request)
        }
        api::ApiArguments::LoginStatus => Input::LoginStatus,
        api::ApiArguments::LoginCapture => {
            let path = args
                .get_one::<std::path::PathBuf>(terminal::ENVIRONMENT_PROGRAM_ARG)
                .expect("environment program");
            let Some(program) = path.to_str() else {
                eprintln!("cate: login capture requires a UTF-8 program path");
                return ExitCode::FAILURE;
            };
            Input::CaptureLogin {
                program: program.to_owned(),
                timeout_ms: *args
                    .get_one::<u32>(terminal::LOGIN_TIMEOUT_ARG)
                    .expect("timeout"),
                operation: args.get_one::<u64>(terminal::LOGIN_OPERATION_ARG).copied(),
            }
        }
        api::ApiArguments::Continue => {
            let selector = args.get_one::<String>(api::TARGET_ARG).cloned();
            if selector.as_ref().is_some_and(|s| !api::valid_selector(s)) {
                eprintln!("cate: invalid terminal selector");
                return ExitCode::FAILURE;
            }
            let request = if let Some(raw) = args.get_one::<String>(api::CONTINUE_REQUEST_ARG) {
                let request = (raw.len() <= 4096)
                    .then(|| serde_json::from_str::<terminal::ContinueShellRequest>(raw).ok())
                    .flatten();
                let Some(request) = request.filter(terminal::ContinueShellRequest::valid) else {
                    eprintln!("cate: invalid original continuation request");
                    return ExitCode::FAILURE;
                };
                Some(Box::new(request))
            } else {
                None
            };
            Input::Continue { selector, request }
        }
        api::ApiArguments::ShellProfile => Input::ShellProfile,
        api::ApiArguments::Shell => {
            let selector = args.get_one::<String>(api::TARGET_ARG).cloned();
            if selector.as_ref().is_some_and(|s| !api::valid_selector(s)) {
                eprintln!("cate: invalid terminal selector");
                return ExitCode::FAILURE;
            }
            Input::Shell(ShellInput {
                selector,
                size: cate_protocol::terminal_screen::Size {
                    rows: *args.get_one::<u16>(api::ROWS_ARG).expect("rows"),
                    cols: *args.get_one::<u16>(api::COLS_ARG).expect("cols"),
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: *args
                    .get_one::<u16>(api::HISTORY_ARG)
                    .expect("history lines"),
            })
        }
        api::ApiArguments::Prepare | api::ApiArguments::Launch | api::ApiArguments::Stop => {
            let selector = args.get_one::<String>(api::TARGET_ARG).cloned();
            if selector.as_ref().is_some_and(|s| !api::valid_selector(s)) {
                eprintln!("cate: invalid terminal selector");
                return ExitCode::FAILURE;
            }
            match spec.arguments {
                api::ApiArguments::Prepare => Input::Prepare(api::TerminalResolve { selector }),
                api::ApiArguments::Stop => Input::Stop {
                    selector,
                    discard: args.get_flag(api::DISCARD_ARG),
                },
                _ => {
                    let program = args
                        .get_one::<std::path::PathBuf>(api::PROGRAM_ARG)
                        .expect(api::PROGRAM_ARG)
                        .clone();
                    if !program.is_absolute()
                        || program
                            .components()
                            .any(|p| p == std::path::Component::ParentDir)
                    {
                        eprintln!(
                            "cate: program must be an absolute path without parent components"
                        );
                        return ExitCode::FAILURE;
                    }
                    #[cfg(unix)]
                    let program = {
                        use std::os::unix::ffi::OsStrExt;
                        cate_protocol::file_rpc::FilePath::UnixBytes(
                            program.as_os_str().as_bytes().to_vec(),
                        )
                    };
                    #[cfg(not(unix))]
                    let program = match program.into_os_string().into_string() {
                        Ok(p) => cate_protocol::file_rpc::FilePath::Utf8(p),
                        Err(_) => {
                            eprintln!("cate: unsupported program path encoding");
                            return ExitCode::FAILURE;
                        }
                    };
                    let mut environment = BTreeMap::new();
                    for entry in args.get_many::<String>(api::ENV_ARG).into_iter().flatten() {
                        let Some((key, value)) = entry.split_once('=') else {
                            eprintln!("cate: environment entries require NAME=VALUE");
                            return ExitCode::FAILURE;
                        };
                        if key.is_empty()
                            || matches!(key, "CATE_SOCKET" | "CATE_TOKEN")
                            || environment
                                .insert(key.to_owned(), value.to_owned())
                                .is_some()
                        {
                            eprintln!("cate: invalid or repeated environment name");
                            return ExitCode::FAILURE;
                        }
                    }
                    Input::Launch(LaunchInput {
                        selector,
                        program,
                        environment,
                        history_lines: *args
                            .get_one::<u16>(api::HISTORY_ARG)
                            .expect("history lines"),
                        args: args
                            .get_many::<String>(api::ARG_ARG)
                            .into_iter()
                            .flatten()
                            .cloned()
                            .collect(),
                        size: cate_protocol::terminal_screen::Size {
                            rows: *args.get_one::<u16>(api::ROWS_ARG).expect("rows"),
                            cols: *args.get_one::<u16>(api::COLS_ARG).expect("cols"),
                            pixel_width: 0,
                            pixel_height: 0,
                        },
                    })
                }
            }
        }
        api::ApiArguments::None if spec.words == api::PANEL_LIST.words => Input::PanelList,
        api::ApiArguments::None => Input::PanelCurrent,
        api::ApiArguments::TerminalRead => {
            let request = api::TerminalReadRequest {
                selector: args.get_one::<String>(api::TARGET_ARG).cloned(),
                lines: args.get_one::<u32>(api::LINES_ARG).copied(),
            };
            if !request.valid() {
                eprintln!("cate: invalid terminal selector");
                return ExitCode::FAILURE;
            }
            Input::Read(request)
        }
        api::ApiArguments::EditorOpen => {
            let written = args
                .get_one::<String>(api::EDITOR_PATH_ARG)
                .expect("required path");
            let mut line = args.get_one::<u32>(api::EDITOR_LINE_ARG).copied();
            let mut column = args.get_one::<u32>(api::EDITOR_COLUMN_ARG).copied();
            let mut file = written.as_str();
            if line.is_none() {
                let (path, split_line, split_column) = api::split_file_target(written);
                file = path;
                line = split_line;
                column = column.or(split_column);
            }
            let Some(request) = editor_request(file, line, column) else {
                eprintln!("cate: specify a file path, and a line before a column");
                return ExitCode::FAILURE;
            };
            Input::EditorOpen(request)
        }
        api::ApiArguments::EditorActive => {
            let request = api::EditorActiveRequest {
                target: args.get_one::<String>(api::TARGET_ARG).cloned(),
            };
            if !request.valid() {
                eprintln!("cate: invalid target selector");
                return ExitCode::FAILURE;
            }
            Input::EditorActive(request)
        }
        api::ApiArguments::TerminalCursor => Input::ControlCursor,
        api::ApiArguments::TerminalResolve
        | api::ApiArguments::TerminalType
        | api::ApiArguments::TerminalPress
        | api::ApiArguments::Resize => {
            let selector = args.get_one::<String>(api::TARGET_ARG).cloned();
            if selector.as_ref().is_some_and(|s| !api::valid_selector(s)) {
                eprintln!("cate: invalid terminal selector");
                return ExitCode::FAILURE;
            }
            match spec.arguments {
                api::ApiArguments::TerminalResolve => {
                    Input::Inspect(api::TerminalResolve { selector })
                }
                api::ApiArguments::TerminalType | api::ApiArguments::TerminalPress => {
                    let bytes = match terminal_input::bytes(args, spec.arguments) {
                        Ok(bytes) => bytes,
                        Err(problem) => {
                            eprintln!("cate: {}: {problem}", spec.name());
                            return ExitCode::FAILURE;
                        }
                    };
                    if bytes.is_empty()
                        || bytes.len() > cate_protocol::terminal_rpc::MAX_INPUT_BYTES
                    {
                        eprintln!("cate: terminal text must contain 1 to 16384 bytes");
                        return ExitCode::FAILURE;
                    }
                    Input::Send { selector, bytes }
                }
                _ => {
                    let size = cate_protocol::terminal_screen::Size {
                        rows: *args.get_one::<u16>(api::ROWS_ARG).expect("rows"),
                        cols: *args.get_one::<u16>(api::COLS_ARG).expect("cols"),
                        pixel_width: 0,
                        pixel_height: 0,
                    };
                    if size.cells().is_none() {
                        eprintln!("cate: invalid terminal size");
                        return ExitCode::FAILURE;
                    }
                    Input::Resize { selector, size }
                }
            }
        }
        api::ApiArguments::NoteList
        | api::ApiArguments::NoteAdd
        | api::ApiArguments::NoteEdit
        | api::ApiArguments::NoteRemove
        | api::ApiArguments::CanvasSkillAdd
        | api::ApiArguments::CanvasSkillList
        | api::ApiArguments::CanvasSkillRemove
        | api::ApiArguments::AreaList => match canvas::input(args, spec.arguments) {
            Some(input) => input,
            None => {
                eprintln!("cate: invalid note id or text");
                return ExitCode::FAILURE;
            }
        },
        api::ApiArguments::PanelSet
        | api::ApiArguments::PanelClear
        | api::ApiArguments::PanelCreate
        | api::ApiArguments::PanelClose
        | api::ApiArguments::PanelTitle => match panel::input(args, spec.arguments) {
            Some(input) => input,
            None => {
                eprintln!("cate: invalid target selector, title, address or file");
                return ExitCode::FAILURE;
            }
        },
    };
    let launch_viewport = match &input {
        Input::Launch(input) => Some((input.size, input.history_lines)),
        Input::Shell(input) => Some((input.size, input.history_lines)),
        _ => None,
    };
    if launch_viewport
        .is_some_and(|(size, history)| !terminal::valid_launch_viewport(size, history))
    {
        eprintln!("cate: terminal size or history exceeds launch limits");
        return ExitCode::FAILURE;
    }
    if let Input::Launch(input) = &input
        && !terminal::valid_launch_command(&input.program, &input.args, &input.environment)
    {
        eprintln!("cate: invalid or over-limit explicit launch");
        return ExitCode::FAILURE;
    }
    if let Some(key) = ["CATE_SOCKET", "CATE_TOKEN"]
        .into_iter()
        .find(|key| std::env::var_os(key).is_none_or(|value| value.is_empty()))
    {
        eprintln!(
            "cate: {key} is missing; run this command in a Cate terminal, or start a workspace here with `cate serve`"
        );
        return ExitCode::from(EXIT_ENVIRONMENT);
    }
    match query(input) {
        Ok(output) => {
            if args.get_flag("json") {
                println!("{}", output.json());
            } else {
                output.text();
            }
            // Beside the result, so stdout stays the value a script takes:
            // agents take a queued prompt for one that runs.
            if let Output::AgentSent(receipt) = &output {
                eprintln!("{}", sent_note(receipt.state));
            }
            if output.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            let inner = error.get_ref();
            if inner.is_some_and(|inner| inner.is::<RejectedWithReason>()) {
                eprintln!("cate: {}: {error}", spec.name());
            } else if inner.is_some_and(|inner| inner.is::<Refused>()) {
                // Legacy EXIT_ENV: the connection, not the request, failed.
                let socket = std::env::var_os("CATE_SOCKET").unwrap_or_default();
                eprintln!(
                    "cate: cannot reach the workspace runtime at {}: unknown or revoked cate token",
                    std::path::Path::new(&socket).display()
                );
                return ExitCode::from(EXIT_ENVIRONMENT);
            } else if inner.is_some_and(|inner| inner.is::<Unreachable>()) {
                eprintln!("cate: {error}");
                return ExitCode::from(EXIT_ENVIRONMENT);
            } else {
                eprintln!("cate: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

/// The runtime closed the caller connection before its first reply: it
/// does not admit this token.
#[derive(Debug)]
struct Refused;
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("runtime refused caller admission or closed the API connection")
    }
}
impl std::error::Error for Refused {}

/// No workspace runtime answers at the caller socket.
#[derive(Debug)]
struct Unreachable(String);
impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Unreachable {}

/// A runtime refusal that says why, printed after the command it refused
/// (legacy `cate: cate.terminal.read: terminal-read-disabled: ...`).
#[derive(Debug)]
struct RejectedWithReason(String);
impl std::fmt::Display for RejectedWithReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for RejectedWithReason {}

/// `cate editor open`'s request: `file` resolved against this directory.
fn editor_request(
    file: &str,
    line: Option<u32>,
    column: Option<u32>,
) -> Option<api::EditorOpenRequest> {
    if file.is_empty() {
        return None;
    }
    let path = std::env::current_dir().ok()?.join(file);
    let path = match path.to_str() {
        Some(path) => cate_protocol::file_rpc::FilePath::Utf8(path.to_owned()),
        #[cfg(unix)]
        None => {
            use std::os::unix::ffi::OsStrExt;
            cate_protocol::file_rpc::FilePath::UnixBytes(path.as_os_str().as_bytes().to_vec())
        }
        #[cfg(not(unix))]
        None => return None,
    };
    let request = api::EditorOpenRequest { path, line, column };
    request.valid().then_some(request)
}

const MAX_HOOK_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Leaves out the old text of a whole file, which Claude Code repeats beside
/// the hunks of an edit: the runtime takes at most 1 MiB in one report.
fn shorten_hook(payload: &mut serde_json::Map<String, serde_json::Value>) {
    if let Some(serde_json::Value::Object(response)) = payload.get_mut("tool_response")
        && response
            .get("structuredPatch")
            .is_some_and(|patch| patch.is_array())
    {
        response.remove("originalFile");
    }
    // A result too long to send is shown by its end.
    if serde_json::to_vec(payload).is_ok_and(|bytes| bytes.len() > cate_protocol::MAX_CONTROL_BYTES)
        && let Some(response) = payload.get_mut("tool_response")
    {
        keep_ends(response);
    }
}

/// Cuts the long texts a result shows to their ends; other fields stay
/// whole, so an input that is too large for another reason is still refused.
fn keep_ends(response: &mut serde_json::Value) {
    const MAX: usize = 4000;
    let cut = |text: &mut String| {
        if text.len() > MAX {
            let mut start = text.len() - MAX;
            while !text.is_char_boundary(start) {
                start += 1;
            }
            text.drain(..start);
        }
    };
    match response {
        serde_json::Value::String(text) => cut(text),
        serde_json::Value::Array(blocks) => blocks.iter_mut().for_each(keep_ends),
        serde_json::Value::Object(fields) => {
            for field in ["stdout", "stderr", "output", "content", "text"] {
                if let Some(value) = fields.get_mut(field) {
                    keep_ends(value);
                }
            }
        }
        _ => {}
    }
}

fn relay_agent_hook() -> std::io::Result<()> {
    use std::io::{self, Read, Write};

    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_HOOK_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let too_large = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "agent hook payload is too large",
        )
    };
    if bytes.len() > MAX_HOOK_INPUT_BYTES {
        return Err(too_large());
    }
    let mut provider = None;
    // An agent Cate started names itself; one typed by hand names none.
    let mut typed = false;
    if let Some(hook) = std::env::var_os("CATE_HOOK_PROVIDER") {
        provider = cate_model::AgentProvider::ALL
            .into_iter()
            .find(|provider| hook == provider.as_str());
        let started = std::env::var_os("CATE_AGENT_PROVIDER").filter(|name| !name.is_empty());
        typed = started.is_none();
        // Only the agent's own hooks count, and the files stay in a project
        // a CLI may also run in outside Cate.
        let outside = ["CATE_SOCKET", "CATE_TOKEN"]
            .iter()
            .any(|name| std::env::var_os(name).is_none());
        if provider.is_none() || started.is_some_and(|started| started != hook) || typed && outside
        {
            return Ok(());
        }
    }
    let mut payload = serde_json::from_slice(&bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "agent hook payload must be a JSON object",
        )
    })?;
    if bytes.len() > cate_protocol::MAX_CONTROL_BYTES {
        shorten_hook(&mut payload);
        if serde_json::to_vec(&payload)?.len() > cate_protocol::MAX_CONTROL_BYTES {
            return Err(too_large());
        }
    }
    let report = api::AgentHookReport { provider, payload };
    let reply = match query(Input::AgentHook(report)) {
        Ok(Output::AgentHook(reply)) => reply,
        Ok(_) => unreachable!("hook requests return hook replies"),
        // A runtime that does not take it must not show as the CLI's error.
        Err(_) if typed => return Ok(()),
        Err(error) => return Err(error),
    };
    if let Some(context) = reply.prompt_context {
        let mut stdout = io::stdout().lock();
        serde_json::to_writer(
            &mut stdout,
            &serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": context
                }
            }),
        )?;
        stdout.flush()?;
    }
    Ok(())
}
/// Where the runtime kept what is too big or binary to print.
fn store_output(name: &str, bytes: &[u8]) -> Result<String, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let request = api::StoreOutputRequest {
        name: name.into(),
        data: STANDARD.encode(bytes),
    };
    match query(Input::StoreOutput(request)) {
        Ok(Output::StoredOutput(stored)) => Ok(stored.path),
        Ok(_) => unreachable!("store requests return a path"),
        Err(error) => Err(error.to_string()),
    }
}
#[cfg(not(unix))]
fn query(_: Input) -> std::io::Result<Output> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "local caller transport is unavailable on this target",
    ))
}
#[cfg(unix)]
fn query(input: Input) -> std::io::Result<Output> {
    native::query(input)
}
#[cfg(unix)]
mod native {
    use super::*;
    use cate_protocol::{
        CallerToken, Compatibility, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
    };
    use cate_transport::{
        Frame, FrameLimits, FrameReader, FrameWriter, LocalClientStream, NegotiatedConnection,
        connect_local,
    };
    use std::{io, path::PathBuf, time::Duration};
    use tokio::{
        io::{ReadHalf, WriteHalf},
        time::{Instant, timeout_at},
    };
    type Reader = FrameReader<ReadHalf<LocalClientStream>>;
    type Writer = FrameWriter<WriteHalf<LocalClientStream>>;
    fn invalid(message: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }
    async fn call<M: RpcMethod>(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        params: &M::Params,
    ) -> io::Result<M::Output> {
        timeout_at(
            Instant::now() + Duration::from_millis(u64::from(M::SPEC.timeout_ms)),
            async {
                for attempt in 1..=8 {
                    *next = next
                        .checked_add(1)
                        .ok_or_else(|| invalid("request IDs exhausted"))?;
                    // The runtime closes a connection whose token it does
                    // not admit before answering the first request.
                    let refused = |error: io::Error| {
                        if *next == 1 {
                            io::Error::new(io::ErrorKind::PermissionDenied, Refused)
                        } else {
                            error
                        }
                    };
                    write.enqueue(&Frame::Control(
                        M::request(*next, params).map_err(|_| invalid("invalid API request"))?,
                    ))?;
                    write.flush().await.map_err(refused)?;
                    let Some(Frame::Control(Message::Response { id, reply })) =
                        read.next_frame().await.map_err(refused)?
                    else {
                        return Err(if *next == 1 {
                            io::Error::new(io::ErrorKind::PermissionDenied, Refused)
                        } else {
                            invalid("runtime closed the API connection")
                        });
                    };
                    if id != *next {
                        return Err(invalid("invalid API response identity"));
                    }
                    match reply {
                        Reply::Error(e)
                            if e.code == RpcErrorCode::ResourceExhausted && attempt < 8 =>
                        {
                            tokio::time::sleep(Duration::from_millis(100)).await
                        }
                        Reply::Error(e)
                            if e.message.is_empty() || e.message == api::UNAVAILABLE_MESSAGE =>
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                format!("API request rejected ({:?})", e.code),
                            ));
                        }
                        Reply::Error(e) => {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                RejectedWithReason(format!(
                                    "{} (API request rejected ({:?}))",
                                    e.message, e.code
                                )),
                            ));
                        }
                        Reply::Ok(value) => {
                            return M::decode_output(value)
                                .map_err(|_| invalid("invalid typed API reply"));
                        }
                    }
                }
                Err(invalid("API retry limit reached"))
            },
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "API request deadline"))?
    }
    async fn panel_list(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
    ) -> io::Result<Output> {
        let mut rows = Vec::new();
        let mut after = None;
        loop {
            let request = api::PanelsRequest {
                after,
                limit: api::MAX_PANELS,
            };
            let reply = call::<api::Panels>(read, write, next, &request).await?;
            if !reply.matches(&request) {
                return Err(invalid("invalid panel page"));
            }
            rows.extend(reply.panels);
            after = reply.next;
            if after.is_none() {
                return Ok(Output::PanelList(rows));
            }
        }
    }
    /// What the page of `panel` shows once an action settled, asked again
    /// while its tab is on the way to another page. The action has happened:
    /// a page that cannot be read is left out, not told as a failure.
    async fn observe(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        panel: String,
        full: bool,
        news: &mut Vec<String>,
    ) -> Option<PageResult> {
        let request = api::BrowserDriveRequest {
            target: Some(panel),
            tab: None,
            action: PageAction::Observe { full },
        };
        let deadline = std::time::Instant::now() + OBSERVE_WAIT;
        loop {
            let reply = call::<api::BrowserDrive>(read, write, next, &request)
                .await
                .ok()
                .filter(|reply| reply.matches(&request))?;
            news.extend(reply.notices);
            match reply.outcome {
                api::BrowserDriveOutcome::Done { result, .. } => return result,
                // A key or a click can open a dialog; it says what to do.
                api::BrowserDriveOutcome::Failed { message, .. }
                    if message.starts_with("browser-dialog-open") =>
                {
                    return Some(PageResult::Text { text: message });
                }
                api::BrowserDriveOutcome::Refused { .. }
                    if std::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                _ => return None,
            }
        }
    }
    async fn select_panel(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        selector: Option<String>,
    ) -> io::Result<Output> {
        let state = call::<api::Target>(read, write, next, &()).await?;
        if !state.valid() {
            return Err(invalid("invalid caller target state"));
        }
        let request = api::TargetChange {
            expected: state.cursor,
            selector,
        };
        let reply = call::<api::ChangeTarget>(read, write, next, &request).await?;
        if !reply.matches(&request) {
            return Err(invalid(
                "invalid target change receipt; inspect cate panel current",
            ));
        }
        match reply.outcome {
            api::TargetOutcome::Rejected { rejection } => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                RejectedWithReason(rejection.message),
            )),
            _ if request.selector.is_none() => Ok(Output::PanelCleared),
            _ => Ok(Output::PanelTarget(reply.state.target)),
        }
    }
    async fn prepare(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        selector: Option<String>,
    ) -> io::Result<api::SessionPreparation> {
        let request = api::TerminalResolve { selector };
        let reply = call::<api::PrepareTerminal>(read, write, next, &request).await?;
        if !reply.matches(&request) {
            return Err(invalid("invalid session preparation"));
        }
        Ok(reply)
    }
    fn initial_palette() -> cate_protocol::terminal_rpc::LaunchPalette {
        cate_protocol::terminal_rpc::LaunchPalette {
            ansi: [
                [0, 0, 0],
                [128, 0, 0],
                [0, 128, 0],
                [128, 128, 0],
                [0, 0, 128],
                [128, 0, 128],
                [0, 128, 128],
                [192, 192, 192],
                [128, 128, 128],
                [255, 0, 0],
                [0, 255, 0],
                [255, 255, 0],
                [0, 0, 255],
                [255, 0, 255],
                [0, 255, 255],
                [255, 255, 255],
            ],
            foreground: [192, 192, 192],
            background: [0, 0, 0],
            cursor: [192, 192, 192],
        }
    }
    async fn capture_login(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        program: String,
        timeout_ms: u32,
        operation: Option<u64>,
    ) -> io::Result<Output> {
        let state = call::<api::LoginStatus>(read, write, next, &()).await?;
        if !state.valid() {
            return Err(invalid("invalid login capture state"));
        }
        if !state.configured {
            return Err(invalid("configure a runtime shell before login capture"));
        }
        let pending = state
            .summary
            .as_ref()
            .is_some_and(|s| s.outcome == terminal::LoginCaptureOutcome::Pending);
        if state.sealed && operation.is_none() {
            return Err(invalid(
                "shell environment is sealed; use --operation only to retry an existing capture receipt",
            ));
        }
        let operation = match operation {
            Some(op) => op,
            None if pending => state.summary.as_ref().expect("pending summary").operation,
            None => state
                .summary
                .as_ref()
                .map_or(Some(1), |s| s.operation.checked_add(1))
                .ok_or_else(|| invalid("capture operations exhausted"))?,
        };
        let request = terminal::LoginCaptureCommand {
            epoch: state.epoch,
            operation,
            environment_program: program,
            timeout_ms,
        };
        if !request.valid() {
            return Err(invalid("invalid login capture command"));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        for attempt in 0..96 {
            let reply=timeout_at(deadline,call::<api::CaptureLogin>(read,write,next,&request)).await
                .map_err(|_|io::Error::new(io::ErrorKind::TimedOut,format!("capture {operation} outcome unknown; inspect terminal login-status")))?
                .map_err(|e|io::Error::new(e.kind(),format!("capture {operation} result unavailable ({e}); inspect terminal login-status")))?;
            if !reply.matches(&request) {
                return Err(invalid(
                    "invalid capture receipt; inspect terminal login-status",
                ));
            }
            if reply.outcome != terminal::LoginCaptureOutcome::Pending
                || attempt == 95
                || Instant::now() + Duration::from_millis(100) >= deadline
            {
                return Ok(Output::LoginSummary(reply));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        unreachable!("bounded capture polling")
    }
    async fn shell(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        input: ShellInput,
    ) -> io::Result<Output> {
        use cate_protocol::terminal_rpc as rpc;
        let prepared = prepare(read, write, next, input.selector).await?;
        let api::SessionPreparationOutcome::Bound { session } = &prepared.outcome else {
            return Ok(Output::Prepared(prepared));
        };
        let request = rpc::ShellLaunchRequest {
            session: session.id.clone(),
            operation: session
                .launch_operation
                .checked_add(1)
                .ok_or_else(|| invalid("launch operations exhausted"))?,
            size: input.size,
            history_lines: input.history_lines,
            palette: initial_palette(),
        };
        if !request.valid() {
            return Err(invalid("invalid or over-limit shell launch"));
        }
        let reply = call::<api::LaunchShell>(read,write,next,&request).await.map_err(|e|io::Error::new(e.kind(),format!("shell result unavailable ({e}); outcome unknown for {} generation {}, operation {}; inspect that session", request.session.panel.as_str(), request.session.generation, request.operation)))?;
        if !reply.matches(&request) {
            return Err(invalid(&format!(
                "invalid shell receipt; outcome unknown for {} generation {}, operation {}",
                request.session.panel.as_str(),
                request.session.generation,
                request.operation
            )));
        }
        Ok(Output::Shell(reply))
    }
    async fn continue_shell(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        selector: Option<String>,
        request: Option<Box<terminal::ContinueShellRequest>>,
    ) -> io::Result<Output> {
        let request = if let Some(request) = request {
            *request
        } else {
            let prepared = prepare(read, write, next, selector).await?;
            let api::SessionPreparationOutcome::Bound { session } = &prepared.outcome else {
                return Ok(Output::Prepared(prepared));
            };
            if !session.can_continue || session.state != terminal::SessionState::Exited {
                return Err(invalid(
                    "target is not an exited command eligible for continuation",
                ));
            }
            terminal::ContinueShellRequest {
                session: session.id.clone(),
                operation: session
                    .continue_operation
                    .checked_add(1)
                    .ok_or_else(|| invalid("continuation operations exhausted"))?,
                source: prepared.source.ok_or_else(|| {
                    invalid("continuation source is unavailable; prepare the same session again")
                })?,
            }
        };
        if !request.valid() {
            return Err(invalid("invalid continuation request"));
        }
        let original =
            serde_json::to_string(&request).map_err(|_| invalid("invalid continuation request"))?;
        let reply = call::<api::ContinueShell>(read, write, next, &request).await.map_err(|e| {
            io::Error::new(e.kind(), format!("continuation result unavailable ({e}); outcome unknown; inspect the bound session before retrying with --request-json. Original request JSON: {original}"))
        })?;
        if !reply.matches(&request) {
            return Err(invalid(&format!(
                "invalid continuation receipt; outcome unknown. Original request JSON: {original}"
            )));
        }
        Ok(Output::Continued(reply))
    }
    async fn launch(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        input: LaunchInput,
    ) -> io::Result<Output> {
        use cate_protocol::terminal_rpc as rpc;
        let prepared = prepare(read, write, next, input.selector).await?;
        let api::SessionPreparationOutcome::Bound { session } = &prepared.outcome else {
            return Ok(Output::Prepared(prepared));
        };
        let request = rpc::LaunchRequest {
            session: session.id.clone(),
            operation: session
                .launch_operation
                .checked_add(1)
                .ok_or_else(|| invalid("launch operations exhausted"))?,
            program: input.program,
            args: input.args,
            environment: input.environment,
            size: input.size,
            history_lines: input.history_lines,
            palette: initial_palette(),
        };
        if !request.valid() {
            return Err(invalid("invalid or over-limit explicit launch"));
        }
        let reply = call::<api::LaunchTerminal>(read,write,next,&request).await
            .map_err(|e| io::Error::new(e.kind(),format!("launch result unavailable ({e}); session {} generation {}, operation {} may have executed; inspect it before further intent", request.session.panel.as_str(), request.session.generation, request.operation)))?;
        if !reply.matches(&request) {
            return Err(invalid(&format!(
                "invalid launch receipt; outcome unknown for {} generation {}, operation {}",
                request.session.panel.as_str(),
                request.session.generation,
                request.operation
            )));
        }
        Ok(Output::Launched(reply))
    }
    fn stop_request(
        session: &cate_protocol::terminal_rpc::SessionInfo,
        discard: bool,
    ) -> io::Result<cate_protocol::terminal_rpc::StopRequest> {
        use cate_protocol::terminal_rpc as rpc;
        // A canceled Starting launch can already be Stopped before its pending
        // stop receipt is polled. That session cannot launch another resource.
        let pending = matches!(
            session.state,
            rpc::SessionState::Stopping | rpc::SessionState::Stopped
        ) && session.stop_operation > 0;
        Ok(rpc::StopRequest {
            session: session.id.clone(),
            operation: if pending {
                session.stop_operation
            } else {
                session
                    .stop_operation
                    .checked_add(1)
                    .ok_or_else(|| invalid("stop operations exhausted"))?
            },
            discard: discard || pending,
        })
    }
    async fn stop(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        selector: Option<String>,
        discard: bool,
    ) -> io::Result<Output> {
        use cate_protocol::terminal_rpc as rpc;
        let prepared = prepare(read, write, next, selector).await?;
        let api::SessionPreparationOutcome::Bound { session } = &prepared.outcome else {
            return Ok(Output::Prepared(prepared));
        };
        let request = stop_request(session, discard)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        for attempt in 0..32 {
            let reply = timeout_at(
                deadline,
                call::<api::StopTerminal>(read, write, next, &request),
            )
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("stop outcome unknown for {} generation {}, operation {}; inspect that session", request.session.panel.as_str(), request.session.generation, request.operation),
                )
            })?
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("stop result unavailable ({e}); outcome unknown for {} generation {}, operation {}; inspect that session", request.session.panel.as_str(), request.session.generation, request.operation),
                )
            })?;
            if !reply.matches(&request) {
                return Err(invalid(&format!(
                    "invalid stop receipt; outcome unknown for {} generation {}, operation {}",
                    request.session.panel.as_str(),
                    request.session.generation,
                    request.operation
                )));
            }
            if reply.outcome != rpc::StopOutcome::Pending
                || attempt == 31
                || Instant::now() + Duration::from_millis(100) >= deadline
            {
                return Ok(Output::Stopped(reply));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        unreachable!("bounded stop attempts")
    }
    /// Types `bytes` into the terminal, in as many parts as it takes them.
    async fn send(
        read: &mut Reader,
        write: &mut Writer,
        next: &mut u64,
        selector: Option<String>,
        bytes: Vec<u8>,
    ) -> io::Result<Output> {
        let mut cursor = call::<api::TerminalCursor>(read, write, next, &()).await?;
        if !cursor.valid() {
            return Err(invalid("invalid terminal cursor"));
        }
        let mut target = api::TerminalTarget::Resolve { selector };
        let mut accepted = 0;
        let mut zeros = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        let problem = loop {
            let request = api::ControlRequest {
                expected: cursor,
                target,
                action: cate_protocol::terminal_rpc::TerminalAction::Input {
                    bytes: bytes[accepted..].to_vec(),
                },
            };
            let answer = timeout_at(
                deadline,
                call::<api::ControlTerminal>(read, write, next, &request),
            )
            .await;
            let reply = match answer {
                Ok(Ok(reply)) if reply.matches(&request) => reply,
                // A refusal of the first part says why nothing was typed.
                Ok(Err(error)) if accepted == 0 => return Err(error),
                _ => break "the runtime did not confirm the rest".to_owned(),
            };
            cursor = reply.cursor;
            match reply.outcome {
                api::ControlOutcome::Completed {
                    outcome: cate_protocol::terminal_rpc::TerminalOutcome::Input { accepted: taken },
                } => {
                    let resource = reply.resource.expect("validated input resource");
                    accepted += taken as usize;
                    if accepted == bytes.len() {
                        return Ok(Output::Typed(resource.session.panel));
                    }
                    target = api::TerminalTarget::Bound { resource };
                    if taken > 0 {
                        zeros = 0;
                        continue;
                    }
                    zeros += 1;
                    if zeros >= 8 {
                        break "the program in the terminal does not read its input".to_owned();
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                api::ControlOutcome::Rejected {
                    reason: api::ControlRejection::Target { rejection },
                } => break rejection.message,
                _ => break "terminal-not-ready".to_owned(),
            }
        };
        let typed = if accepted == 0 {
            problem
        } else {
            format!(
                "{problem}; {accepted} of {} bytes arrived, do not type those again",
                bytes.len()
            )
        };
        Err(io::Error::other(RejectedWithReason(typed)))
    }
    pub(super) fn query(input: Input) -> io::Result<Output> {
        let endpoint = PathBuf::from(std::env::var_os("CATE_SOCKET").ok_or_else(|| {
            invalid("CATE_SOCKET is missing; run this command in a Cate terminal")
        })?);
        let token = std::env::var("CATE_TOKEN")
            .ok()
            .and_then(CallerToken::parse)
            .ok_or_else(|| invalid("CATE_TOKEN is missing or invalid"))?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let deadline = Instant::now() + Duration::from_secs(5);
                let unreachable = |error: io::Error| {
                    io::Error::new(
                        error.kind(),
                        Unreachable(format!(
                            "cannot reach the workspace runtime at {}: {error}",
                            endpoint.display()
                        )),
                    )
                };
                let connection = timeout_at(deadline, async {
                    NegotiatedConnection::connect_caller(
                        connect_local(&endpoint).await.map_err(unreachable)?,
                        VersionInfo::default(),
                        token,
                        deadline,
                    )
                    .await
                    .map_err(unreachable)
                })
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "caller connection deadline")
                })??;
                if connection.compatibility() != Compatibility::Compatible {
                    return Err(invalid("runtime compatibility requires update"));
                }
                let (mut read, mut write) = connection.into_parts();
                let mut next = 0;
                read.restrict_limits(
                    FrameLimits::new(cate_protocol::MAX_CONTROL_BYTES, 1)
                        .map_err(|_| invalid("invalid control limits"))?,
                )?;
                match input {
                    Input::StoreOutput(request) => {
                        let stored =
                            call::<api::StoreOutput>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::StoredOutput(stored))
                    }
                    Input::AgentHook(report) => {
                        let reply =
                            call::<api::ReportAgentHook>(&mut read, &mut write, &mut next, &report)
                                .await?;
                        Ok(Output::AgentHook(reply))
                    }
                    Input::AgentSend(request) => {
                        let receipt = call::<api::SendAgentPrompt>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await?;
                        Ok(Output::AgentSent(receipt))
                    }
                    Input::AgentStart(request) => {
                        let started =
                            call::<api::StartAgent>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::AgentStarted(started))
                    }
                    Input::AgentTypes => {
                        let types =
                            call::<api::ListAgentTypes>(&mut read, &mut write, &mut next, &())
                                .await?;
                        Ok(Output::AgentTypes(types))
                    }
                    Input::AgentList => {
                        let agents =
                            call::<api::ListAgents>(&mut read, &mut write, &mut next, &()).await?;
                        Ok(Output::Agents(agents))
                    }
                    Input::AgentRead(request) => {
                        let page = call::<api::ReadAgentConversation>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await?;
                        // Without them the conversation is still worth reading.
                        let prompts = call::<api::ListAgentPrompts>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await
                        .map_or_else(|_| Vec::new(), |queue| queue.prompts);
                        Ok(Output::AgentConversation(page, prompts))
                    }
                    Input::AgentWait(request) => {
                        let reply =
                            call::<api::WaitForAgents>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::AgentWait(reply))
                    }
                    Input::AgentPrompts(request) => {
                        let queue = call::<api::ListAgentPrompts>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await?;
                        Ok(Output::AgentPrompts(queue))
                    }
                    Input::AgentInterrupt(request) => {
                        call::<api::InterruptAgent>(&mut read, &mut write, &mut next, &request)
                            .await?;
                        Ok(Output::AgentInterrupted)
                    }
                    Input::AgentWithdraw(request) => {
                        let entry = call::<api::WithdrawAgentPrompt>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await?;
                        if entry.prompt_id != request.prompt_id {
                            return Err(invalid("invalid agent withdrawal receipt"));
                        }
                        Ok(Output::AgentWithdrawn(entry))
                    }
                    Input::LoginStatus => {
                        let reply =
                            call::<api::LoginStatus>(&mut read, &mut write, &mut next, &()).await?;
                        if !reply.valid() {
                            return Err(invalid("invalid login capture state"));
                        }
                        Ok(Output::LoginStatus(reply))
                    }
                    Input::CaptureLogin {
                        program,
                        timeout_ms,
                        operation,
                    } => {
                        capture_login(
                            &mut read, &mut write, &mut next, program, timeout_ms, operation,
                        )
                        .await
                    }
                    Input::ShellProfile => {
                        let reply =
                            call::<api::ShellProfile>(&mut read, &mut write, &mut next, &())
                                .await?;
                        if !reply.valid() {
                            return Err(invalid("invalid shell profile metadata"));
                        }
                        Ok(Output::ShellProfile(reply))
                    }
                    Input::Shell(input) => shell(&mut read, &mut write, &mut next, input).await,
                    Input::Continue { selector, request } => {
                        continue_shell(&mut read, &mut write, &mut next, selector, request).await
                    }
                    Input::Prepare(request) => {
                        let reply = call::<api::PrepareTerminal>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await?;
                        if !reply.matches(&request) {
                            return Err(invalid("invalid session preparation"));
                        }
                        Ok(Output::Prepared(reply))
                    }
                    Input::Launch(input) => launch(&mut read, &mut write, &mut next, input).await,
                    Input::Stop { selector, discard } => {
                        stop(&mut read, &mut write, &mut next, selector, discard).await
                    }
                    Input::Inspect(request) => {
                        let reply = call::<api::InspectTerminal>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await?;
                        if !reply.matches(&request) {
                            return Err(invalid("invalid terminal inspection"));
                        }
                        Ok(Output::Terminal(reply))
                    }
                    Input::Read(request) => {
                        let reply =
                            call::<api::ReadTerminal>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        if !reply.matches(&request) {
                            return Err(invalid("invalid terminal text"));
                        }
                        Ok(Output::TerminalText(reply))
                    }
                    Input::EditorOpen(request) => {
                        let reply =
                            call::<api::OpenEditorFile>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::EditorOpened(reply))
                    }
                    Input::EditorActive(request) => {
                        let reply =
                            call::<api::ActiveEditor>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::EditorActive(reply))
                    }
                    Input::ControlCursor => {
                        let reply =
                            call::<api::TerminalCursor>(&mut read, &mut write, &mut next, &())
                                .await?;
                        if !reply.valid() {
                            return Err(invalid("invalid terminal cursor"));
                        }
                        Ok(Output::ControlCursor(reply))
                    }
                    Input::Send { selector, bytes } => {
                        send(&mut read, &mut write, &mut next, selector, bytes).await
                    }
                    Input::Resize { selector, size } => {
                        let expected =
                            call::<api::TerminalCursor>(&mut read, &mut write, &mut next, &())
                                .await?;
                        if !expected.valid() {
                            return Err(invalid("invalid terminal cursor"));
                        }
                        let request = api::ControlRequest {
                            expected,
                            target: api::TerminalTarget::Resolve { selector },
                            action: cate_protocol::terminal_rpc::TerminalAction::Resize { size },
                        };
                        let reply = call::<api::ControlTerminal>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await
                        .map_err(|e| {
                            io::Error::new(
                                e.kind(),
                                format!(
                                    "resize result unavailable ({e}); inspect cate terminal cursor"
                                ),
                            )
                        })?;
                        if !reply.matches(&request) {
                            return Err(invalid("invalid resize receipt"));
                        }
                        Ok(Output::Control(reply))
                    }
                    Input::PanelList => panel_list(&mut read, &mut write, &mut next).await,
                    Input::PanelCreate(request) => {
                        let reply =
                            call::<api::CreatePanel>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::PanelCreated(reply))
                    }
                    Input::PanelClose(request) => {
                        let reply =
                            call::<api::ClosePanel>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::PanelsClosed(reply))
                    }
                    Input::PanelTitle(request) => {
                        let reply =
                            call::<api::RenamePanel>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::PanelTitled(reply))
                    }
                    Input::NoteAdd(request) => {
                        let reply =
                            call::<api::AddNote>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::NoteNamed(reply))
                    }
                    Input::NoteEdit(request) => {
                        let reply =
                            call::<api::EditNote>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::NoteNamed(reply))
                    }
                    Input::NoteRemove(request) => {
                        let reply =
                            call::<api::RemoveNote>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::NoteNamed(reply))
                    }
                    Input::NoteList => {
                        let rows =
                            call::<api::ListNotes>(&mut read, &mut write, &mut next, &()).await?;
                        Ok(Output::NoteList(rows))
                    }
                    Input::CanvasSkillAdd(request) => {
                        let reply =
                            call::<api::AddCanvasSkill>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        Ok(Output::CanvasSkillNamed(reply))
                    }
                    Input::CanvasSkillRemove(request) => {
                        let reply = call::<api::RemoveCanvasSkill>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await?;
                        Ok(Output::CanvasSkillNamed(reply))
                    }
                    Input::CanvasSkillList => {
                        let rows =
                            call::<api::ListCanvasSkills>(&mut read, &mut write, &mut next, &())
                                .await?;
                        Ok(Output::CanvasSkillList(rows))
                    }
                    Input::AreaList => {
                        let rows =
                            call::<api::ListAreas>(&mut read, &mut write, &mut next, &()).await?;
                        Ok(Output::AreaList(rows))
                    }
                    Input::BrowserEdit(request) => {
                        let reply = call::<api::BrowserEdit>(
                            &mut read, &mut write, &mut next, &request,
                        )
                        .await
                        .map_err(|e| {
                            io::Error::new(
                                e.kind(),
                                format!(
                                    "browser edit result unavailable ({e}); check cate browser tab list"
                                ),
                            )
                        })?;
                        if !reply.matches(&request) {
                            return Err(invalid("invalid browser edit receipt"));
                        }
                        let gone_to = matches!(request.action, api::BrowserEditAction::Goto { .. })
                            .then(|| match &reply.outcome {
                                api::BrowserEditOutcome::Applied { panel, .. } => {
                                    Some(panel.id.as_str().to_owned())
                                }
                                _ => None,
                            })
                            .flatten();
                        let mut reply = reply;
                        Ok(match gone_to {
                            Some(panel) => {
                                let news = &mut reply.notices;
                                let seen =
                                    observe(&mut read, &mut write, &mut next, panel, true, news)
                                        .await;
                                Output::Acted {
                                    receipt: Box::new(Output::BrowserEdit(reply)),
                                    action: None,
                                    seen,
                                }
                            }
                            None => Output::BrowserEdit(reply),
                        })
                    }
                    Input::BrowserDrive(request) => {
                        let reply =
                            call::<api::BrowserDrive>(&mut read, &mut write, &mut next, &request)
                                .await
                                .map_err(|e| {
                                    io::Error::new(
                                        e.kind(),
                                        format!("browser page operation result unavailable ({e})"),
                                    )
                                })?;
                        if !reply.matches(&request) {
                            return Err(invalid("invalid browser page operation receipt"));
                        }
                        let action = browser_page::acted(&request.action);
                        let moved = matches!(
                            request.action,
                            PageAction::Back | PageAction::Forward | PageAction::Reload
                        );
                        let acted_on = match &reply.outcome {
                            api::BrowserDriveOutcome::Done { panel, .. }
                                if action.is_some() || moved =>
                            {
                                Some(panel.id.as_str().to_owned())
                            }
                            _ => None,
                        };
                        let mut reply = reply;
                        Ok(match acted_on {
                            Some(panel) => {
                                let news = &mut reply.notices;
                                let seen =
                                    observe(&mut read, &mut write, &mut next, panel, moved, news)
                                        .await;
                                Output::Acted {
                                    receipt: Box::new(Output::BrowserDrive(reply)),
                                    action,
                                    seen,
                                }
                            }
                            None => Output::BrowserDrive(reply),
                        })
                    }
                    Input::BrowserDrives(requests) => {
                        let mut replies = Vec::new();
                        for request in requests {
                            let reply = call::<api::BrowserDrive>(
                                &mut read, &mut write, &mut next, &request,
                            )
                            .await
                            .map_err(|e| {
                                io::Error::new(
                                    e.kind(),
                                    format!("browser page operation result unavailable ({e})"),
                                )
                            })?;
                            if !reply.matches(&request) {
                                return Err(invalid("invalid browser page operation receipt"));
                            }
                            let done =
                                matches!(reply.outcome, api::BrowserDriveOutcome::Done { .. });
                            replies.push(reply);
                            if !done {
                                break;
                            }
                        }
                        Ok(Output::BrowserDrives(replies))
                    }
                    Input::BrowserTabs(request) => {
                        let reply =
                            call::<api::BrowserTabs>(&mut read, &mut write, &mut next, &request)
                                .await?;
                        if !reply.matches(&request) {
                            return Err(invalid("invalid browser tab list"));
                        }
                        Ok(Output::BrowserTabs(reply))
                    }
                    Input::PanelCurrent => {
                        let reply =
                            call::<api::Target>(&mut read, &mut write, &mut next, &()).await?;
                        if !reply.valid() {
                            return Err(invalid("invalid caller target state"));
                        }
                        Ok(Output::PanelTarget(reply.target))
                    }
                    Input::PanelSelect(selector) => {
                        select_panel(&mut read, &mut write, &mut next, selector).await
                    }
                }
            })
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn stopped_launch_fences_resume_the_accepted_stop_head_without_wrapping() {
            use cate_protocol::terminal_rpc as rpc;
            let mut session = rpc::SessionInfo {
                id: rpc::SessionId {
                    epoch: cate_model::EpochId::new("e").unwrap(),
                    panel: cate_model::PanelId::new("terminal").unwrap(),
                    generation: 3,
                },
                state: rpc::SessionState::Stopped,
                terminal: None,
                launch_operation: 0,
                stop_operation: 7,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            };
            for state in [rpc::SessionState::Stopping, rpc::SessionState::Stopped] {
                session.state = state;
                let request = stop_request(&session, false).unwrap();
                assert_eq!(request.session, session.id);
                assert_eq!(request.operation, 7);
                assert!(request.discard);
                assert!(request.valid());
            }
            session.state = rpc::SessionState::Running;
            session.terminal = Some(9);
            let request = stop_request(&session, false).unwrap();
            assert_eq!(request.operation, 8);
            assert!(!request.discard);
            session.stop_operation = u64::MAX;
            assert!(stop_request(&session, true).is_err());
            session.state = rpc::SessionState::Stopped;
            session.terminal = None;
            assert_eq!(stop_request(&session, false).unwrap().operation, u64::MAX);
        }
    }
}
