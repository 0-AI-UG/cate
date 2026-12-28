use rustix::process::{Pid, getsid};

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

    /// The nearest of the peer and the processes above it, up to `owner`,
    /// that `is` says yes to.
    pub(super) fn first_above(self, owner: Pid, is: impl Fn(u32) -> bool) -> Option<u32> {
        let owner = owner.as_raw_pid() as u32;
        let mut pid = self.pid;
        for _ in 0..MAX_ANCESTORS {
            if is(pid) {
                return Some(pid);
            }
            if pid == owner {
                break;
            }
            pid = parent_of(pid)?;
        }
        None
    }

    #[cfg(target_os = "macos")]
    fn descends_from(self, owner: Pid) -> bool {
        use cate_foundation::NativeProcessIdentity;

        // These providers can start command hooks in a new Unix session.
        // The socket peer must still have live ancestry to the owned agent child.
        // The process owner holds the unreaped Child throughout this check.
        const MAX_LINKS: usize = 16;
        let Some(native) = self.native else {
            return false;
        };
        let Some(observed) = native.identity() else {
            return false;
        };
        let owner = owner.as_raw_pid() as u32;
        let mut chain = Vec::with_capacity(MAX_LINKS);
        chain.push(observed);
        while chain.len() < MAX_LINKS {
            let child = chain[chain.len() - 1];
            if child.parent <= 1 || chain.iter().any(|seen| seen.pid == child.parent) {
                return false;
            }
            let Some(parent) = NativeProcessIdentity::observe(child.parent) else {
                return false;
            };
            if parent.uid != observed.uid || parent.birth > child.birth {
                return false;
            }
            chain.push(parent);
            if parent.pid == owner {
                // Recheck the entire chain, from owner back to the exact
                // connecting process. An exit, reuse, or reparenting fails closed.
                return chain.iter().skip(1).rev().all(|snapshot| {
                    NativeProcessIdentity::observe(snapshot.pid) == Some(*snapshot)
                }) && native.identity() == Some(observed);
            }
        }
        false
    }

    #[cfg(not(target_os = "macos"))]
    fn descends_from(self, _: Pid) -> bool {
        false
    }
}

const MAX_ANCESTORS: usize = 16;

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    let parent = cate_foundation::NativeProcessIdentity::observe(pid)?.parent;
    (parent > 1).then_some(parent)
}

#[cfg(not(target_os = "macos"))]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name before the fields can hold anything.
    let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
    parent.parse().ok().filter(|parent| *parent > 1)
}

/// Whether `pid` runs under `above`.
pub(super) fn runs_under(pid: u32, above: u32) -> bool {
    std::iter::successors(parent_of(pid), |pid| parent_of(*pid))
        .take(MAX_ANCESTORS)
        .any(|parent| parent == above)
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
