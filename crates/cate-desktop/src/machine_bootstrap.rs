use crate::{
    EngineReleaseAssets, EngineReleaseSource, MachineFolderBrowser, MachineInstallOutcome,
    PreparedMachine, SshAskpassClient,
    machine_install::{
        MachineBinary, MachineReleaseSelection, command_failure, diagnostics, read_record,
        read_status, release_version, write_release,
    },
    machine_setup::InstallReport,
    ssh_askpass::machine_command,
};
use cate_foundation::{InstalledEngine, VerifiedEngineRelease};
use cate_protocol::ClientDeclaration;
use cate_protocol::{EngineMetadataError, MachineInstallStatus, verify_engine_metadata};
use cate_transport::machine::MachineTarget;
use std::{
    io,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, BufReader},
    task::JoinHandle,
    time::{Instant, timeout_at},
};

const PROBE: &str = r#"
set -eu
os=$(uname -s)
cpu=$(uname -m)
abi=
if [ "$os" = Linux ] && getconf GNU_LIBC_VERSION >/dev/null 2>&1; then abi=gnu; fi
printf '%s\000' cate-machine-probe-1 "$os" "$cpu" "$abi" "$HOME"
"#;

const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// Precedes the probe fields, so a login banner or profile output printed
/// before them is skipped.
const PROBE_MARK: &str = "cate-machine-probe-1";

// The shell verifies the signed digest before executing a staged file. The
// native installer then receives the release header and publishes the build.
const INSTALL: &str = r#"
set -eu
umask 077
export LC_ALL=C
root=$1
build=$2
size=$3
digest=$4
key=$5
owner=$(id -u)
case $(uname -s) in
    Darwin) metadata() { stat -f '%u %Lp' "$1"; } ;;
    Linux) metadata() { stat -c '%u %a' "$1"; } ;;
    *) exit 1 ;;
esac
mkdir -p "$root"
[ -d "$root" ] && [ ! -L "$root" ] && [ "$(metadata "$root")" = "$owner 700" ]
engine="$root/$build/cate-engine"
if [ -e "$root/$build" ] || [ -L "$root/$build" ]; then
    [ -d "$root/$build" ] && [ ! -L "$root/$build" ] &&
        [ "$(metadata "$root/$build")" = "$owner 700" ]
    [ -f "$engine" ] && [ ! -L "$engine" ] && [ "$(metadata "$engine")" = "$owner 500" ]
    transfer=reused
else
    stage=$(mktemp "$root/.bootstrap.XXXXXXXX")
    trap 'rm -f "$stage"' 0
    trap 'exit 1' HUP INT TERM
    engine=$stage
    transfer=upload
fi
printf '%s\n' "$transfer"
if [ "$transfer" = upload ]; then head -c "$size" > "$engine"; fi
[ "$(wc -c < "$engine")" -eq "$size" ]
if command -v sha256sum >/dev/null 2>&1; then
    checksum=$(sha256sum < "$engine")
else
    checksum=$(shasum -a 256 < "$engine")
fi
[ "${checksum%% *}" = "$digest" ]
if [ "$transfer" = upload ]; then chmod 500 "$engine"; fi
"$engine" version --json </dev/null
"$engine" install-bootstrap --install-root "$root" --build "$build" --release-key "$key"
"#;

