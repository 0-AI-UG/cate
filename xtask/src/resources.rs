//! `cargo xtask perf --resources`: release-profile resource baselines for
//! workspace runtimes. Each scenario starts real `cate-engine serve`
//! processes on isolated scratch workspaces and data roots, lets them settle,
//! then samples the whole process tree: resident memory, CPU time over the
//! window and macOS idle wakeups. Desktop, browser-host and panel workloads
//! need a signed graphical run and are reported as pending, never measured
//! here.

use crate::{Result, building::binaries, cargo, root};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
mod desktop;
#[cfg(target_os = "macos")]
pub(crate) use desktop::run as run_desktop;

const SETTLE: Duration = Duration::from_secs(5);
const WINDOW: Duration = Duration::from_secs(10);
const READY: Duration = Duration::from_secs(30);

struct Scenario {
    name: &'static str,
    workspaces: usize,
    /// Small files and one large file written into each workspace.
    files: usize,
    large_file_bytes: u64,
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "runtime-idle-one-empty-workspace",
        workspaces: 1,
        files: 0,
        large_file_bytes: 0,
    },
    Scenario {
        name: "runtime-idle-four-empty-workspaces",
        workspaces: 4,
        files: 0,
        large_file_bytes: 0,
    },
    Scenario {
        name: "runtime-idle-one-workspace-2000-files-and-a-256-mib-file",
        workspaces: 1,
        files: 2000,
        large_file_bytes: 256 * 1024 * 1024,
    },
];

/// Workloads the spec lists that this task cannot drive headlessly.
const PENDING: &[&str] = &[
    "desktop and browser host idle with an empty workspace",
    "desktop with 24 and 48 mixed panels",
    "busy terminals",
    "large files open in the editor",
    "long agent conversations",
    "frame times",
];

pub(crate) fn run() -> Result {
    let mut build = cargo();
    build.args(["build", "--release"]);
    let engine = binaries(build, None, &["cate-engine"], &["cate-engine"])?
        .remove("cate-engine")
        .ok_or("Cargo did not report the release engine")?;
    let mut nonce = [0; 8];
    cate_foundation::fill_random(&mut nonce)?;
    let nonce = format!("{:016x}", u64::from_le_bytes(nonce));
    // Short, like the test fixtures: runtime sockets live under the data
    // root and Unix socket paths are limited to SUN_LEN.
    let scratch = Path::new("/tmp").join(format!("cate-perf-{}", &nonce[..8]));
    private_directory(&scratch)?;
    let result = SCENARIOS
        .iter()
        .enumerate()
        .map(|(index, scenario)| measure(&engine, &scratch.join(format!("s{index}")), scenario))
        .collect::<Result<Vec<_>>>();
    fs::remove_dir_all(&scratch)?;
    let measurements = result?;
    let reports = root().join("reports");
    fs::create_dir_all(&reports)?;
    let path = reports.join(format!("runtime-resources-{nonce}.json"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    serde_json::to_writer_pretty(
        &mut file,
        &serde_json::json!({
            "profile": "release",
            "host_arch": std::env::consts::ARCH,
            "host_os": std::env::consts::OS,
            "host_load": load_average(),
            "settle_seconds": SETTLE.as_secs(),
            "window_seconds": WINDOW.as_secs(),
            "measurements": measurements,
            "pending": PENDING,
        }),
    )?;
    file.write_all(b"\n")?;
    println!("Runtime resource baselines in {}", path.display());
    Ok(())
}

/// Kills every started runtime when the scenario ends, even on error.
struct Runtimes(Vec<Child>);

impl Drop for Runtimes {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn measure(engine: &Path, scratch: &Path, scenario: &Scenario) -> Result<serde_json::Value> {
    let home = scratch.join("home");
    private_directory(&home)?;
    let mut runtimes = Runtimes(Vec::new());
    for index in 0..scenario.workspaces {
        let workspace = scratch.join(format!("w{index}"));
        populate(&workspace, scenario)?;
        let data = scratch.join(format!("d{index}"));
        private_directory(&data)?;
        let mut child = Command::new(engine)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(&home)
            .current_dir(&workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(fs::File::create(
                scratch.join(format!("runtime-{index}.err")),
            )?)
            .spawn()?;
        let stdout = child.stdout.take().expect("piped runtime output");
        runtimes.0.push(child);
        if let Err(error) = wait_ready(stdout) {
            let diagnostics = fs::read_to_string(scratch.join(format!("runtime-{index}.err")))?;
            return Err(format!("{error}: {}", diagnostics.trim()).into());
        }
    }
    thread::sleep(SETTLE);
    let roots: Vec<u32> = runtimes.0.iter().map(Child::id).collect();
    let before = sample(&roots)?;
    let started = Instant::now();
    let wakeups = idle_wakeups(&before.pids)?;
    let after = sample(&roots)?;
    let elapsed = started.elapsed().as_secs_f64();
    Ok(serde_json::json!({
        "scenario": scenario.name,
        "workspaces": scenario.workspaces,
        "processes": after.pids.len(),
        "resident_kib": after.resident_kib,
        "cpu_percent": round((after.cpu_seconds - before.cpu_seconds) / elapsed * 100.0),
        "idle_wakeups_per_second": wakeups.map(|count| round(count as f64 / WINDOW.as_secs_f64())),
    }))
}

/// Runtime data roots and homes must be private to this user.
fn private_directory(path: &Path) -> Result {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(())
}

fn populate(workspace: &Path, scenario: &Scenario) -> Result {
    fs::create_dir_all(workspace)?;
    for index in 0..scenario.files {
        let directory = workspace.join(format!("src/module-{}", index / 100));
        fs::create_dir_all(&directory)?;
        fs::write(
            directory.join(format!("file-{index}.rs")),
            format!("pub fn item_{index}() -> usize {{ {index} }}\n"),
        )?;
    }
    if scenario.large_file_bytes > 0 {
        fs::File::create(workspace.join("large.log"))?.set_len(scenario.large_file_bytes)?;
    }
    Ok(())
}

fn wait_ready(stdout: std::process::ChildStdout) -> Result {
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let read = BufReader::new(stdout).read_line(&mut line);
        let _ = sender.send(read.map(|_| line));
    });
    let line = receiver
        .recv_timeout(READY)
        .map_err(|_| "runtime did not report readiness")??;
    let ready: serde_json::Value = serde_json::from_str(&line)?;
    if ready.get("runtime_id").is_none() {
        return Err("runtime readiness line has no runtime id".into());
    }
    Ok(())
}

struct Sample {
    pids: Vec<u32>,
    resident_kib: u64,
    cpu_seconds: f64,
}

/// The runtimes and all their descendants, from one `ps` snapshot.
fn sample(roots: &[u32]) -> Result<Sample> {
    let table = crate::output(Command::new("ps").args(["-axo", "pid=,ppid=,rss=,time="]))?;
    let rows: Vec<(u32, u32, u64, f64)> = table
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                cpu_time(fields.next()?)?,
            ))
        })
        .collect();
    let mut pids = roots.to_vec();
    let mut index = 0;
    while index < pids.len() {
        let parent = pids[index];
        pids.extend(
            rows.iter()
                .filter(|row| row.1 == parent && !pids.contains(&row.0))
                .map(|row| row.0)
                .collect::<Vec<_>>(),
        );
        index += 1;
    }
    let tree = rows.iter().filter(|row| pids.contains(&row.0));
    let (resident_kib, cpu_seconds) =
        tree.fold((0, 0.0), |(rss, cpu), row| (rss + row.2, cpu + row.3));
    Ok(Sample {
        pids,
        resident_kib,
        cpu_seconds,
    })
}

