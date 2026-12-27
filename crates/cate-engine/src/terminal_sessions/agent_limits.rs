//! Subscription limit probes (legacy `usage.limits` of the Claude and Codex
//! session stores). Each asks the CLI over its own JSON-lines protocol
//! without a prompt, so no model request starts: Claude Code's stream-json
//! control requests `initialize` and `get_usage`, and `codex app-server`'s
//! `account/read` and `account/rateLimits/read`. The CLI runs with its launch
//! environment, a deadline and bounded output, and only the plan and the
//! windows are reported, and the account's email.

use super::AgentLaunchProfile;
use cate_model::AgentProvider;
use cate_protocol::terminal_rpc::{
    AccountName, AgentLimits, LimitWindow, LimitWindowKind, LimitsUnavailable, MAX_LIMIT_WINDOWS,
    MAX_SETUP_TEXT_CHARS, ResetCredits, valid_setup_text,
};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;
const SESSION_WINDOW_MINUTES: u32 = 5 * 60;
const WEEK_WINDOW_MINUTES: u32 = 7 * 24 * 60;
const MONTH_WINDOW_MINUTES: u32 = 30 * 24 * 60;
const CLAUDE_INIT: &str = "cate-init";
const CLAUDE_USAGE: &str = "cate-usage";

/// What a line of the conversation means.
pub(crate) enum Step<T> {
    /// Write these lines and keep reading.
    Send(Vec<Value>),
    Done(T),
    Fail,
}

/// Start the CLI, write `first`, then hand each JSON object line to `read`
/// until it decides. None when the CLI failed, exited or missed the deadline.
pub(crate) async fn converse<T>(
    profile: &AgentLaunchProfile,
    args: &[&str],
    extra_environment: &[(&str, &str)],
    first: Vec<Value>,
    mut read: impl FnMut(&serde_json::Map<String, Value>) -> Step<T>,
) -> Option<T> {
    let mut child = tokio::process::Command::new(&profile.executable)
        .args(args)
        .env_clear()
        .envs(&profile.environment)
        .envs(extra_environment.iter().copied())
        .current_dir(super::agent_setup::home(profile))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?.take(MAX_OUTPUT_BYTES);
    let talk = async {
        send(&mut stdin, first).await?;
        let mut lines = BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await.ok()? {
            let Ok(Value::Object(line)) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match read(&line) {
                Step::Send(next) => send(&mut stdin, next).await?,
                Step::Done(value) => return Some(value),
                Step::Fail => return None,
            }
        }
        None
    };
    let answer = tokio::time::timeout(PROBE_TIMEOUT, talk)
        .await
        .ok()
        .flatten();
    let _ = child.start_kill();
    answer
}

async fn send(stdin: &mut tokio::process::ChildStdin, lines: Vec<Value>) -> Option<()> {
    for line in lines {
        let mut bytes = serde_json::to_vec(&line).ok()?;
        bytes.push(b'\n');
        stdin.write_all(&bytes).await.ok()?;
    }
    stdin.flush().await.ok()
}

/// Probe one provider; None for a CLI that reports no limits or is missing.
pub(crate) async fn probe(
    provider: AgentProvider,
    profile: Option<AgentLaunchProfile>,
) -> Option<AgentLimits> {
    let profile = profile?;
    let limits = match provider {
        AgentProvider::ClaudeCode => probe_claude(&profile).await,
        AgentProvider::Codex => probe_codex(&profile).await,
        _ => return None,
    };
    Some(limits.unwrap_or(AgentLimits {
        provider,
        account: None,
        plan: None,
        windows: Vec::new(),
        reset_credits: None,
        unavailable: Some(LimitsUnavailable::ProbeFailed),
    }))
}

async fn probe_claude(profile: &AgentLaunchProfile) -> Option<AgentLimits> {
    let mut account = None;
    let request = |id: &str, subtype: &str| json!({"type": "control_request", "request_id": id, "request": {"subtype": subtype}});
    let usage = converse(
        profile,
        &[
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--strict-mcp-config",
            "--setting-sources",
            "",
        ],
        &[
            ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
            ("CLAUDE_CODE_AUTO_CONNECT_IDE", "0"),
            ("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL", "1"),
        ],
        vec![
            request(CLAUDE_INIT, "initialize"),
            request(CLAUDE_USAGE, "get_usage"),
        ],
        |line| {
            if line.get("type").and_then(Value::as_str) != Some("control_response") {
                return Step::Send(Vec::new());
            }
            let response = &line["response"];
            match response["request_id"].as_str() {
                Some(CLAUDE_INIT) => {
                    account = Some(response["response"]["account"].clone());
                    Step::Send(Vec::new())
                }
                Some(CLAUDE_USAGE) if response["subtype"] == "success" => {
                    Step::Done(response["response"].clone())
                }
                Some(CLAUDE_USAGE) => Step::Fail,
                _ => Step::Send(Vec::new()),
            }
        },
    )
    .await?;
    Some(claude_limits(&usage, account.as_ref()))
}