/// Connect to a Unix machine before its Cate bootstrap exists.
pub struct MachineBootstrap {
    pub target: MachineTarget,
    pub launcher: PathBuf,
    pub askpass: Option<SshAskpassClient>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MachineHostInfo {
    pub system: String,
    pub architecture: String,
    pub home: String,
    pub target: Option<String>,
}

impl MachineBootstrap {
    /// Prepare from the device's verified selected build when its target matches
    /// the host. Retain the local build-use lease for future transfers.
    pub(crate) async fn prepare_installed(
        self,
        host: &MachineHostInfo,
        engine: InstalledEngine,
        release_key: [u8; 44],
        report: &InstallReport<'_>,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<(PreparedMachine, String)> {
        let engine_target = &engine.release().manifest().target;
        if host.target.as_ref() != Some(engine_target) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The selected engine does not support this SSH machine's platform",
            ));
        }
        let home = installation_root(&host.home)?;
        let base = format!("{home}/.cate");
        let (release, leased) = tokio::task::spawn_blocking(move || {
            let leased = engine.acquire_use()?;
            Ok::<_, cate_foundation::EngineInstallError>((engine.release().clone(), leased))
        })
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
        let selected = MachineReleaseSelection {
            release,
            binary: MachineBinary::Installed(Arc::new(leased)),
        };
        let root = format!("{base}/runtime");
        let (bootstrap, _) = self
            .install_verified(
                &root,
                &selected.release,
                &release_key,
                &selected.binary,
                report,
                deadline,
            )
            .await?;
        let prepared = self.into_prepared(
            (bootstrap, root, base.clone()),
            selected,
            release_key,
            declaration,
        );
        Ok((prepared, base))
    }

    pub(crate) async fn prepare_catalog(
        self,
        host: &MachineHostInfo,
        source: EngineReleaseSource,
        assets: &EngineReleaseAssets,
        report: &InstallReport<'_>,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<(PreparedMachine, String)> {
        let target = supported_target(host)?;
        let home = installation_root(&host.home)?;
        let base = format!("{home}/.cate");
        let root = format!("{base}/runtime");
        let key = source.public_key;
        let ((bootstrap, _), selected) = self
            .install_assets(&root, Arc::new(source), assets, target, report, deadline)
            .await?;
        let prepared =
            self.into_prepared((bootstrap, root, base.clone()), selected, key, declaration);
        Ok((prepared, base))
    }

    fn into_prepared(
        self,
        (bootstrap, install_root, data_root): (String, String, String),
        selected: MachineReleaseSelection,
        key: [u8; 44],
        declaration: ClientDeclaration,
    ) -> PreparedMachine {
        let browser = MachineFolderBrowser {
            target: self.target,
            launcher: self.launcher,
            bootstrap,
            askpass: self.askpass,
            data_root,
            install_root: Some(install_root.clone()),
            declaration,
        };
        PreparedMachine::new(browser, install_root, selected, key)
    }

    /// Reaching the machine is bounded on its own, so a machine that does not
    /// answer never uses up the time its install may take.
    pub async fn probe(&self, deadline: Instant) -> io::Result<MachineHostInfo> {
        ensure_time(deadline)?;
        let deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
        let mut child = machine_command(
            &self.target,
            &self.launcher,
            "/bin/sh",
            &["-c", PROBE],
            self.askpass.as_ref(),
        )?
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
        let mut output = child.stdout.take().expect("piped machine probe").take(8193);
        let mut diagnostics = child
            .stderr
            .take()
            .expect("piped machine probe diagnostics")
            .take(16 * 1024);
        timeout_at(deadline, async {
            let mut bytes = Vec::new();
            let mut stderr = Vec::new();
            let (read, _) = tokio::join!(
                output.read_to_end(&mut bytes),
                diagnostics.read_to_end(&mut stderr)
            );
            read?;
            if bytes.len() > 8192 {
                return Err(invalid("machine probe output is too large"));
            }
            let status = child.wait().await?;
            if !status.success() {
                return Err(io::Error::other(
                    command_failure(&self.target, status, &stderr)
                        .unwrap_or_else(|| "machine probe failed".into()),
                ));
            }
            parse_probe(&bytes)
        })
        .await
        .map_err(|_| unanswered(&self.target))?
    }

    /// Install or verify an exact signed build before selecting a workspace.
    /// Return the installed executable path for folder and bridge commands.
    pub async fn install(
        &self,
        root: &str,
        release: &VerifiedEngineRelease,
        release_key: &[u8; 44],
        binary: &Path,
        deadline: Instant,
    ) -> io::Result<(String, MachineInstallOutcome)> {
        let root = installation_root(root)?;
        let manifest = release.manifest();
        let (bytes, signature) = release.signed_bytes();
        VerifiedEngineRelease::verify(
            bytes,
            signature,
            release_key,
            &manifest.build,
            &manifest.target,
        )
        .map_err(io::Error::other)?;
        if self.probe(deadline).await?.target.as_deref() != Some(&manifest.target) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "signed bootstrap does not target this machine",
            ));
        }
        self.install_verified(
            root,
            release,
            release_key,
            &MachineBinary::Local(binary.to_owned()),
            &InstallReport::unobserved(),
            deadline,
        )
        .await
    }

    /// Select the signed assets for the detected target. Fetch the native
    /// executable only if the host requests an upload.
    pub async fn install_from_release(
        &self,
        root: &str,
        source: &EngineReleaseSource,
        select: impl FnOnce(&str) -> io::Result<EngineReleaseAssets>,
        deadline: Instant,
    ) -> io::Result<(String, MachineInstallOutcome)> {
        let (installed, _) = self
            .prepare_release(root, Arc::new(source.clone()), select, deadline)
            .await?;
        Ok(installed)
    }

    /// Prepare one machine for folder selection and workspace startup.
    pub async fn prepare_from_release(
        self,
        (root, data_root): (String, String),
        source: Arc<EngineReleaseSource>,
        select: impl FnOnce(&str) -> io::Result<EngineReleaseAssets>,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<(PreparedMachine, MachineInstallOutcome)> {
        let ((bootstrap, outcome), selected) = self
            .prepare_release(&root, Arc::clone(&source), select, deadline)
            .await?;
        let prepared = self.into_prepared(
            (bootstrap, root, data_root),
            selected,
            source.public_key,
            declaration,
        );
        Ok((prepared, outcome))
    }

    async fn prepare_release(
        &self,
        root: &str,
        source: Arc<EngineReleaseSource>,
        select: impl FnOnce(&str) -> io::Result<EngineReleaseAssets>,
        deadline: Instant,
    ) -> io::Result<((String, MachineInstallOutcome), MachineReleaseSelection)> {
        let root = installation_root(root)?;
        let host = self.probe(deadline).await?;
        let target = supported_target(&host)?;
        let assets = select(target)?;
        self.install_assets(
            root,
            source,
            &assets,
            target,
            &InstallReport::unobserved(),
            deadline,
        )
        .await
    }

    async fn install_assets(
        &self,
        root: &str,
        source: Arc<EngineReleaseSource>,
        assets: &EngineReleaseAssets,
        target: &str,
        report: &InstallReport<'_>,
        deadline: Instant,
    ) -> io::Result<((String, MachineInstallOutcome), MachineReleaseSelection)> {
        let release = source.manifest(assets, target, deadline).await?;
        let release_key = source.public_key;
        let binary = MachineBinary::Download {
            source,
            url: assets.binary_url.clone(),
        };
        let installed = self
            .install_verified(root, &release, &release_key, &binary, report, deadline)
            .await?;
        Ok((installed, MachineReleaseSelection { release, binary }))
    }

    async fn install_verified(
        &self,
        root: &str,
        release: &VerifiedEngineRelease,
        release_key: &[u8; 44],
        binary: &MachineBinary,
        report: &InstallReport<'_>,
        deadline: Instant,
    ) -> io::Result<(String, MachineInstallOutcome)> {
        ensure_time(deadline)?;
        let manifest = release.manifest();
        let key: String = release_key
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let size = manifest.binary_size.to_string();
        let mut child = machine_command(
            &self.target,
            &self.launcher,
            "/bin/sh",
            &[
                "-c",
                INSTALL,
                "cate-bootstrap",
                root,
                &manifest.build,
                &size,
                &manifest.binary_sha256,
                &key,
            ],
            self.askpass.as_ref(),
        )?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
        let mut input = child.stdin.take().expect("piped machine bootstrap input");
        let mut output =
            BufReader::new(child.stdout.take().expect("piped machine bootstrap output"));
        let stderr = diagnostics(
            child
                .stderr
                .take()
                .expect("piped machine bootstrap diagnostics"),
        );
        timeout_at(deadline, async {
            let expected = release_version(release);
            let prepared = async {
                let outcome = match read_record(&mut output, 32).await?.as_slice() {
                    b"upload\n" => {
                        binary.upload(&mut input, release, report, deadline).await?;
                        MachineInstallOutcome::Uploaded
                    }
                    b"reused\n" => MachineInstallOutcome::Reused,
                    _ => return Err(invalid("invalid machine bootstrap status")),
                };
                let metadata = read_record(&mut output, 4096).await?;
                verify_engine_metadata(&metadata, &expected).map_err(io::Error::other)?;
                write_release(&mut input, release).await?;
                Ok(outcome)
            }
            .await;
            drop(input);
            let outcome = match prepared {
                Ok(outcome) => outcome,
                Err(error) => {
                    // Let the shell observe EOF and remove its staging file.
                    let status = child.wait().await?;
                    let mismatch = error
                        .get_ref()
                        .is_some_and(|error| error.is::<EngineMetadataError>());
                    // After a mismatch the machine only reports the end of input.
                    if mismatch {
                        return Err(error);
                    }
                    return Err(failed(&self.target, status, stderr).await.unwrap_or(error));
                }
            };
            let published = read_status(&mut output).await;
            if !matches!(&published, Ok(MachineInstallStatus::Ready { version }) if *version == expected)
                || output.read(&mut [0]).await? != 0
                || !child.wait().await?.success()
            {
                drop(output);
                let status = child.wait().await?;
                return Err(failed(&self.target, status, stderr)
                    .await
                    .unwrap_or_else(|| invalid("machine did not publish the selected bootstrap")));
            }
            Ok((format!("{root}/{}/cate-engine", manifest.build), outcome))
        })
        .await
        .map_err(|_| unanswered(&self.target))?
    }
}

