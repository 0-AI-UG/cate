use super::{DeviceKey, DirectPolicy, DirectRuntimeAccess, stopped_approval};
use cate_foundation::{JsonStore, fill_random, verify_hmac_sha256};
use cate_protocol::{pairing::DirectInvitation, rendezvous::WorkspaceScope};
use cate_transport::{DirectIdentity, DirectPairingListener};
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    num::NonZeroU64,
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::{sync::watch, task::JoinSet, time::Instant};

const LIFETIME: Duration = Duration::from_secs(120);
const SCOPE_FILE: &str = "direct-pairing-scope.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredScope {
    version: u32,
    workspace: String,
    scope: WorkspaceScope,
}

impl StoredScope {
    fn valid(&self) -> bool {
        self.version == 1
            && self.workspace.len() == 32
            && self.workspace.bytes().all(|byte| byte.is_ascii_hexdigit())
    }
}

/// A live host-created invitation. Share its secret only with the expected
/// device. The recipient pins `runtime_key` and derives each connection proof
/// by HMAC-SHA256 of its TLS binding using `secret` as the key.
pub struct DirectPairingInvitation {
    pub address: SocketAddr,
    pub runtime_key: DeviceKey,
    pub secret: [u8; 32],
    pub expires_at: Instant,
}

#[derive(Default)]
pub(super) struct InvitationSlot {
    current: Weak<PendingInvitation>,
    tasks: JoinSet<()>,
}

struct PendingInvitation {
    id: NonZeroU64,
    device: DeviceKey,
    expires_at: Instant,
    phase: watch::Sender<InvitationPhase>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InvitationPhase {
    Pending,
    Cancelled,
    Redeemed,
}

impl PendingInvitation {
    fn active(&self) -> bool {
        Instant::now() < self.expires_at && *self.phase.borrow() == InvitationPhase::Pending
    }
}

enum InvitationProof {
    Legacy([u8; 32]),
    Portable(DirectInvitation),
}

impl InvitationProof {
    fn accepts(&self, binding: &[u8; 32], proof: &[u8; 32]) -> bool {
        match self {
            Self::Legacy(secret) => verify_hmac_sha256(secret, binding, proof),
            Self::Portable(invitation) => verify_hmac_sha256(
                &invitation.secret,
                &invitation.proof_message(binding),
                proof,
            ),
        }
    }
}

impl DirectRuntimeAccess {
    /// Explicitly offer workspace access to one expected TLS identity as this
    /// runtime's machine user. An invitation is valid only at this endpoint.
    pub fn invite(&self, expected_device: &DeviceKey) -> io::Result<DirectPairingInvitation> {
        self.issue_invitation(expected_device, false, |_, invitation| {
            let proof = InvitationProof::Legacy(invitation.secret);
            Ok((invitation, proof))
        })
        .map(|(_, invitation)| invitation)
    }

    /// Offer portable workspace access to one expected TLS identity. An
    /// externally reachable IP may substitute for the listeners' bound IPs;
    /// both invitation ports are always taken from the bound listeners.
    /// An approved device can redeem a fresh invitation to recover its local
    /// pairing record without revoking its durable workspace grant.
    pub fn invite_portable(
        &self,
        expected_device: &DeviceKey,
        advertised_ip: Option<IpAddr>,
    ) -> io::Result<DirectInvitation> {
        self.invite_portable_with_id(expected_device, advertised_ip)
            .map(|(_, invitation)| invitation)
    }