async fn probe_codex(profile: &AgentLaunchProfile) -> Option<AgentLimits> {
    let mut account = Value::Null;
    let rates = converse(
        profile,
        &["app-server"],
        &[],
        vec![json!({
            "id": 1,
            "method": "initialize",
            "params": {"clientInfo": {"name": "cate", "title": "Cate", "version": "1.0.0"}}
        })],
        |line| match line.get("id").and_then(Value::as_u64) {
            Some(1) => Step::Send(vec![
                json!({"method": "initialized"}),
                json!({"id": 2, "method": "account/read", "params": {}}),
                json!({"id": 3, "method": "account/rateLimits/read"}),
            ]),
            Some(2) => {
                account = line.get("result").cloned().unwrap_or(Value::Null);
                Step::Send(Vec::new())
            }
            // Signed out: no account, so no limits (reported as unsupported).
            Some(3) if line.contains_key("error") && !account["account"].is_object() => {
                Step::Done(Value::Null)
            }
            Some(3) if line.contains_key("error") => Step::Fail,
            Some(3) => Step::Done(line.get("result").cloned().unwrap_or(Value::Null)),
            _ => Step::Send(Vec::new()),
        },
    )
    .await?;
    Some(codex_limits(&account, &rates))
}

fn text(value: &Value) -> Option<String> {
    let text: String = value.as_str()?.chars().take(MAX_SETUP_TEXT_CHARS).collect();
    valid_setup_text(&text).then_some(text)
}

fn percent(value: &Value) -> Option<u8> {
    let value = value.as_f64().filter(|value| value.is_finite())?;
    Some(value.clamp(0.0, 100.0).round() as u8)
}

/// Seconds or milliseconds since the epoch, or an RFC 3339 instant.
fn instant_ms(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_f64().filter(|n| n.is_finite() && *n > 0.0) {
        return Some(if number < 1e12 {
            number * 1000.0
        } else {
            number
        } as i64);
    }
    let instant: jiff::Timestamp = value.as_str()?.parse().ok()?;
    Some(instant.as_millisecond())
}

fn finish(
    provider: AgentProvider,
    plan: Option<String>,
    mut windows: Vec<LimitWindow>,
) -> AgentLimits {
    windows.sort_by(|a, b| (a.kind, &a.id).cmp(&(b.kind, &b.id)));
    windows.truncate(MAX_LIMIT_WINDOWS);
    AgentLimits {
        provider,
        account: None,
        plan,
        windows,
        reset_credits: None,
        unavailable: None,
    }
}

/// `max`, `claude_max_20x_subscription`… as the plan Claude shows.
fn claude_plan(subscription: &Value) -> Option<String> {
    let raw = subscription.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let key: String = raw
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    let key = key.strip_prefix("claude").unwrap_or(&key);
    let key = key.strip_suffix("subscription").unwrap_or(key);
    let label = match key {
        "max" | "maxplan" => "Max".to_owned(),
        "max5" | "max5x" => "Max 5x".to_owned(),
        "max20" | "max20x" => "Max 20x".to_owned(),
        "enterprise" => "Enterprise".to_owned(),
        "team" => "Team".to_owned(),
        "pro" => "Pro".to_owned(),
        "free" => "Free".to_owned(),
        _ => raw
            .split([' ', '_', '-'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                let first = chars.next().map(|c| c.to_uppercase().collect::<String>());
                first.unwrap_or_default() + &chars.as_str().to_lowercase()
            })
            .collect::<Vec<_>>()
            .join(" "),
    };
    text(&Value::String(format!("Claude {label} Subscription")))
}