/// `ps` CPU time: `[[dd-]hh:]mm:ss.cc`.
fn cpu_time(text: &str) -> Option<f64> {
    let (days, rest) = match text.split_once('-') {
        Some((days, rest)) => (days.parse::<f64>().ok()?, rest),
        None => (0.0, text),
    };
    let seconds = rest.split(':').try_fold(0.0, |total, part| {
        Some(total * 60.0 + part.parse::<f64>().ok()?)
    })?;
    Some(days * 86_400.0 + seconds)
}

/// Idle wakeups of `pids` over one window, from the second `top` sample.
/// Blocks for the window. `None` off macOS.
fn idle_wakeups(pids: &[u32]) -> Result<Option<u64>> {
    if !cfg!(target_os = "macos") {
        thread::sleep(WINDOW);
        return Ok(None);
    }
    let mut top = Command::new("top");
    top.args(["-l", "2", "-s", &WINDOW.as_secs().to_string()])
        .args(["-stats", "pid,idlew"]);
    for pid in pids {
        top.args(["-pid", &pid.to_string()]);
    }
    let output = crate::output(&mut top)?;
    let rows: Vec<(u32, u64)> = output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .filter(|(pid, _)| pids.contains(pid))
        .collect();
    // The first sample has no interval; keep each pid's last row.
    let total = pids
        .iter()
        .filter_map(|pid| rows.iter().rev().find(|row| row.0 == *pid).map(|row| row.1))
        .sum();
    Ok(Some(total))
}

fn load_average() -> Option<String> {
    let output = crate::output(&mut Command::new("uptime")).ok()?;
    Some(
        output
            .rsplit_once("load average")?
            .1
            .trim_start_matches([':', 's'])
            .trim()
            .to_owned(),
    )
}

fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_cpu_times_parse_in_every_form() {
        assert_eq!(cpu_time("0:00.25"), Some(0.25));
        assert_eq!(cpu_time("1:02.50"), Some(62.5));
        assert_eq!(cpu_time("2:01:00.00"), Some(7260.0));
        assert_eq!(cpu_time("1-00:00:01.00"), Some(86_401.0));
        assert_eq!(cpu_time("x"), None);
    }

    #[test]
    fn a_scratch_workspace_holds_the_scenario_files() {
        let fixture = std::env::temp_dir().join(format!("cate-perf-{}", std::process::id()));
        let scenario = Scenario {
            name: "fixture",
            workspaces: 1,
            files: 150,
            large_file_bytes: 4096,
        };
        populate(&fixture, &scenario).unwrap();
        assert_eq!(fs::read_dir(fixture.join("src")).unwrap().count(), 2);
        assert_eq!(fs::metadata(fixture.join("large.log")).unwrap().len(), 4096);
        fs::remove_dir_all(&fixture).unwrap();
    }

    #[test]
    fn the_sample_includes_this_process() {
        let sample = sample(&[std::process::id()]).unwrap();
        assert!(sample.pids.contains(&std::process::id()));
        assert!(sample.resident_kib > 0);
    }
}
