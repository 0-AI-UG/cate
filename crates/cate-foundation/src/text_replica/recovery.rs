use super::*;
use crate::{SigningKey, verify_signature};

const PREFIX: &[u8] = b"cate-private-text-checkpoint-v1\0";
const OVERHEAD: usize = 16384;
impl TextCheckpoint {
    /// Authenticate only an opaque native-generated checkpoint. The selected
    /// private key/context belong to native composition, never checkpoint input.
    pub fn seal(&self, key: &SigningKey, context: [u8; 32]) -> Result<Vec<u8>, E> {
        let mut bytes = Vec::new();
        bytes.extend(PREFIX);
        bytes.extend(context);
        bytes.extend(self.data.buffer.as_bytes());
        bytes.extend(self.actor.as_bytes());
        let usage = self.data.usage;
        bytes.extend(usage.operations.to_le_bytes());
        bytes.extend(usage.changes.to_le_bytes());
        bytes.extend(usage.actors.to_le_bytes());
        bytes.extend(usage.raw_bytes.to_le_bytes());
        bytes.extend((self.data.version.heads.len() as u16).to_le_bytes());
        for head in &self.data.version.heads {
            bytes.extend(head);
        }
        bytes.extend(self.data.digest);
        bytes.extend((self.data.bytes.len() as u32).to_le_bytes());
        bytes.extend(&self.data.bytes);
        let signature = key.sign(&bytes).map_err(|_| E::InvalidReplica)?;
        bytes.extend(signature);
        Ok(bytes)
    }
}
struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], E> {
        let bytes = self.0.get(..N).ok_or(E::InvalidReplica)?;
        let value = bytes.try_into().map_err(|_| E::InvalidReplica)?;
        self.0 = &self.0[N..];
        Ok(value)
    }
}
impl TextReplica {
    /// Restore authenticated private recovery data. `public` and `context` must
    /// be selected by native composition, never read from the supplied envelope.
    /// General wire/untrusted Automerge admission remains unavailable.
    pub fn recover_sealed(
        bytes: &[u8],
        public: &[u8],
        context: [u8; 32],
        limits: TextLimits,
    ) -> Result<Self, E> {
        if !limits.valid() {
            return Err(E::InvalidLimits);
        }
        if bytes.len() > limits.max_checkpoint_bytes as usize + OVERHEAD {
            return Err(E::Limit);
        }
        let signed_len = bytes.len().checked_sub(64).ok_or(E::InvalidReplica)?;
        verify_signature(public, &bytes[..signed_len], &bytes[signed_len..])
            .map_err(|_| E::InvalidReplica)?;
        let mut r = Reader(&bytes[..signed_len]);
        if !r.0.starts_with(PREFIX) {
            return Err(E::InvalidReplica);
        }
        r.0 = &r.0[PREFIX.len()..];
        if r.take::<32>()? != context {
            return Err(E::InvalidReplica);
        }
        let buffer = TextBufferId::new(r.take()?)?;
        let actor = TextActorId::new(r.take()?)?;
        let usage = TextHistoryUsage {
            operations: u64::from_le_bytes(r.take()?),
            changes: u64::from_le_bytes(r.take()?),
            actors: u16::from_le_bytes(r.take()?),
            raw_bytes: u64::from_le_bytes(r.take()?),
        };
        check_usage(usage, limits)?;
        let count = u16::from_le_bytes(r.take()?) as usize;
        if !(1..=256).contains(&count) {
            return Err(E::InvalidReplica);
        }
        let mut heads = Vec::with_capacity(count);
        for _ in 0..count {
            heads.push(r.take()?);
        }
        let version = TextVersion { heads };
        if !version.valid() {
            return Err(E::InvalidReplica);
        }
        let digest = r.take()?;
        let length = u32::from_le_bytes(r.take()?) as usize;
        if length > limits.max_checkpoint_bytes as usize {
            return Err(E::Limit);
        }
        if r.0.len() != length {
            return Err(E::InvalidReplica);
        }
        let data = Checkpoint {
            buffer,
            bytes: r.0.to_vec(),
            digest,
            version,
            usage,
        };
        Self::load(&data, actor, limits)
    }
}
