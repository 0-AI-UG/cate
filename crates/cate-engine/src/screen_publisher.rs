use cate_protocol::terminal_screen::{
    self as screen, Cursor, Delta, Frame, MetadataPatch, Packet, Patch, ScreenEncoding, ScreenError,
};
use std::hash::{DefaultHasher, Hash, Hasher};
/// One acknowledged baseline and one retained packet. A slow observer cannot
/// queue frames or force PTY output replay; latest state stays with the owner.
#[derive(Default, Clone)]
pub struct ScreenPublisher {
    encoding: ScreenEncoding,
    acknowledged: Option<Frame>,
    pending: Option<(Frame, Packet)>,
}
impl ScreenPublisher {
    pub fn with_encoding(encoding: ScreenEncoding) -> Self {
        Self {
            encoding,
            ..Self::default()
        }
    }
    pub fn encoding(&self) -> ScreenEncoding {
        self.encoding
    }
    pub fn pending_bytes(&self) -> Result<Option<Vec<u8>>, ScreenError> {
        self.pending().map(|p| self.encoding.encode(p)).transpose()
    }
    pub fn reset(&mut self) {
        self.acknowledged = None;
        self.pending = None;
    }
    pub fn pending(&self) -> Option<&Packet> {
        self.pending.as_ref().map(|(_, p)| p)
    }
    pub fn prepare(&mut self, frame: Frame) -> Result<Option<&Packet>, ScreenError> {
        if self.pending.is_none() {
            if !frame.valid() {
                return Err(ScreenError::Invalid);
            }
            let packet = if let Some(previous) = &self.acknowledged {
                if frame.metadata.clipboard_requests_denied
                    < previous.metadata.clipboard_requests_denied
                    || (previous.metadata.blocked && !frame.metadata.blocked)
                {
                    return Err(ScreenError::Conflict);
                }
                if previous.cursor.epoch != frame.cursor.epoch
                    || previous.cursor.terminal != frame.cursor.terminal
                    || frame.cursor.revision < previous.cursor.revision
                {
                    return Err(ScreenError::BaseMismatch);
                }
                if previous.cursor == frame.cursor {
                    return if previous == &frame {
                        Ok(None)
                    } else {
                        Err(ScreenError::Conflict)
                    };
                }
                choose_packet(previous, &frame, self.encoding)?
            } else {
                Packet::Snapshot(frame.snapshot())
            };
            self.encoding.encode(&packet)?;
            self.pending = Some((frame, packet));
        }
        Ok(self.pending())
    }
    pub fn acknowledge(&mut self, cursor: &Cursor) -> Result<bool, ScreenError> {
        if self
            .acknowledged
            .as_ref()
            .is_some_and(|f| &f.cursor == cursor)
        {
            return Ok(false);
        }
        if self
            .pending
            .as_ref()
            .is_none_or(|(f, _)| &f.cursor != cursor)
        {
            return Err(ScreenError::BaseMismatch);
        }
        self.acknowledged = self.pending.take().map(|(f, _)| f);
        Ok(true)
    }
}
fn patches(old: &[screen::Cell], new: &[screen::Cell]) -> Vec<Patch> {
    let mut patches = Vec::new();
    let mut index = 0;
    while index < new.len() {
        if old[index] == new[index] {
            index += 1;
            continue;
        }
        let start = index;
        while index < new.len() && old[index] != new[index] {
            index += 1;
        }
        patches.push(Patch {
            start: start as u16,
            cells: screen::compress(&new[start..index]),
        });
    }
    patches
}
fn delta(previous: &Frame, next: &Frame, scroll: i16) -> Result<Packet, ScreenError> {
    let mut shifted = previous.clone();
    shifted.scroll(scroll)?;
    Ok(Packet::Delta(Delta {
        format: screen::FORMAT,
        from: previous.cursor.clone(),
        to: next.cursor.clone(),
        scroll,
        metadata: MetadataPatch::between(&previous.metadata, &next.metadata),
        patches: patches(&shifted.cells, &next.cells),
    }))
}
fn row_hashes(frame: &Frame) -> Vec<u64> {
    frame
        .cells
        .chunks(usize::from(frame.size.cols))
        .map(|row| {
            let mut hash = DefaultHasher::new();
            row.hash(&mut hash);
            hash.finish()
        })
        .collect()
}
fn choose_packet(
    previous: &Frame,
    next: &Frame,
    encoding: ScreenEncoding,
) -> Result<Packet, ScreenError> {
    let mut best = Packet::Snapshot(next.snapshot());
    let mut length = encoding.encode(&best)?.len();
    // Another place in the same revision has no order a delta could name.
    if previous.size != next.size || previous.cursor.revision >= next.cursor.revision {
        return Ok(best);
    }
    let direct = delta(previous, next, 0)?;
    let size = encoding.encode(&direct)?.len();
    if size < length {
        best = direct;
        length = size;
    }
    // Hashes select one candidate only. Exact cell comparisons produce patches,
    // so even a hash collision cannot corrupt the reconstructed frame.
    let old = row_hashes(previous);
    let new = row_hashes(next);
    let rows = old.len() as i16;
    let mut candidate = 0;
    let mut matches = 0;
    for shift in -(rows - 1)..rows {
        if shift == 0 {
            continue;
        }
        let score = (0..rows)
            .filter(|&row| {
                let source = row + shift;
                source >= 0 && source < rows && old[source as usize] == new[row as usize]
            })
            .count();
        if score > matches {
            matches = score;
            candidate = shift;
        }
    }
    if candidate != 0 {
        let scrolled = delta(previous, next, candidate)?;
        if encoding.encode(&scrolled)?.len() < length {
            best = scrolled;
        }
    }
    Ok(best)
}