    pub(crate) fn invite_portable_with_id(
        &self,
        expected_device: &DeviceKey,
        advertised_ip: Option<IpAddr>,
    ) -> io::Result<(NonZeroU64, DirectInvitation)> {
        self.issue_invitation(expected_device, true, |policy, invitation| {
            if policy.link.is_some() && advertised_ip.is_some_and(|ip| ip != self.local_addr().ip())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Same-network invitations use the Direct listen address",
                ));
            }
            let advertised = |bound: SocketAddr| {
                advertised_ip
                    .map(|ip| SocketAddr::new(ip, bound.port()))
                    .unwrap_or(bound)
            };
            let portable = DirectInvitation {
                workspace: policy.portable_scope()?,
                runtime_key: invitation.runtime_key,
                guest_key: *expected_device,
                endpoint: advertised(invitation.address),
                direct: advertised(self.local_addr()),
                secret: invitation.secret,
            };
            if !portable.valid() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a portable invitation requires concrete reachable endpoints",
                ));
            }
            let proof = InvitationProof::Portable(portable.clone());
            Ok((portable, proof))
        })
    }

    fn issue_invitation<T>(
        &self,
        expected_device: &DeviceKey,
        allow_approved: bool,
        prepare: impl FnOnce(&DirectPolicy, DirectPairingInvitation) -> io::Result<(T, InvitationProof)>,
    ) -> io::Result<(NonZeroU64, T)> {
        if !DirectIdentity::valid_public_key(expected_device) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid direct device key",
            ));
        }
        let policy = self.policy.upgrade().ok_or_else(stopped_approval)?;
        let executor = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
        let _edit = policy.begin_edit()?;
        let mut pending = policy.invitation.lock().map_err(|_| lock_error())?;
        if !allow_approved && policy.approved.borrow().contains_key(expected_device) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "direct device is already approved",
            ));
        }
        if let Some(previous) = pending.current.upgrade() {
            if previous.active() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "a direct pairing invitation is already active",
                ));
            }
            let expired = *previous.phase.borrow() == InvitationPhase::Pending;
            if expired {
                previous.phase.send_replace(InvitationPhase::Cancelled);
            }
        }
        let previous = policy
            .invitation_ids
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
                last.checked_add(1)
            })
            .map_err(|_| io::Error::other("Direct invitation IDs exhausted"))?;
        let id = NonZeroU64::new(previous + 1).expect("incremented invitation ID");
        let mut secret = [0; 32];
        fill_random(&mut secret)?;
        let listener = policy.listener.pairing_listener(expected_device)?;
        let expires_at = Instant::now() + LIFETIME;
        let (invitation, proof) = prepare(
            &policy,
            DirectPairingInvitation {
                address: listener.local_addr()?,
                runtime_key: *policy.listener.runtime_key(),
                secret,
                expires_at,
            },
        )?;
        let approval_owner = self.policy.clone();
        let mut accepting = policy.accepting.subscribe();
        let attempt = Arc::new(PendingInvitation {
            id,
            device: *expected_device,
            expires_at,
            phase: watch::Sender::new(InvitationPhase::Pending),
        });
        let mut phase = attempt.phase.subscribe();
        pending.current = Arc::downgrade(&attempt);
        while pending.tasks.try_join_next().is_some() {}
        pending.tasks.spawn_on(
            async move {
                tokio::select! {
                    biased;
                    _ = accepting.wait_for(|accepting| !accepting) => {},
                    _ = phase.wait_for(|phase| *phase == InvitationPhase::Cancelled) => {},
                    _ = serve_invitation(listener, approval_owner, attempt, proof) => {},
                }
            },
            &executor,
        );
        Ok((id, invitation))
    }

    /// Retire only this exact invitation without touching a device grant.
    pub(crate) fn cancel_exact_invitation(&self, id: NonZeroU64) -> io::Result<bool> {
        let policy = self.policy.upgrade().ok_or_else(stopped_approval)?;
        let _edit = policy.begin_edit()?;
        let mut pending = policy.invitation.lock().map_err(|_| lock_error())?;
        let Some(invitation) = pending
            .current
            .upgrade()
            .filter(|entry| entry.id == id && entry.active())
        else {
            return Ok(false);
        };
        invitation.phase.send_replace(InvitationPhase::Cancelled);
        pending.current = Weak::new();
        Ok(true)
    }
}

impl DirectPolicy {
    pub(super) async fn drain_invitations(&self) {
        let Ok(mut tasks) = self
            .invitation
            .lock()
            .map(|mut slot| std::mem::take(&mut slot.tasks))
        else {
            return;
        };
        while tasks.join_next().await.is_some() {}
    }

    pub(super) fn pending_invitation(&self) -> io::Result<Option<(NonZeroU64, DeviceKey)>> {
        let pending = self.invitation.lock().map_err(|_| lock_error())?;
        Ok(pending
            .current
            .upgrade()
            .filter(|entry| entry.active())
            .map(|entry| (entry.id, entry.device)))
    }

