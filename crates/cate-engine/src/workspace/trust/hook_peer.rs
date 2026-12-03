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
                cate_model::AgentProvider::ClaudeCode
                    | cate_model::AgentProvider::Codex
                    | cate_model::AgentProvider::Grok
            ) && self.descends_from(owner))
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