/// A `get_usage` answer: the account windows plus model-scoped weeklies.
fn claude_limits(usage: &Value, account: Option<&Value>) -> AgentLimits {
    let plan = claude_plan(&usage["subscription_type"])
        .or_else(|| account.and_then(|account| claude_plan(&account["subscriptionType"])));
    let name = account
        .and_then(|account| account["email"].as_str())
        .and_then(AccountName::new);
    let rates = &usage["rate_limits"];
    if usage["rate_limits_available"] != true || !rates.is_object() {
        let mut limits = finish(AgentProvider::ClaudeCode, plan, Vec::new());
        limits.unavailable = Some(LimitsUnavailable::Unsupported);
        limits.account = name;
        return limits;
    }
    let mut windows = Vec::new();
    let mut add = |id: String, kind, label: String, raw: &Value| {
        let Some(used_percent) = percent(&raw["utilization"]) else {
            return;
        };
        let Some(label) = text(&Value::String(label)) else {
            return;
        };
        windows.push(LimitWindow {
            id,
            kind,
            label,
            used_percent,
            resets_at_ms: instant_ms(&raw["resets_at"]),
            window_minutes: Some(match kind {
                LimitWindowKind::Session => SESSION_WINDOW_MINUTES,
                _ => WEEK_WINDOW_MINUTES,
            }),
        });
    };
    add(
        "five_hour".into(),
        LimitWindowKind::Session,
        "Session".into(),
        &rates["five_hour"],
    );
    add(
        "seven_day".into(),
        LimitWindowKind::Weekly,
        "Weekly".into(),
        &rates["seven_day"],
    );
    for scoped in rates["model_scoped"].as_array().into_iter().flatten() {
        let Some(name) = scoped["display_name"].as_str() else {
            continue;
        };
        let slug: String = name
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("_");
        let id = format!("seven_day_{slug}");
        if id.len() <= 64 {
            add(
                id,
                LimitWindowKind::Weekly,
                format!("Weekly · {name}"),
                scoped,
            );
        }
    }
    AgentLimits {
        account: name,
        ..finish(AgentProvider::ClaudeCode, plan, windows)
    }
}

/// Codex's `planType` slugs as the plan ChatGPT shows.
fn codex_plan(plan: &Value) -> Option<String> {
    let label = match plan.as_str()? {
        "free" => "ChatGPT Free Subscription",
        "go" => "ChatGPT Go Subscription",
        "plus" => "ChatGPT Plus Subscription",
        "pro" => "ChatGPT Pro 20x Subscription",
        "prolite" => "ChatGPT Pro 5x Subscription",
        "team" => "ChatGPT Team Subscription",
        "business" | "self_serve_business_prolite" | "self_serve_business_usage_based" => {
            "ChatGPT Business Subscription"
        }
        "enterprise" | "ent26" | "enterprise_cbp_automation" | "enterprise_cbp_usage_based" => {
            "ChatGPT Enterprise Subscription"
        }
        "edu" | "edu_plus" | "edu_pro" => "ChatGPT Edu Subscription",
        "unknown" => "ChatGPT Subscription",
        _ => return None,
    };
    Some(label.into())
}