    fn portable_scope(&self) -> io::Result<WorkspaceScope> {
        if let Some(config) = self.advertisement.borrow().as_ref() {
            return Ok(config.scope());
        }
        if let Some(scope) = self.pairing_scope.get() {
            return Ok(*scope);
        }
        // The caller holds the direct edit permit and the runtime's workspace
        // lease. Keep this beside the grants to preserve their storage schema.
        let paths = self.workspace_lease.paths();
        let mut store = JsonStore::new(
            &paths.directory().join(SCOPE_FILE),
            4096,
            StoredScope::valid,
        )
        .map_err(io::Error::other)?;
        let scope = if let Some(record) = store.load_strict().map_err(io::Error::other)? {
            if record.workspace != paths.runtime_id() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "pairing scope belongs to another workspace",
                ));
            }
            record.scope
        } else {
            let mut scope = [0; 32];
            fill_random(&mut scope)?;
            store
                .save(&StoredScope {
                    version: 1,
                    workspace: paths.runtime_id().into(),
                    scope,
                })
                .map_err(io::Error::other)?;
            scope
        };
        Ok(*self.pairing_scope.get_or_init(|| scope))
    }

    pub(super) fn cancel_invitation(&self, key: &DeviceKey) -> io::Result<()> {
        let mut pending = self.invitation.lock().map_err(|_| lock_error())?;
        if let Some(invitation) = pending
            .current
            .upgrade()
            .filter(|pending| pending.device == *key)
        {
            invitation.phase.send_replace(InvitationPhase::Cancelled);
            pending.current = Weak::new();
        }
        Ok(())
    }
}

async fn serve_invitation(
    mut listener: DirectPairingListener,
    policy: Weak<DirectPolicy>,
    invitation: Arc<PendingInvitation>,
    expected: InvitationProof,
) {
    let expires_at = invitation.expires_at;
    let can_recover = matches!(&expected, InvitationProof::Portable(_));
    while Instant::now() < expires_at {
        let Ok(attempt) = listener.accept(expires_at).await else {
            continue;
        };
        let (binding, proof) = attempt.proof();
        if !expected.accepts(binding, proof) {
            continue;
        }
        let Some(policy) = policy.upgrade() else {
            return;
        };
        if redeem_invitation(policy, invitation.clone(), attempt.deadline(), can_recover).await {
            let _ = attempt.acknowledge().await;
            return;
        }
    }
}

async fn redeem_invitation(
    policy: Arc<DirectPolicy>,
    invitation: Arc<PendingInvitation>,
    deadline: Instant,
    can_recover: bool,
) -> bool {
    let Ok(Ok(permit)) =
        tokio::time::timeout_at(deadline, policy.edits.clone().acquire_owned()).await
    else {
        return false;
    };
    if Instant::now() >= deadline {
        return false;
    }
    let saved = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if !*policy.accepting.borrow()
            || !invitation.active()
            || policy.link.is_some_and(|link| !link.is_current())
            || Instant::now() >= deadline
        {
            return Ok(false);
        }
        let redeemed = policy.change(&invitation.device, true)? || can_recover;
        if redeemed {
            // Mark consumed before releasing the permit. Exact cancellation
            // arriving before the network acknowledgment must lose this race.
            invitation.phase.send_replace(InvitationPhase::Redeemed);
        }
        Ok::<_, io::Error>(redeemed)
    })
    .await;
    matches!(saved, Ok(Ok(true)))
}

