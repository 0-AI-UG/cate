//! The commands an interrupt killed without a word (`kills_unsaid`): none is
//! left once nothing the agent started since they did still runs.

use super::Entry;
use std::{
    collections::BTreeSet,
    process::{Command, Stdio},
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};

const AGAIN: Duration = Duration::from_secs(2);
/// Looks in a row that saw none: one may be from before a command started.
const SURE: u8 = 2;
/// `ps` counts in whole seconds, and a command's start is told a moment before
/// or after it.
const PRECISION: i64 = 2;

/// Whether something runs; none when it cannot be told.
type Answer = Arc<OnceLock<Option<bool>>>;

#[derive(Default)]
pub(super) struct Killed {
    look: Option<Answer>,
    due: Option<Instant>,
    /// Looks in a row that saw nothing.
    none: u8,
}

impl Entry {
    /// Ends the commands that no longer run; whether there were any.
    pub(super) fn settle_killed(&mut self, now: Instant) -> bool {
        let (Some(agent), Some(child)) = (&mut self.agent, &self.child) else {
            return false;
        };
        let started = (agent.activity.background_commands().iter())
            .filter_map(|work| work.started_at.parse::<jiff::Timestamp>().ok())
            .min();
        let Some(started) = started.filter(|_| {
            agent.activity.provider().definition().kills_unsaid && !agent.activity.is_running()
        }) else {
            agent.killed = Killed::default();
            return false;
        };
        if let Some(look) = &agent.killed.look {
            let Some(runs) = look.get().copied() else {
                return false;
            };
            agent.killed.none = match runs {
                Some(false) => agent.killed.none + 1,
                _ => 0,
            };
            agent.killed.look = None;
            agent.killed.due = Some(now + AGAIN);
            if agent.killed.none < SURE {
                return false;
            }
            agent.activity.commands_killed();
            agent.settle_steps();
            agent.killed = Killed::default();
            return true;
        }
        if agent.killed.due.is_none_or(|due| due <= now) {
            let under = agent.nested.agent().unwrap_or(child.id());
            let look = Answer::default();
            let answer = look.clone();
            let since = started.as_second() - PRECISION;
            let spawned = thread::Builder::new()
                .name("cate-agent-commands".into())
                .spawn(move || {
                    let _ = answer.set(runs_since(under, since));
                });
            agent.killed.look = spawned.is_ok().then_some(look);
        }
        false
    }
}

/// Whether a process below `under` started at or after `since` (Unix seconds).
fn runs_since(under: u32, since: i64) -> Option<bool> {
    let output = Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,ppid=,etime="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let age = jiff::Timestamp::now().as_second() - since;
    Some(runs_below(
        &String::from_utf8_lossy(&output.stdout),
        under,
        age,
    ))
}

/// Whether a process below `under` in this list is at most `age` seconds old.
fn runs_below(list: &str, under: u32, age: i64) -> bool {
    let processes: Vec<(u32, u32, i64)> = list
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            Some((pid, parent, elapsed(fields.next()?)?))
        })
        .collect();
    let mut below = BTreeSet::from([under]);
    loop {
        let more: Vec<_> = processes
            .iter()
            .filter(|(pid, parent, _)| below.contains(parent) && !below.contains(pid))
            .collect();
        if more.is_empty() {
            return false;
        }
        if more.iter().any(|(_, _, old)| *old <= age) {
            return true;
        }
        below.extend(more.into_iter().map(|(pid, ..)| pid));
    }
}

/// The seconds of `[[days-]hours:]minutes:seconds`.
fn elapsed(text: &str) -> Option<i64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<i64>().ok()?, clock),
        None => (0, text),
    };
    let clock = clock
        .split(':')
        .try_fold(0, |sum, part| Some(sum * 60 + part.parse::<i64>().ok()?))?;
    Some(days * 86_400 + clock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_agent_started_since_counts_as_its_command() {
        // The agent (20) has a helper (30) with a child, and another tree runs.
        let helpers = "20 10 05:00\n30 20 04:59\n31 30 1-00:00:01\n40 10 00:01\n";
        assert!(!runs_below(helpers, 20, 60));
        assert!(runs_below(&format!("{helpers}50 31 00:59\n"), 20, 60));
        assert!(!runs_below(&format!("{helpers}50 31 01:01\n"), 20, 60));
        assert_eq!(elapsed("1-02:03:04"), Some(93_784));
    }

    #[test]
    fn a_running_command_is_seen_until_it_ends() {
        let mut shell = Command::new("/bin/sh")
            .args(["-c", "/bin/cat; read rest"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let since = jiff::Timestamp::now().as_second() - PRECISION;
        let started = Instant::now();
        while runs_since(shell.id(), since) != Some(true) {
            assert!(started.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(20));
        }
        // Later than any that runs.
        assert_eq!(runs_since(shell.id(), since + 3600), Some(false));
        drop(shell.stdin.take());
        shell.wait().unwrap();
        assert_eq!(runs_since(shell.id(), since), Some(false));
    }
}
