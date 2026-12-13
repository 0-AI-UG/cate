use rustix::process::{Pid, getpgid, getsid};

/// A peer identity obtained from the local socket before protocol admission.
#[derive(Clone, Copy)]
pub(crate) struct HookPeer {
    pid: u32,
    #[cfg(target_os = "macos")]
    native: Option<cate_foundation::NativeProcessPeer>,
}

impl HookPeer {
    pub(crate) fn observe(pid: u32, _socket: &impl std::os::fd::AsFd) -> Self {
        Self {
            pid,
            #[cfg(target_os = "macos")]
            native: cate_foundation::NativeProcessPeer::observe(_socket, pid),
        }
    }

    pub(super) fn belongs_to(self, owner: Pid, provider: cate_model::AgentProvider) -> bool {
        let Some(peer) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) else {
            return false;
        };
        peer == owner
            || getsid(Some(peer)).ok() == Some(owner)
            || (matches!(
                provider,
                cate_model::AgentProvider::ClaudeCode | cate_model::AgentProvider::Codex
            ) && self.descends_from(owner))
    }

    /// Whether this peer is, or was started by, a process of `job`, a process
    /// group in the session of `shell`. A hook often has its own group.
    pub(super) fn runs_in(self, shell: Pid, job: Pid) -> bool {
        self.lineage(shell).is_some_and(|lineage| {
            lineage.iter().any(|pid| {
                getpgid(Some(*pid)).ok() == Some(job) && getsid(Some(*pid)).ok() == Some(shell)
            })
        })
    }

    #[cfg(target_os = "macos")]
    fn descends_from(self, owner: Pid) -> bool {
        self.lineage(owner).is_some()
    }

    /// The verified processes from this peer up to `owner`, both included.
    #[cfg(target_os = "macos")]
    fn lineage(self, owner: Pid) -> Option<Vec<Pid>> {
        use cate_foundation::NativeProcessIdentity;

        // These providers can start command hooks in a new Unix session.
        // The socket peer must still have live ancestry to the owned agent child.
        // The process owner holds the unreaped Child throughout this check.
        const MAX_LINKS: usize = 16;
        let native = self.native?;
        let observed = native.identity()?;
        let owner = owner.as_raw_pid() as u32;
        let mut chain = Vec::with_capacity(MAX_LINKS);
        chain.push(observed);
        while chain.len() < MAX_LINKS {
            let child = chain[chain.len() - 1];
            if child.parent <= 1 || chain.iter().any(|seen| seen.pid == child.parent) {
                return None;
            }
            let parent = NativeProcessIdentity::observe(child.parent)?;
            if parent.uid != observed.uid || parent.birth > child.birth {
                return None;
            }
            chain.push(parent);
            if parent.pid == owner {
                // Recheck the entire chain, from owner back to the exact
                // connecting process. An exit, reuse, or reparenting fails closed.
                let current = chain.iter().skip(1).rev().all(|snapshot| {
                    NativeProcessIdentity::observe(snapshot.pid) == Some(*snapshot)
                }) && native.identity() == Some(observed);
                return current.then(|| {
                    chain
                        .iter()
                        .filter_map(|process| Pid::from_raw(process.pid as i32))
                        .collect()
                });
            }
        }
        None
    }

    #[cfg(not(target_os = "macos"))]
    fn descends_from(self, _: Pid) -> bool {
        false
    }

    /// The processes from this peer up to `shell`, all in its session.
    #[cfg(not(target_os = "macos"))]
    fn lineage(self, shell: Pid) -> Option<Vec<Pid>> {
        const MAX_LINKS: usize = 16;
        let mut pid = i32::try_from(self.pid).ok().and_then(Pid::from_raw)?;
        let mut chain = Vec::with_capacity(MAX_LINKS);
        while chain.len() < MAX_LINKS {
            if getsid(Some(pid)).ok() != Some(shell) {
                return None;
            }
            chain.push(pid);
            if pid == shell {
                return Some(chain);
            }
            let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.as_raw_pid())).ok()?;
            // The name before the last parenthesis can hold anything.
            let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
            pid = Pid::from_raw(parent.parse().ok()?)?;
        }
        None
    }
}

/// Whether `job` still leads a process group in the session of `shell`.
pub(super) fn leads_job(shell: Pid, job: Pid) -> bool {
    getpgid(Some(job)).ok() == Some(job) && getsid(Some(job)).ok() == Some(shell)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use cate_foundation::NativeProcessIdentity;
    use cate_test_support::TestRun;
    use std::{fs, path::Path, process::Stdio, time::Duration};
    use tokio::{io::AsyncReadExt, net::UnixListener, process::Command, time::timeout};

    #[tokio::test]
    #[ignore = "spawned only inside a disposable native ancestry fixture"]
    async fn connect_from_a_detached_leaf() {
        let session = rustix::process::setsid().unwrap();
        assert_eq!(session, rustix::process::getpid());
        let socket = std::env::var_os("CATE_FIXTURE_ANCESTRY_SOCKET").unwrap();
        let mut peer = tokio::net::UnixStream::connect(socket).await.unwrap();
        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_bounded_native_ancestry_walk_refuses_an_overlong_detached_chain() {
        for (depth, accepted) in [(3_u32, true), (20_u32, false)] {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let socket = fixture.root().join("peer.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let script = fixture.root().join("chain.sh");
            fs::write(
                &script,
                r#"if [ "$1" -gt 0 ]; then
    /bin/sh "$0" "$(($1 - 1))" &
else
    "$CATE_FIXTURE_ANCESTRY_BINARY" --ignored --exact workspace::trust::hook_peer::tests::connect_from_a_detached_leaf &
fi
wait "$!"
"#,
            )
            .unwrap();
            let mut child = Command::new("/bin/sh")
                .arg(&script)
                .arg(depth.to_string())
                .env_clear()
                .env("CATE_FIXTURE_ANCESTRY_SOCKET", &socket)
                .env(
                    "CATE_FIXTURE_ANCESTRY_BINARY",
                    std::env::current_exe().unwrap(),
                )
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let owner = child.id().unwrap();
            let (stream, _) = timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("disposable detached leaf did not connect")
                .unwrap();
            let leaf = stream.peer_cred().unwrap().pid().unwrap();
            let leaf_pid = Pid::from_raw(leaf).unwrap();
            let owner_pid = Pid::from_raw(i32::try_from(owner).unwrap()).unwrap();
            assert_eq!(getsid(Some(leaf_pid)).unwrap(), leaf_pid);
            assert_ne!(leaf_pid, owner_pid);

            let mut ancestor = u32::try_from(leaf).unwrap();
            for _ in 0..=depth {
                assert_ne!(ancestor, owner);
                ancestor = NativeProcessIdentity::observe(ancestor).unwrap().parent;
            }
            assert_eq!(ancestor, owner);

            let peer = HookPeer::observe(u32::try_from(leaf).unwrap(), &stream);
            assert_eq!(
                peer.belongs_to(owner_pid, cate_model::AgentProvider::ClaudeCode),
                accepted
            );
            drop(stream);
            assert!(
                timeout(Duration::from_secs(5), child.wait())
                    .await
                    .expect("the ancestry fixture chain did not retire")
                    .unwrap()
                    .success()
            );
        }
    }
}