fn lock_error() -> io::Error {
    io::Error::other("direct pairing owner lock poisoned")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::{SigningKey, hmac_sha256};
    use cate_test_support::TestRun;
    use std::{fs, path::Path};

    fn key() -> DeviceKey {
        let (_, secret) = SigningKey::generate().unwrap();
        *DirectIdentity::from_pkcs8(secret.as_bytes())
            .unwrap()
            .public_key()
    }

    #[tokio::test(start_paused = true)]
    async fn expired_and_revoked_invitations_release_the_slot_before_their_tasks_drop() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let (_, host_secret) = SigningKey::generate().unwrap();
        let host = DirectIdentity::from_pkcs8(host_secret.as_bytes()).unwrap();
        let access = runtime
            .configure_direct(SocketAddr::from(([127, 0, 0, 1], 0)), &host)
            .await
            .unwrap();
        let policy = access.policy.upgrade().unwrap();
        let retained = || policy.invitation.lock().unwrap().current.upgrade().unwrap();
        let guest = key();
        let issue = || access.invite_portable_with_id(&guest, None);

        let (first, _) = issue().unwrap();
        // Keep the first invitation alive to model a listener not yet reaped.
        let expired = retained();
        assert!(matches!(issue(), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
        tokio::time::advance(LIFETIME).await;
        assert!(policy.pending_invitation().unwrap().is_none());

        let (second, _) = issue().unwrap();
        assert_ne!(second, first);
        assert!(*expired.phase.borrow() == InvitationPhase::Cancelled);
        assert!(!access.cancel_exact_invitation(first).unwrap());

        let revoked = retained();
        assert!(!access.revoke(&guest).await.unwrap());
        assert!(policy.pending_invitation().unwrap().is_none());
        let (third, _) = issue().unwrap();
        assert_ne!(third, second);
        assert!(*revoked.phase.borrow() == InvitationPhase::Cancelled);
        assert!(!access.cancel_exact_invitation(second).unwrap());
        assert_eq!(policy.pending_invitation().unwrap(), Some((third, guest)));
    }

    #[tokio::test]
    async fn an_attempt_expiring_behind_an_edit_leaves_the_invitation_redeemable() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let config = crate::EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let (_, host_secret) = SigningKey::generate().unwrap();
        let host = DirectIdentity::from_pkcs8(host_secret.as_bytes()).unwrap();
        let access = runtime
            .configure_direct(SocketAddr::from(([127, 0, 0, 1], 0)), &host)
            .await
            .unwrap();
        let guest = key();
        let (id, _) = access.invite_portable_with_id(&guest, None).unwrap();
        let policy = access.policy.upgrade().unwrap();
        let invitation = policy.invitation.lock().unwrap().current.upgrade().unwrap();
        let permit = policy.begin_edit().unwrap();
        let registry = config.runtime.directory().join("direct-devices.json");

        tokio::time::pause();
        let duration = Duration::from_secs(1);
        let deadline = Instant::now() + duration;
        let waiting = tokio::spawn(redeem_invitation(
            policy.clone(),
            invitation.clone(),
            deadline,
            true,
        ));
        tokio::task::yield_now().await;
        tokio::time::advance(duration).await;
        assert!(!waiting.await.unwrap());
        assert_eq!(policy.pending_invitation().unwrap(), Some((id, guest)));
        assert!(!policy.approved.borrow().contains_key(&guest));
        assert!(!registry.exists());
        drop(permit);
        tokio::time::resume();

        assert!(!redeem_invitation(policy.clone(), invitation.clone(), deadline, true).await);
        assert!(
            redeem_invitation(
                policy.clone(),
                invitation,
                Instant::now() + Duration::from_secs(5),
                true
            )
            .await
        );
        assert_eq!(policy.pending_invitation().unwrap(), None);
        assert!(policy.approved.borrow().contains_key(&guest));
        assert!(registry.is_file());
    }

    #[test]
    fn portable_proof_requires_issued_scope_addresses_and_pins() {
        let invitation = DirectInvitation {
            workspace: [1; 32],
            runtime_key: key(),
            guest_key: key(),
            endpoint: "127.0.0.1:31234".parse().unwrap(),
            direct: "127.0.0.1:31235".parse().unwrap(),
            secret: [2; 32],
        };
        let expected = InvitationProof::Portable(invitation.clone());
        let binding = [3; 32];
        let proof = |invitation: &DirectInvitation| {
            hmac_sha256(&invitation.secret, &invitation.proof_message(&binding))
        };
        assert!(expected.accepts(&binding, &proof(&invitation)));
        assert!(!expected.accepts(&[4; 32], &proof(&invitation)));
        assert!(!expected.accepts(&binding, &hmac_sha256(&invitation.secret, &binding)));

        for changed in [
            DirectInvitation {
                workspace: [4; 32],
                ..invitation.clone()
            },
            DirectInvitation {
                runtime_key: key(),
                ..invitation.clone()
            },
            DirectInvitation {
                guest_key: key(),
                ..invitation.clone()
            },
            DirectInvitation {
                endpoint: "127.0.0.1:31237".parse().unwrap(),
                ..invitation.clone()
            },
            DirectInvitation {
                direct: "127.0.0.1:31236".parse().unwrap(),
                ..invitation.clone()
            },
            DirectInvitation {
                endpoint: "127.0.0.2:31234".parse().unwrap(),
                direct: "127.0.0.2:31235".parse().unwrap(),
                ..invitation.clone()
            },
        ] {
            assert!(changed.valid());
            assert!(!expected.accepts(&binding, &proof(&changed)));
        }
    }
}
