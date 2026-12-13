//! The private startup channel used by the instrumented desktop entry point.

pub mod driver;

use cate_model::EpochId;
use cate_protocol::VersionInfo;
use serde::{Deserialize, Serialize};
use std::{io, path::Path, process::Command, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};

const SOCKET: &str = "e2e.sock";
const NONCE_ENV: &str = "CATE_E2E_NONCE";
const MAX_REPORT_BYTES: u64 = 4096;
const STARTUP_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceReady {
    pub epoch: EpochId,
    pub peer: VersionInfo,
    pub browser_control_closed: bool,
    pub browser_crash_recovered: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartupReport {
    nonce: u128,
    workspace: WorkspaceReady,
}

pub struct StartupListener {
    listener: UnixListener,
    nonce: u128,
}

impl StartupListener {
    /// The caller owns the private fixture directory and removes it after reaping the child.
    pub fn bind(fixture: &Path, child: &mut Command) -> io::Result<Self> {
        let mut bytes = [0; 16];
        cate_foundation::fill_random(&mut bytes)?;
        let nonce = u128::from_be_bytes(bytes);
        let listener = UnixListener::bind(fixture.join(SOCKET))?;
        child
            .current_dir(fixture)
            .env("CATE_E2E_FIXTURE_ROOT", fixture)
            .env(NONCE_ENV, format!("{nonce:032x}"));
        Ok(Self { listener, nonce })
    }

    pub async fn read_workspace_ready(self) -> io::Result<WorkspaceReady> {
        timeout(STARTUP_DEADLINE, async {
            let (stream, _) = self.listener.accept().await?;
            let mut bytes = Vec::new();
            stream
                .take(MAX_REPORT_BYTES + 1)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() as u64 > MAX_REPORT_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "desktop startup report exceeds its size limit",
                ));
            }
            let report: StartupReport = serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if report.nonce != self.nonce {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "desktop startup nonce does not match this launch",
                ));
            }
            Ok(report.workspace)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "desktop startup deadline"))?
    }
}

pub struct StartupChannel {
    stream: UnixStream,
    nonce: u128,
}

fn launch_nonce() -> io::Result<u128> {
    let token = std::env::var(NONCE_ENV)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "missing desktop launch nonce"))?;
    u128::from_str_radix(&token, 16)
        .ok()
        .filter(|_| token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid desktop launch nonce"))
}

impl StartupChannel {
    pub async fn connect(fixture: &Path) -> io::Result<Self> {
        let nonce = launch_nonce()?;
        let stream = UnixStream::connect(fixture.join(SOCKET)).await?;
        Ok(Self { stream, nonce })
    }

    pub async fn send_workspace_ready(mut self, workspace: WorkspaceReady) -> io::Result<()> {
        let bytes = serde_json::to_vec(&StartupReport {
            nonce: self.nonce,
            workspace,
        })?;
        self.stream.write_all(&bytes).await?;
        self.stream.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[tokio::test]
    async fn rejects_a_report_from_another_launch() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let listener = StartupListener::bind(fixture.root(), &mut Command::new("unused")).unwrap();
        let report = serde_json::to_vec(&StartupReport {
            nonce: listener.nonce ^ 1,
            workspace: WorkspaceReady {
                epoch: EpochId::new("fixture").unwrap(),
                peer: VersionInfo::default(),
                browser_control_closed: true,
                browser_crash_recovered: true,
            },
        })
        .unwrap();
        let mut stream = UnixStream::connect(fixture.root().join(SOCKET))
            .await
            .unwrap();
        stream.write_all(&report).await.unwrap();
        stream.shutdown().await.unwrap();

        let error = listener.read_workspace_ready().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn rejects_an_oversized_report() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let listener = StartupListener::bind(fixture.root(), &mut Command::new("unused")).unwrap();
        let mut stream = UnixStream::connect(fixture.root().join(SOCKET))
            .await
            .unwrap();
        stream
            .write_all(&[b' '; MAX_REPORT_BYTES as usize + 1])
            .await
            .unwrap();

        let error = listener.read_workspace_ready().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            "desktop startup report exceeds its size limit"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_when_the_report_never_starts() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let listener = StartupListener::bind(fixture.root(), &mut Command::new("unused")).unwrap();

        let error = listener.read_workspace_ready().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
