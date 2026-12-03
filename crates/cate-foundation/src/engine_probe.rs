use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::{
    io::{self, Read},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const OUTPUT_LIMIT: usize = 4096;
struct Probe(Child);
impl Drop for Probe {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
/// Execute the bounded version probe of an explicitly trusted local copy.
pub fn version_output(executable: &Path) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut child = Probe(
        Command::new(executable)
            .args(["version", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut stdout = child.0.stdout.take().expect("piped version output");
    fcntl_setfl(&stdout, fcntl_getfl(&stdout)? | OFlags::NONBLOCK)?;
    let mut output = Vec::new();
    let mut eof = false;
    let mut buffer = [0; 1024];
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "engine version probe deadline",
            ));
        }
        if !eof {
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(length) => {
                        if output.len() + length > OUTPUT_LIMIT {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "engine version output exceeds limit",
                            ));
                        }
                        output.extend_from_slice(&buffer[..length]);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        if let Some(status) = child.0.try_wait()? {
            if !status.success() {
                return Err(io::Error::other("engine version probe failed"));
            }
            if eof {
                return Ok(output);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}