/// `account/read` and `account/rateLimits/read` answers. `primary` and
/// `secondary` are positions, not durations: without an explicit length,
/// paid plans have the five-hour and weekly pair and Free/Go a monthly
/// allowance. Only the main `codex` bucket is shown.
fn codex_limits(account: &Value, rates: &Value) -> AgentLimits {
    let account = &account["account"];
    let name = account["email"].as_str().and_then(AccountName::new);
    let plan = codex_plan(&account["planType"]);
    if account["type"] != "chatgpt" {
        let mut limits = finish(AgentProvider::Codex, plan, Vec::new());
        limits.unavailable = Some(LimitsUnavailable::Unsupported);
        limits.account = name;
        return limits;
    }
    let snapshot = match &rates["rateLimitsByLimitId"]["codex"] {
        Value::Object(_) => &rates["rateLimitsByLimitId"]["codex"],
        _ => &rates["rateLimits"],
    };
    let mut windows = Vec::new();
    if snapshot["limitId"].is_null() || snapshot["limitId"] == "codex" {
        let monthly = snapshot["planType"] == "free" || snapshot["planType"] == "go";
        let first = if monthly {
            MONTH_WINDOW_MINUTES
        } else {
            SESSION_WINDOW_MINUTES
        };
        for (id, fallback) in [("primary", first), ("secondary", WEEK_WINDOW_MINUTES)] {
            let window = &snapshot[id];
            let Some(used_percent) = percent(&window["usedPercent"]) else {
                continue;
            };
            let minutes = window["windowDurationMins"]
                .as_u64()
                .and_then(|minutes| u32::try_from(minutes).ok())
                .unwrap_or(fallback);
            let (kind, label) = if minutes >= MONTH_WINDOW_MINUTES {
                (LimitWindowKind::Monthly, "Monthly")
            } else if minutes >= WEEK_WINDOW_MINUTES {
                (LimitWindowKind::Weekly, "Weekly")
            } else {
                (LimitWindowKind::Session, "Session")
            };
            windows.push(LimitWindow {
                id: id.into(),
                kind,
                label: label.into(),
                used_percent,
                resets_at_ms: instant_ms(&window["resetsAt"]),
                window_minutes: Some(minutes),
            });
        }
    }
    let mut limits = finish(AgentProvider::Codex, plan, windows);
    let credits = &rates["rateLimitResetCredits"];
    if let Some(available) = credits["availableCount"].as_i64() {
        let next_expires_at_ms = credits["credits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|credit| credit["status"] == "available")
            .filter_map(|credit| instant_ms(&credit["expiresAt"]))
            .min();
        limits.reset_credits = Some(ResetCredits {
            available: u32::try_from(available.max(0)).unwrap_or(u32::MAX),
            next_expires_at_ms,
        });
    }
    limits.account = name;
    limits
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, os::unix::fs::PermissionsExt, path::Path};

    /// The legacy `maps a get_usage answer to limit windows` case.
    #[test]
    fn claude_usage_maps_to_windows_with_the_email() {
        let limits = claude_limits(
            &json!({
                "subscription_type": "max", "rate_limits_available": true,
                "rate_limits": {
                    "five_hour": {"utilization": 5, "resets_at": "2026-10-18T00:00:00Z"},
                    "seven_day": {"utilization": 10, "resets_at": null},
                    "model_scoped": [{"display_name": "Fable", "utilization": 0}]
                }
            }),
            Some(&json!({"email": "a@b.c"})),
        );
        assert_eq!(limits.plan.as_deref(), Some("Claude Max Subscription"));
        assert_eq!(
            limits.account.as_ref().map(AccountName::as_str),
            Some("a@b.c")
        );
        assert!(!format!("{limits:?}").contains("a@b.c"));
        let windows: Vec<_> = limits
            .windows
            .iter()
            .map(|w| (w.id.as_str(), w.kind, w.used_percent))
            .collect();
        assert_eq!(
            windows,
            [
                ("five_hour", LimitWindowKind::Session, 5),
                ("seven_day", LimitWindowKind::Weekly, 10),
                ("seven_day_fable", LimitWindowKind::Weekly, 0),
            ]
        );
        assert_eq!(limits.windows[0].resets_at_ms, Some(1_792_281_600_000));
        assert_eq!(limits.windows[1].resets_at_ms, None);
        assert_eq!(limits.windows[2].label, "Weekly · Fable");
        assert!(limits.valid());
        let unsupported = claude_limits(&json!({"rate_limits_available": false}), None);
        assert_eq!(
            unsupported.unavailable,
            Some(LimitsUnavailable::Unsupported)
        );
        assert_eq!(
            claude_plan(&json!("claude_max_20x_subscription")).as_deref(),
            Some("Claude Max 20x Subscription")
        );
        assert_eq!(
            claude_plan(&json!("some_new_plan")).as_deref(),
            Some("Claude Some New Plan Subscription")
        );
    }

    /// The legacy `maps rate limits and reset credits` case.
    #[test]
    fn codex_rate_limits_map_to_windows_and_reset_credits() {
        let limits = codex_limits(
            &json!({"account": {"type": "chatgpt", "email": "a@b.c", "planType": "plus"}}),
            &json!({
                "rateLimitsByLimitId": {"codex": {
                    "limitId": "codex",
                    "primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1792291531},
                    "secondary": {"usedPercent": 3, "windowDurationMins": 10080}
                }},
                "rateLimitResetCredits": {"availableCount": 2, "credits": [
                    {"status": "available", "expiresAt": 1793295019},
                    {"status": "used", "expiresAt": 1700000000}
                ]}
            }),
        );
        assert_eq!(limits.plan.as_deref(), Some("ChatGPT Plus Subscription"));
        let windows: Vec<_> = limits
            .windows
            .iter()
            .map(|w| (w.kind, w.used_percent))
            .collect();
        assert_eq!(
            windows,
            [(LimitWindowKind::Session, 12), (LimitWindowKind::Weekly, 3)]
        );
        assert_eq!(limits.windows[0].resets_at_ms, Some(1_792_291_531_000));
        assert_eq!(
            limits.reset_credits,
            Some(ResetCredits {
                available: 2,
                next_expires_at_ms: Some(1_793_295_019_000)
            })
        );
        assert!(limits.valid());
        assert_eq!(
            codex_limits(&json!({"account": null}), &json!({})).unavailable,
            Some(LimitsUnavailable::Unsupported)
        );
        // Free plans have a monthly allowance in the primary slot.
        let free = codex_limits(
            &json!({"account": {"type": "chatgpt", "planType": "free"}}),
            &json!({"rateLimits": {"planType": "free", "primary": {"usedPercent": 40.4}}}),
        );
        assert_eq!(free.windows[0].kind, LimitWindowKind::Monthly);
        assert_eq!(free.windows[0].used_percent, 40);
    }

    fn fake_cli(root: &Path, name: &str, script: &str) -> AgentLaunchProfile {
        let executable = root.join(name);
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        AgentLaunchProfile {
            executable,
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
            hook_bridge: None,
        }
    }

    /// Fake CLIs speak each protocol: the probes write the legacy requests
    /// and read the answers; a silent or failing CLI is a failed probe.
    #[test]
    fn probes_converse_with_fake_clis() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let claude = fake_cli(
            root,
            "claude",
            concat!(
                "#!/bin/sh\n",
                "[ \"$1 $5 $6\" = '--output-format stream-json --strict-mcp-config' ] || exit 3\n",
                "[ \"$ENABLE_CLAUDEAI_MCP_SERVERS\" = false ] || exit 4\n",
                "read -r init; read -r usage\n",
                "case \"$init$usage\" in *'\"subtype\":\"initialize\"'*'\"subtype\":\"get_usage\"'*) ;; *) exit 5;; esac\n",
                "echo '{\"type\":\"system\",\"subtype\":\"init\"}'\n",
                "echo '{\"type\":\"control_response\",\"response\":{\"request_id\":\"cate-init\",\"subtype\":\"success\",\"response\":{\"account\":{\"email\":\"dev@example.test\",\"subscriptionType\":\"pro\"}}}}'\n",
                "echo '{\"type\":\"control_response\",\"response\":{\"request_id\":\"cate-usage\",\"subtype\":\"success\",\"response\":{\"rate_limits_available\":true,\"rate_limits\":{\"five_hour\":{\"utilization\":42}}}}}'\n",
                "sleep 30\n",
            ),
        );
        let codex = fake_cli(
            root,
            "codex",
            concat!(
                "#!/bin/sh\n",
                "[ \"$1\" = app-server ] || exit 3\n",
                "read -r line; case \"$line\" in *'\"method\":\"initialize\"'*) ;; *) exit 4;; esac\n",
                "echo '{\"id\":1,\"result\":{}}'\n",
                "read -r initialized; read -r account; read -r rates\n",
                "case \"$account$rates\" in *'account/read'*'account/rateLimits/read'*) ;; *) exit 5;; esac\n",
                "echo '{\"id\":2,\"result\":{\"account\":{\"type\":\"chatgpt\",\"email\":\"dev@example.test\",\"planType\":\"pro\"}}}'\n",
                "echo '{\"id\":3,\"result\":{\"rateLimits\":{\"primary\":{\"usedPercent\":7,\"windowDurationMins\":300}}}}'\n",
                "sleep 30\n",
            ),
        );
        let silent = fake_cli(root, "silent", "#!/bin/sh\nexit 0\n");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        let claude = runtime
            .block_on(probe(AgentProvider::ClaudeCode, Some(claude)))
            .unwrap();
        assert_eq!(claude.unavailable, None);
        assert_eq!(claude.plan.as_deref(), Some("Claude Pro Subscription"));
        assert_eq!(claude.windows[0].used_percent, 42);
        let codex = runtime
            .block_on(probe(AgentProvider::Codex, Some(codex)))
            .unwrap();
        assert_eq!(codex.plan.as_deref(), Some("ChatGPT Pro 20x Subscription"));
        assert_eq!(codex.windows[0].used_percent, 7);
        // The answer ends the probe; the CLI is not waited for.
        assert!(started.elapsed() < Duration::from_secs(10));
        let failed = runtime
            .block_on(probe(AgentProvider::Codex, Some(silent)))
            .unwrap();
        assert_eq!(failed.unavailable, Some(LimitsUnavailable::ProbeFailed));
        assert_eq!(runtime.block_on(probe(AgentProvider::Codex, None)), None);
        assert_eq!(
            runtime.block_on(probe(
                AgentProvider::Pi,
                Some(fake_cli(root, "pi", "#!/bin/sh\n"))
            )),
            None
        );
        for limits in [claude, codex, failed] {
            assert!(limits.valid());
            assert!(!format!("{limits:?}").contains("example.test"));
        }
    }
}
