//! The session of a Codex process before its first hook. Codex holds
//! SessionStart back until a prompt is submitted, also after a resume, but
//! keeps its rollout open (legacy `processSession`). This only names the
//! conversation to show; prompts and resume wait for an authenticated hook.

use super::super::{HEADER_BYTES, Source, first_record, pi, resume_filename};
use cate_model::AgentProvider;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

/// The one interactive session whose rollout under `root` a process of
/// `group` holds open. Subagent rollouts never name it; several sessions are
/// ambiguous.
pub(in super::super) fn find(root: &Path, group: u32) -> Option<Source> {
    select(root, open_files(group))
}

fn select(root: &Path, files: BTreeSet<PathBuf>) -> Option<Source> {
    let root = root.canonicalize().ok()?;
    let mut sessions: BTreeMap<String, PathBuf> = files
        .iter()
        .filter_map(|file| {
            let relative = file.strip_prefix(&root).ok()?;
            let session = interactive_session(file)?;
            resume_filename(
                AgentProvider::Codex,
                relative,
                relative.file_name()?.to_str()?,
                &session,
            )
            .then(|| (session, relative.to_owned()))
        })
        .collect();
    let (session, relative) = sessions.pop_first()?;
    sessions.is_empty().then_some(Source {
        relative,
        session,
        pi_leaf: pi::Leaf::Latest,
    })
}

fn interactive_session(file: &Path) -> Option<String> {
    let mut header = Vec::new();
    File::open(file)
        .ok()?
        .take(HEADER_BYTES as u64)
        .read_to_end(&mut header)
        .ok()?;
    let record = first_record(&header)?;
    let meta = &record["payload"];
    let session = meta["id"].as_str()?;
    (record["type"] == "session_meta"
        && meta["source"] == "cli"
        && !session.is_empty()
        && session.len() <= 128
        && session
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    .then(|| session.to_owned())
}

/// The files the processes of process group `group` hold open.
#[cfg(target_os = "linux")]
fn open_files(group: u32) -> BTreeSet<PathBuf> {
    let in_group = |process: &Path| {
        // `pid (comm) state ppid pgrp ...`; comm may hold spaces and parentheses.
        std::fs::read_to_string(process.join("stat")).is_ok_and(|stat| {
            stat.rsplit_once(')')
                .and_then(|(_, fields)| fields.split_whitespace().nth(2)?.parse().ok())
                == Some(group)
        })
    };
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|process| in_group(process))
        .filter_map(|process| std::fs::read_dir(process.join("fd")).ok())
        .flatten()
        .flatten()
        .filter_map(|descriptor| std::fs::read_link(descriptor.path()).ok())
        .collect()
}

/// The files the processes of process group `group` hold open.
#[cfg(not(target_os = "linux"))]
fn open_files(group: u32) -> BTreeSet<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let Ok(output) = std::process::Command::new("/usr/sbin/lsof")
        .args(["-a", "-g", &group.to_string(), "-Fn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return BTreeSet::new();
    };
    output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"n"))
        .map(|path| PathBuf::from(std::ffi::OsStr::from_bytes(path)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn one_open_interactive_rollout_names_the_session() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().join("sessions");
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let rollout = |directory: &Path, id: &str, source: serde_json::Value| {
            let file = directory.join(format!("rollout-2026-11-02T12-00-00-{id}.jsonl"));
            let header = serde_json::json!({
                "type": "session_meta", "payload": {"id": id, "cwd": "/p", "source": source},
            });
            fs::write(&file, format!("{header}\n")).unwrap();
            file
        };
        let main = rollout(&root, "main", "cli".into());
        let child = rollout(&root, "child", serde_json::json!({"subagent": {}}));
        let second = rollout(&root, "second", "cli".into());
        let outside = rollout(run.root(), "outside", "cli".into());
        let found = |files: &[&PathBuf]| {
            select(&root, files.iter().map(|&file| file.clone()).collect())
                .map(|source| source.session)
        };
        assert_eq!(found(&[&main, &child, &outside]).as_deref(), Some("main"));
        assert_eq!(found(&[&main, &second]), None);
        assert_eq!(found(&[&child, &outside]), None);
    }

    #[test]
    fn the_files_of_a_process_group_are_readable() {
        let run = cate_test_support::TestRun::new().unwrap();
        let path = run.root().canonicalize().unwrap().join("open.jsonl");
        let _held = File::create(&path).unwrap();
        let group = u32::try_from(rustix::process::getpgrp().as_raw_nonzero().get()).unwrap();
        assert!(open_files(group).contains(&path));
    }
}
