use cate_model::EpochId;
use cate_protocol::terminal_screen::{Cursor, Delta, Frame, Packet, ScreenError};
use std::sync::Arc;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenAttachment(u64);
/// Pure screen projection. No PTY bytes, native parser, clock or action authority.
#[derive(Default)]
pub struct ScreenProjection {
    generation: u64,
    binding: Option<(EpochId, u64)>,
    frame: Option<Arc<Frame>>,
    last_delta: Option<Delta>,
}
impl ScreenProjection {
    pub fn attach(
        &mut self,
        epoch: EpochId,
        terminal: u64,
    ) -> Result<ScreenAttachment, ScreenError> {
        if terminal == 0 {
            return Err(ScreenError::Invalid);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(ScreenError::Exhausted)?;
        self.binding = Some((epoch, terminal));
        self.frame = None;
        self.last_delta = None;
        Ok(ScreenAttachment(self.generation))
    }
    pub fn disconnect(&mut self, attachment: ScreenAttachment) {
        if attachment.0 == self.generation {
            self.binding = None;
            self.frame = None;
            self.last_delta = None;
        }
    }
    pub fn frame(&self) -> Option<&Frame> {
        self.frame.as_deref()
    }
    /// The frame to keep beyond the next update, without a copy.
    pub fn shared_frame(&self) -> Option<Arc<Frame>> {
        self.frame.clone()
    }
    pub fn cursor(&self) -> Option<&Cursor> {
        self.frame.as_ref().map(|f| &f.cursor)
    }
    pub fn install(
        &mut self,
        attachment: ScreenAttachment,
        packet: Packet,
    ) -> Result<bool, ScreenError> {
        if attachment.0 != self.generation || self.binding.is_none() {
            return Ok(false);
        }
        let cursor = match &packet {
            Packet::Snapshot(s) => &s.cursor,
            Packet::Delta(d) => &d.to,
        };
        let binding = self.binding.as_ref().ok_or(ScreenError::BaseMismatch)?;
        if cursor.epoch != binding.0 || cursor.terminal != binding.1 {
            return Err(ScreenError::BaseMismatch);
        }
        match packet {
            Packet::Snapshot(snapshot) => {
                let next = Frame::from_snapshot(snapshot)?;
                if let Some(current) = &self.frame {
                    if next.metadata.clipboard_requests_denied
                        < current.metadata.clipboard_requests_denied
                        || (current.metadata.blocked && !next.metadata.blocked)
                    {
                        return Err(ScreenError::Conflict);
                    }
                    if next.cursor.revision < current.cursor.revision {
                        return Err(ScreenError::BaseMismatch);
                    }
                    if next.cursor == current.cursor {
                        return if next == **current {
                            Ok(false)
                        } else {
                            Err(ScreenError::Conflict)
                        };
                    }
                }
                self.frame = Some(Arc::new(next));
                self.last_delta = None;
            }
            Packet::Delta(delta) => {
                let current = self.frame.as_ref().ok_or(ScreenError::BaseMismatch)?;
                if delta.to == current.cursor {
                    return if self.last_delta.as_ref() == Some(&delta) {
                        Ok(false)
                    } else {
                        Err(ScreenError::Conflict)
                    };
                }
                let next = current.apply(&delta)?;
                self.frame = Some(Arc::new(next));
                self.last_delta = Some(delta);
            }
        }
        Ok(true)
    }
}