// Capacity-based retained allocation accounting. Allocator overhead and temporary
// preparation are covered separately; this is not a process RSS measurement.
fn metadata_bytes(m: &screen::Metadata) -> usize {
    m.palette.capacity() * std::mem::size_of::<[u8; 3]>()
        + m.links.capacity() * std::mem::size_of::<screen::Link>()
        + m.links
            .iter()
            .map(|l| l.id.capacity() + l.uri.capacity())
            .sum::<usize>()
        + m.title.capacity()
}
fn frame_bytes(f: &Frame) -> usize {
    std::mem::size_of::<Frame>()
        + 256
        + f.cells.capacity() * std::mem::size_of::<screen::Cell>()
        + f.cells.iter().map(|c| c.text.capacity()).sum::<usize>()
        + metadata_bytes(&f.metadata)
}
fn run_bytes(runs: &[screen::Run], capacity: usize) -> usize {
    capacity * std::mem::size_of::<screen::Run>()
        + runs.iter().map(|r| r.cell.text.capacity()).sum::<usize>()
}
fn packet_bytes(p: &Packet) -> usize {
    std::mem::size_of::<Packet>()
        + 512
        + match p {
            Packet::Snapshot(s) => {
                metadata_bytes(&s.metadata) + run_bytes(&s.cells, s.cells.capacity())
            }
            Packet::Delta(d) => {
                d.patches.capacity() * std::mem::size_of::<Patch>()
                    + d.patches
                        .iter()
                        .map(|p| run_bytes(&p.cells, p.cells.capacity()))
                        .sum::<usize>()
                    + d.metadata.palette.as_ref().map_or(0, |p| p.capacity() * 3)
                    + d.metadata.links.as_ref().map_or(0, |links| {
                        links.capacity() * std::mem::size_of::<screen::Link>()
                            + links
                                .iter()
                                .map(|l| l.id.capacity() + l.uri.capacity())
                                .sum::<usize>()
                    })
                    + d.metadata.title.as_ref().map_or(0, String::capacity)
            }
        }
}
impl ScreenPublisher {
    pub(crate) fn retained_bytes(&self) -> usize {
        self.acknowledged.as_ref().map_or(0, frame_bytes)
            + self
                .pending
                .as_ref()
                .map_or(0, |(f, p)| frame_bytes(f) + packet_bytes(p))
    }
    pub(crate) fn acknowledged_cursor(&self) -> Option<&Cursor> {
        self.acknowledged.as_ref().map(|f| &f.cursor)
    }
    pub(crate) fn pending_cursor(&self) -> Option<&Cursor> {
        self.pending.as_ref().map(|(f, _)| &f.cursor)
    }
}
