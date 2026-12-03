//! Seatbelt confinement for directly launched resource hosts.
//!
//! A resource host serves pinned PDF and diagram assets and snapshots
//! documents into its private profile. Its policy denies by default and adds
//! the system baseline, the host executable, read access to the pinned stages
//! and read/write access to the profile. It has no network, process launch or
//! service lookup beyond that baseline. Servo page hosts use the broker and
//! remain unconfined until their Servo requirements are verified.

use std::{
    fs::File,
    io::{self, Read},
    os::fd::OwnedFd,
    path::Path,
};
use tokio::process::Command;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Build the confined launch command. The caller appends the host arguments.
pub(super) fn command(executable: &Path, profile: &Path, stages: &[&Path]) -> io::Result<Command> {
    let executable = executable.canonicalize()?;
    let mut policy = String::from(
        "(version 1)\n(deny default)\n(import \"system.sb\")\n(allow file-read-metadata)\n",
    );
    let host = literal(&executable)?;
    policy.push_str(&format!(
        "(allow process-exec file-read* (literal {host}))\n"
    ));
    policy.push_str(&format!(
        "(allow file-read* file-write* (subpath {}))\n",
        literal(&profile.canonicalize()?)?
    ));
    for stage in stages {
        policy.push_str(&format!(
            "(allow file-read* (subpath {}))\n",
            literal(&stage.canonicalize()?)?
        ));
    }
    let mut command = Command::new(SANDBOX_EXEC);
    command.arg("-p").arg(policy).arg(executable);
    Ok(command)
}

/// Copy a bounded prefix of the host's diagnostics to the desktop's stderr
/// and drain the rest so the host never blocks on a full pipe.
#[cfg_attr(test, allow(dead_code))]
pub(super) fn forward_diagnostics(diagnostics: OwnedFd) {
    const LIMIT: u64 = 64 * 1024;
    let _ = std::thread::Builder::new()
        .name("browser-host-diagnostics".into())
        .spawn(move || {
            let mut diagnostics = File::from(diagnostics);
            let _ = io::copy(&mut (&mut diagnostics).take(LIMIT), &mut io::stderr());
            let _ = io::copy(&mut diagnostics, &mut io::sink());
        });
}

fn literal(path: &Path) -> io::Result<String> {
    let text = path
        .to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser sandbox paths must be printable UTF-8",
            )
        })?;
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, path::PathBuf, process::Stdio};

    async fn copy(policy: &TestRun, source: &Path, destination: &Path) -> bool {
        let root = policy.root();
        let mut command = command(
            Path::new("/bin/cp"),
            &root.join("profile"),
            &[&root.join("stage")],
        )
        .unwrap();
        command
            .arg(source)
            .arg(destination)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .unwrap()
            .success()
    }

    #[tokio::test]
    async fn resource_host_policy_confines_reads_to_stages_and_writes_to_the_profile() {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        for directory in ["profile", "stage", "outside"] {
            fs::create_dir(root.join(directory)).unwrap();
        }
        fs::write(root.join("stage/asset"), b"pinned").unwrap();
        fs::write(root.join("outside/secret"), b"private").unwrap();

        assert!(copy(&run, &root.join("stage/asset"), &root.join("profile/copy")).await);
        assert_eq!(fs::read(root.join("profile/copy")).unwrap(), b"pinned");
        assert!(
            !copy(
                &run,
                &root.join("outside/secret"),
                &root.join("profile/leak")
            )
            .await
        );
        assert!(!root.join("profile/leak").exists());
        assert!(
            !copy(
                &run,
                &root.join("stage/asset"),
                &root.join("outside/escape")
            )
            .await
        );
        assert!(!root.join("outside/escape").exists());
        assert!(!copy(&run, &root.join("stage/asset"), &root.join("stage/changed")).await);
        assert!(!root.join("stage/changed").exists());
    }

    #[test]
    fn policy_literals_escape_quotes_and_reject_control_characters() {
        assert_eq!(
            literal(&PathBuf::from("/a \"b\"\\c")).unwrap(),
            "\"/a \\\"b\\\"\\\\c\""
        );
        assert_eq!(
            literal(&PathBuf::from("/a\n(allow default)"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