/// What the machine said about its failed setup; None when it succeeded or
/// said nothing.
async fn failed(
    target: &MachineTarget,
    status: ExitStatus,
    stderr: JoinHandle<Vec<u8>>,
) -> Option<io::Error> {
    if status.success() {
        return None;
    }
    command_failure(target, status, &stderr.await.ok()?).map(io::Error::other)
}

fn supported_target(host: &MachineHostInfo) -> io::Result<&str> {
    host.target.as_deref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "no signed bootstrap target for this machine",
        )
    })
}

fn installation_root(root: &str) -> io::Result<&str> {
    let root = root.trim_end_matches('/');
    if !root.starts_with('/')
        || root.len() > 4096
        || root.split('/').any(|part| part == "..")
        || root.contains('\0')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid machine installation root",
        ));
    }
    Ok(root)
}

fn parse_probe(bytes: &[u8]) -> io::Result<MachineHostInfo> {
    let mark = format!("{PROBE_MARK}\0");
    let start = bytes
        .windows(mark.len())
        .position(|window| window == mark.as_bytes())
        .ok_or_else(|| invalid("invalid machine probe reply"))?;
    let text = std::str::from_utf8(&bytes[start + mark.len()..]).map_err(io::Error::other)?;
    let fields: Vec<_> = text.split('\0').collect();
    let [system, architecture, abi, home, ""] = fields.as_slice() else {
        return Err(invalid("invalid machine probe reply"));
    };
    if system.is_empty() || architecture.is_empty() || !home.starts_with('/') {
        return Err(invalid("invalid machine identity"));
    }
    let target = match (*system, *architecture, *abi) {
        ("Darwin", "arm64", _) => Some("aarch64-apple-darwin"),
        ("Linux", "aarch64", "gnu") => Some("aarch64-unknown-linux-gnu"),
        ("Linux", "x86_64", "gnu") => Some("x86_64-unknown-linux-gnu"),
        _ => None,
    };
    Ok(MachineHostInfo {
        system: (*system).into(),
        architecture: (*architecture).into(),
        home: (*home).into(),
        target: target.map(str::to_owned),
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn ensure_time(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    Ok(())
}

fn unanswered(target: &MachineTarget) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("{} did not answer in time.", target.label()),
    )
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "machine bootstrap deadline")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_of_another_system_has_no_engine_target() {
        for system in [("Darwin", "x86_64"), ("FreeBSD", "arm64")] {
            let reply = format!(
                "{PROBE_MARK}\0{}\0{}\0\0/Users/fixture\0",
                system.0, system.1
            );
            assert_eq!(parse_probe(reply.as_bytes()).unwrap().target, None);
        }
    }

    #[test]
    fn the_probe_reply_skips_a_leading_login_banner() {
        assert!(PROBE.contains(&format!("printf '%s\\000' {PROBE_MARK} ")));
        let clean = b"cate-machine-probe-1\0Darwin\0arm64\0\0/Users/fixture\0";
        let parsed = parse_probe(clean).unwrap();
        assert_eq!(parsed.target.as_deref(), Some("aarch64-apple-darwin"));
        let mut bannered = b"Welcome to the fixture host\nLast login: today\n".to_vec();
        bannered.extend_from_slice(clean);
        assert_eq!(parse_probe(&bannered).unwrap(), parsed);
        assert!(parse_probe(b"Darwin\0arm64\0\0/Users/fixture\0").is_err());
    }
}
