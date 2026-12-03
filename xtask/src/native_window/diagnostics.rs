//! Keeps the desktop's stderr and every runtime log of a native probe run
//! under the run's report directory, bounded, so a failed probe leaves
//! evidence after its private data roots are removed.

use crate::Result;
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

/// The tail kept of each retained file.
const TAIL_BYTES: u64 = 256 * 1024;
/// Runtime logs retained per run, so a runaway fixture cannot fill reports/.
const MAX_LOGS: usize = 16;
/// Directory depth searched below each data root.
const MAX_DEPTH: usize = 6;

/// Truncates the desktop stderr to its tail and copies the tail of every
/// runtime log found below `roots` into `report`.
pub(super) fn retain(report: &Path, stderr: &Path, roots: &[PathBuf]) -> Result {
    if stderr.is_file() {
        let tail = read_tail(stderr)?;
        fs::write(stderr, tail)?;
    }
    let mut logs = Vec::new();
    for root in roots {
        collect(root, 0, &mut logs);
    }
    logs.sort();
    for (index, log) in logs.iter().take(MAX_LOGS).enumerate() {
        let name = log
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("runtime.log");
        let mut file = fs::File::create(report.join(format!("runtime-{index}-{name}")))?;
        writeln!(file, "# {}", log.display())?;
        file.write_all(&read_tail(log)?)?;
    }
    if logs.len() > MAX_LOGS {
        eprintln!(
            "Kept {MAX_LOGS} of {} runtime logs in {}",
            logs.len(),
            report.display()
        );
    }
    Ok(())
}

fn collect(directory: &Path, depth: usize, logs: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            collect(&path, depth + 1, logs);
        } else if kind.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("runtime.log"))
        {
            logs.push(path);
        }
    }
}

fn read_tail(path: &Path) -> Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL_BYTES)))?;
    let mut tail = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut tail)?;
    Ok(tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_bounds_stderr_and_copies_nested_runtime_logs() {
        let root = std::env::temp_dir().join(format!("cate-xtask-retain-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let report = root.join("report");
        let data = root.join("data/workspaces/abc");
        fs::create_dir_all(&report).unwrap();
        fs::create_dir_all(&data).unwrap();
        let stderr = report.join("probe.log");
        let mut long = vec![b'a'; usize::try_from(TAIL_BYTES).unwrap()];
        long.extend_from_slice(b"panic: end");
        fs::write(&stderr, &long).unwrap();
        fs::write(data.join("runtime.log"), b"[info] ready\n").unwrap();
        fs::write(data.join("other.txt"), b"ignored").unwrap();

        retain(&report, &stderr, &[root.join("data"), root.join("missing")]).unwrap();

        let kept = fs::read(&stderr).unwrap();
        assert_eq!(u64::try_from(kept.len()).unwrap(), TAIL_BYTES);
        assert!(kept.ends_with(b"panic: end"));
        let copied = fs::read_to_string(report.join("runtime-0-runtime.log")).unwrap();
        assert!(copied.ends_with("[info] ready\n"));
        assert_eq!(fs::read_dir(&report).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }
}
