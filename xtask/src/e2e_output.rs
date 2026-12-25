use crate::{Result, root};
use cate_foundation::{FileLockMode, PrivateFileLock, prepare_private_directory};
use std::{
    collections::VecDeque,
    fs,
    io::{self, Write},
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

const STREAM_LIMIT: usize = 64 * 1024;
const OUTPUT_DEADLINE_AFTER_EXIT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Transcript {
    bytes: VecDeque<u8>,
    discarded: usize,
}

impl Transcript {
    fn append(&mut self, bytes: &[u8]) {
        let excess = (self.bytes.len() + bytes.len()).saturating_sub(STREAM_LIMIT);
        let discard_existing = excess.min(self.bytes.len());
        self.bytes.drain(..discard_existing);
        self.bytes.extend(&bytes[excess - discard_existing..]);
        self.discarded = self.discarded.saturating_add(excess);
    }

    async fn read(
        &mut self,
        mut stream: impl AsyncRead + Unpin,
        mut console: impl Write,
    ) -> io::Result<()> {
        let mut buffer = [0; 8192];
        loop {
            let read = stream.read(&mut buffer).await?;
            if read == 0 {
                return Ok(());
            }
            let bytes = &buffer[..read];
            self.append(bytes);
            let _ = console.write_all(bytes);
            let _ = console.flush();
        }
    }
}

/// How many scenarios run at a time, over all checkouts of this user. Each has
/// an app, a home and a runtime of its own and takes no input focus.
const SLOTS: usize = 3;

/// Runs the scenarios in up to [`SLOTS`] processes, each once it has a slot.
pub(crate) fn run_shared(harness: impl Fn() -> Command, cases: &[&str]) -> Result {
    let shards = SLOTS.min(cases.len()).max(1);
    let results: Vec<_> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..shards)
            .map(|shard| {
                let cases: Vec<_> = cases.iter().skip(shard).step_by(shards).collect();
                let mut test = harness();
                test.arg("--exact").args(&cases);
                let scenario = match cases[..] {
                    [only] => Some(*only),
                    _ => None,
                };
                scope.spawn(move || {
                    let _slot = slot().map_err(|error| error.to_string())?;
                    run(test, scenario, shards == 1).map_err(|error| error.to_string())
                })
            })
            .collect();
        running
            .into_iter()
            .map(|shard| {
                shard
                    .join()
                    .unwrap_or_else(|_| Err("a runner stopped".into()))
            })
            .collect()
    });
    let failed: Vec<_> = results
        .into_iter()
        .filter_map(std::result::Result::err)
        .collect();
    if failed.is_empty() {
        println!("{} native E2E scenarios finished", cases.len());
        return Ok(());
    }
    Err(failed.join("\n").into())
}

/// Waits for a slot in the per-user temporary directory, which every checkout
/// shares.
fn slot() -> Result<PrivateFileLock> {
    let directory = std::env::temp_dir().canonicalize()?.join("cate-e2e-slots");
    prepare_private_directory(&directory)?;
    loop {
        for number in 0..SLOTS {
            let path = directory.join(format!("{number}.lock"));
            match PrivateFileLock::try_acquire(&path, FileLockMode::Exclusive) {
                Ok(slot) => return Ok(slot),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Runs one harness. One that is not `alone` prints when it is done, so that
/// lines of several do not mix.
fn run(mut command: Command, scenario: Option<&str>, alone: bool) -> Result {
    if alone {
        eprintln!("+ {command:?}");
    }
    let console = |stream: Box<dyn Write>| if alone { stream } else { Box::new(io::sink()) };
    command
        .current_dir(root())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut child = tokio::process::Command::from(command)
                .kill_on_drop(true)
                .spawn()?;
            let mut stdout = Transcript::default();
            let mut stderr = Transcript::default();
            let (status, output) = {
                let stdout_pipe = child.stdout.take().expect("configured harness stdout pipe");
                let stderr_pipe = child.stderr.take().expect("configured harness stderr pipe");
                let drain = async {
                    let (out, err) = tokio::join!(
                        stdout.read(stdout_pipe, console(Box::new(io::stdout()))),
                        stderr.read(stderr_pipe, console(Box::new(io::stderr()))),
                    );
                    out.and(err)
                };
                tokio::pin!(drain);
                tokio::select! {
                    output = &mut drain => (child.wait().await?, output),
                    status = child.wait() => {
                        let status = status?;
                        let output = tokio::time::timeout(OUTPUT_DEADLINE_AFTER_EXIT, &mut drain)
                            .await
                            .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut,
                                "harness output remained open after exit")));
                        (status, output)
                    }
                }
            };
            if !alone {
                io::stdout().write_all(stdout.bytes.make_contiguous())?;
                io::stderr().write_all(stderr.bytes.make_contiguous())?;
            }
            if status.success() && output.is_ok() {
                return Ok(());
            }
            let output_error = output.err();
            let dir = retain(scenario, status, output_error.as_ref(), stdout, stderr).map_err(
                |error| {
                    format!(
                        "native E2E harness failed ({status}); cannot retain transcript: {error}"
                    )
                },
            )?;
            Err(format!(
                "native E2E harness failed ({status}); transcript in {}",
                dir.display()
            )
            .into())
        })
}

fn retain(
    scenario: Option<&str>,
    status: ExitStatus,
    output_error: Option<&io::Error>,
    mut stdout: Transcript,
    mut stderr: Transcript,
) -> io::Result<PathBuf> {
    let reports = root().join("reports/native-e2e");
    fs::create_dir_all(&reports)?;
    let mut random = [0; 8];
    cate_foundation::fill_random(&mut random)?;
    let dir = reports.join(format!("run-{:016x}", u64::from_le_bytes(random)));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    fs::write(dir.join("stdout.log"), stdout.bytes.make_contiguous())?;
    fs::write(dir.join("stderr.log"), stderr.bytes.make_contiguous())?;
    let summary = serde_json::json!({
        "scenario": scenario,
        "exit_code": status.code(),
        "signal": status.signal(),
        "output_error": output_error.map(ToString::to_string),
        "stdout_discarded_bytes": stdout.discarded,
        "stderr_discarded_bytes": stderr.discarded,
    });
    fs::write(dir.join("status.json"), summary.to_string())?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_keeps_the_last_bytes_after_repeated_overflow() {
        let mut transcript = Transcript::default();
        transcript.append(&vec![b'a'; STREAM_LIMIT - 1]);
        transcript.append(b"bc");
        transcript.append(b"def");
        assert_eq!(transcript.discarded, 4);
        assert_eq!(transcript.bytes.len(), STREAM_LIMIT);
        assert_eq!(
            &transcript.bytes.make_contiguous()[STREAM_LIMIT - 5..],
            b"bcdef"
        );
    }
}
