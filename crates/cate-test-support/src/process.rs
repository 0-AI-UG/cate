use serde_json::Value;
use std::{
    io::{self, BufRead, BufReader, Read},
    process::{Child, ChildStdout, Command, ExitStatus, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};

/// An owned fixture child, killed and reaped on every teardown path. It never
/// discovers account state or links the application being tested.
pub struct FixtureProcess {
    child: Child,
    output: Option<BufReader<ChildStdout>>,
}
impl FixtureProcess {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let output = child.stdout.take().map(BufReader::new);
        Ok(Self { child, output })
    }
    /// Read one bounded readiness/status line. The marker may follow libtest's
    /// output prefix. A failed/cancelled read requires disposing this child;
    /// no second reader races the original blocking pipe operation.
    pub async fn read_json(&mut self, marker: &str) -> io::Result<Value> {
        let mut reader = self
            .output
            .take()
            .ok_or_else(|| io::Error::other("fixture stdout already has a reader"))?;
        let marker = marker.to_owned();
        let read = tokio::task::spawn_blocking(move || {
            let mut remaining = 64 * 1024;
            while remaining > 0 {
                let mut line = String::new();
                let length = reader.by_ref().take(remaining).read_line(&mut line)?;
                if length == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "fixture exited before status",
                    ));
                }
                remaining -= length as u64;
                if let Some(index) = line.find(&marker) {
                    let value = serde_json::from_str(&line[index + marker.len()..])
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    return Ok((reader, value));
                }
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "fixture status exceeds output bound",
            ))
        });
        // Bounds a hang only: a fixture that ends early is noticed at once. The
        // first start of a program just built takes seconds on a busy Mac.
        let (reader, value) = timeout(Duration::from_secs(20), read)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "fixture status deadline"))?
            .map_err(io::Error::other)??;
        self.output = Some(reader);
        Ok(value)
    }
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
    pub(crate) fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
    pub fn id(&self) -> u32 {
        self.child.id()
    }
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = self.child.try_wait()? {
                    return Ok(status);
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "fixture exit deadline"))?
    }
}
impl Drop for FixtureProcess {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
