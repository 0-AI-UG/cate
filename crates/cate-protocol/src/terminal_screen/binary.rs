use super::*;
const MAGIC: &[u8; 4] = b"CTS\x04";
struct Writer(Vec<u8>);
impl Writer {
    fn bytes(&mut self, bytes: &[u8]) -> Result<(), ScreenError> {
        if self
            .0
            .len()
            .checked_add(bytes.len())
            .is_none_or(|n| n > MAX_PACKET_BYTES)
        {
            return Err(ScreenError::Limit);
        }
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn byte(&mut self, value: u8) -> Result<(), ScreenError> {
        self.bytes(&[value])
    }
    fn uint(&mut self, mut value: u64) -> Result<(), ScreenError> {
        loop {
            let next = (value & 127) as u8;
            value >>= 7;
            self.byte(next | if value == 0 { 0 } else { 128 })?;
            if value == 0 {
                return Ok(());
            }
        }
    }
    fn string(&mut self, value: &str, limit: usize) -> Result<(), ScreenError> {
        if value.len() > limit {
            return Err(ScreenError::Limit);
        }
        self.uint(value.len() as u64)?;
        self.bytes(value.as_bytes())
    }
    fn scope(&mut self, cursor: &Cursor) -> Result<(), ScreenError> {
        self.string(cursor.epoch.as_str(), 128)?;
        self.uint(cursor.terminal)?;
        self.uint(cursor.revision)?;
        self.uint(u64::from(cursor.viewport))
    }
    fn color(&mut self, color: Color) -> Result<(), ScreenError> {
        match color {
            Color::Named(n) => {
                self.byte(0)?;
                self.uint(u64::from(n))
            }
            Color::Indexed(n) => {
                self.byte(1)?;
                self.byte(n)
            }
            Color::Rgb(rgb) => {
                self.byte(2)?;
                self.bytes(&rgb)
            }
        }
    }
    fn cell(&mut self, cell: &Cell) -> Result<(), ScreenError> {
        let mask = u8::from(cell.foreground != Color::Named(256))
            | u8::from(cell.background != Color::Named(257)) << 1
            | u8::from(cell.underline.is_some()) << 2
            | u8::from(cell.flags != 0) << 3
            | u8::from(cell.link.is_some()) << 4;
        self.byte(mask)?;
        self.string(&cell.text, 260)?;
        if mask & 1 != 0 {
            self.color(cell.foreground)?;
        }
        if mask & 2 != 0 {
            self.color(cell.background)?;
        }
        if let Some(c) = cell.underline {
            self.color(c)?;
        }
        if mask & 8 != 0 {
            self.uint(u64::from(cell.flags))?;
        }
        if let Some(link) = cell.link {
            self.uint(u64::from(link))?;
        }
        Ok(())
    }
    fn runs(&mut self, runs: &[Run]) -> Result<(), ScreenError> {
        self.uint(runs.len() as u64)?;
        for run in runs {
            self.uint(u64::from(run.count))?;
            self.cell(&run.cell)?;
        }
        Ok(())
    }
    fn caret(&mut self, c: Caret) -> Result<(), ScreenError> {
        self.uint(u64::from(c.row))?;
        self.uint(u64::from(c.col))?;
        self.byte(match c.shape {
            Shape::Block => 0,
            Shape::Underline => 1,
            Shape::Beam => 2,
            Shape::HollowBlock => 3,
            Shape::Hidden => 4,
        })?;
        self.byte(u8::from(c.blinking))
    }
    fn palette(&mut self, palette: &[[u8; 3]]) -> Result<(), ScreenError> {
        for rgb in palette {
            self.bytes(rgb)?;
        }
        Ok(())
    }
    fn links(&mut self, links: &[Link]) -> Result<(), ScreenError> {
        self.uint(links.len() as u64)?;
        for link in links {
            self.string(&link.id, 256)?;
            self.string(&link.uri, 4096)?;
        }
        Ok(())
    }
    fn metadata(&mut self, m: &Metadata) -> Result<(), ScreenError> {
        self.caret(m.caret)?;
        self.uint(u64::from(m.modes))?;
        self.palette(&m.palette)?;
        self.links(&m.links)?;
        self.string(&m.title, 4096)?;
        self.uint(u64::from(m.history_lines))?;
        self.uint(m.scrolled_lines)?;
        self.uint(m.selection_generation)?;
        self.byte(u8::from(m.blocked))?;
        self.uint(m.clipboard_requests_denied)
    }
    fn metadata_patch(&mut self, m: &MetadataPatch) -> Result<(), ScreenError> {
        let mask = u64::from(m.caret.is_some())
            | u64::from(m.modes.is_some()) << 1
            | u64::from(m.palette.is_some()) << 2
            | u64::from(m.links.is_some()) << 3
            | u64::from(m.title.is_some()) << 4
            | u64::from(m.history_lines.is_some()) << 5
            | u64::from(m.blocked.is_some()) << 6
            | u64::from(m.clipboard_requests_denied.is_some()) << 7
            | u64::from(m.scrolled_lines.is_some()) << 8
            | u64::from(m.selection_generation.is_some()) << 9;
        self.uint(mask)?;
        if let Some(v) = m.caret {
            self.caret(v)?;
        }
        if let Some(v) = m.modes {
            self.uint(u64::from(v))?;
        }
        if let Some(v) = &m.palette {
            self.palette(v)?;
        }
        if let Some(v) = &m.links {
            self.links(v)?;
        }
        if let Some(v) = &m.title {
            self.string(v, 4096)?;
        }
        if let Some(v) = m.history_lines {
            self.uint(u64::from(v))?;
        }
        if let Some(v) = m.blocked {
            self.byte(u8::from(v))?;
        }
        if let Some(v) = m.clipboard_requests_denied {
            self.uint(v)?;
        }
        if let Some(v) = m.scrolled_lines {
            self.uint(v)?;
        }
        if let Some(v) = m.selection_generation {
            self.uint(v)?;
        }
        Ok(())
    }
}
struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], ScreenError> {
        let end = self.offset.checked_add(count).ok_or(ScreenError::Invalid)?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or(ScreenError::Invalid)?;
        self.offset = end;
        Ok(bytes)
    }
    fn byte(&mut self) -> Result<u8, ScreenError> {
        Ok(self.take(1)?[0])
    }
    fn uint(&mut self, limit: u64) -> Result<u64, ScreenError> {
        let mut value = 0u64;
        for index in 0..10 {
            let byte = self.byte()?;
            if index == 9 && byte > 1 {
                return Err(ScreenError::Invalid);
            }
            value |= u64::from(byte & 127) << (index * 7);
            if byte & 128 == 0 {
                if (index > 0 && byte == 0) || value > limit {
                    return Err(ScreenError::Invalid);
                }
                return Ok(value);
            }
        }
        Err(ScreenError::Invalid)
    }
    fn count(&mut self, limit: usize) -> Result<usize, ScreenError> {
        usize::try_from(self.uint(limit as u64)?).map_err(|_| ScreenError::Invalid)
    }
    fn string(&mut self, limit: usize) -> Result<String, ScreenError> {
        let count = self.count(limit)?;
        Ok(std::str::from_utf8(self.take(count)?)
            .map_err(|_| ScreenError::Invalid)?
            .to_owned())
    }
    fn boolean(&mut self) -> Result<bool, ScreenError> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ScreenError::Invalid),
        }
    }
    fn scope(&mut self) -> Result<Cursor, ScreenError> {
        Ok(Cursor {
            epoch: EpochId::new(self.string(128)?).map_err(|_| ScreenError::Invalid)?,
            terminal: self.uint(u64::MAX)?,
            revision: self.uint(u64::MAX)?,
            viewport: self.uint(u64::from(MAX_HISTORY_OFFSET))? as u16,
        })
    }
    fn color(&mut self) -> Result<Color, ScreenError> {
        match self.byte()? {
            0 => Ok(Color::Named(self.uint(268)? as u16)),
            1 => Ok(Color::Indexed(self.byte()?)),
            2 => {
                let b = self.take(3)?;
                Ok(Color::Rgb([b[0], b[1], b[2]]))
            }
            _ => Err(ScreenError::Invalid),
        }
    }
    fn cell(&mut self) -> Result<Cell, ScreenError> {
        let mask = self.byte()?;
        if mask & !31 != 0 {
            return Err(ScreenError::Invalid);
        }
        let text = self.string(260)?;
        let foreground = if mask & 1 != 0 {
            self.color()?
        } else {
            Color::Named(256)
        };
        let background = if mask & 2 != 0 {
            self.color()?
        } else {
            Color::Named(257)
        };
        let underline = if mask & 4 != 0 {
            Some(self.color()?)
        } else {
            None
        };
        let flags = if mask & 8 != 0 {
            self.uint(u64::from(CELL_FLAGS))? as u16
        } else {
            0
        };
        let link = if mask & 16 != 0 {
            Some(self.uint((MAX_LINKS - 1) as u64)? as u16)
        } else {
            None
        };
        Ok(Cell {
            text,
            foreground,
            background,
            underline,
            flags,
            link,
        })
    }
    fn runs(&mut self, limit: usize) -> Result<Vec<Run>, ScreenError> {
        let count = self.count(limit)?;
        let mut runs = Vec::with_capacity(count);
        let mut expanded = 0usize;
        for _ in 0..count {
            let repeat = self.count(limit)?;
            expanded = expanded.checked_add(repeat).ok_or(ScreenError::Invalid)?;
            if repeat == 0 || expanded > limit {
                return Err(ScreenError::Invalid);
            }
            runs.push(Run {
                count: repeat as u16,
                cell: self.cell()?,
            });
        }
        Ok(runs)
    }
    fn caret(&mut self) -> Result<Caret, ScreenError> {
        let row = self.uint(255)? as u16;
        let col = self.uint(511)? as u16;
        let shape = match self.byte()? {
            0 => Shape::Block,
            1 => Shape::Underline,
            2 => Shape::Beam,
            3 => Shape::HollowBlock,
            4 => Shape::Hidden,
            _ => return Err(ScreenError::Invalid),
        };
        Ok(Caret {
            row,
            col,
            shape,
            blinking: self.boolean()?,
        })
    }
    fn palette(&mut self) -> Result<Vec<[u8; 3]>, ScreenError> {
        let bytes = self.take(269 * 3)?;
        Ok(bytes.as_chunks::<3>().0.to_vec())
    }
    fn links(&mut self) -> Result<Vec<Link>, ScreenError> {
        let count = self.count(MAX_LINKS)?;
        let mut links = Vec::with_capacity(count);
        for _ in 0..count {
            links.push(Link {
                id: self.string(256)?,
                uri: self.string(4096)?,
            });
        }
        Ok(links)
    }
    fn metadata(&mut self) -> Result<Metadata, ScreenError> {
        Ok(Metadata {
            caret: self.caret()?,
            modes: self.uint(u64::from(MODE_FLAGS))? as u32,
            palette: self.palette()?,
            links: self.links()?,
            title: self.string(4096)?,
            history_lines: self.uint(u64::from(MAX_HISTORY_OFFSET))? as u16,
            scrolled_lines: self.uint(u64::MAX)?,
            selection_generation: self.uint(u64::MAX)?,
            blocked: self.boolean()?,
            clipboard_requests_denied: self.uint(u64::MAX)?,
        })
    }
    fn metadata_patch(&mut self) -> Result<MetadataPatch, ScreenError> {
        let mask = self.uint(0x3ff)?;
        Ok(MetadataPatch {
            caret: if mask & 1 != 0 {
                Some(self.caret()?)
            } else {
                None
            },
            modes: if mask & 2 != 0 {
                Some(self.uint(u64::from(MODE_FLAGS))? as u32)
            } else {
                None
            },
            palette: if mask & 4 != 0 {
                Some(self.palette()?)
            } else {
                None
            },
            links: if mask & 8 != 0 {
                Some(self.links()?)
            } else {
                None
            },
            title: if mask & 16 != 0 {
                Some(self.string(4096)?)
            } else {
                None
            },
            history_lines: if mask & 32 != 0 {
                Some(self.uint(u64::from(MAX_HISTORY_OFFSET))? as u16)
            } else {
                None
            },
            blocked: if mask & 64 != 0 {
                Some(self.boolean()?)
            } else {
                None
            },
            clipboard_requests_denied: if mask & 128 != 0 {
                Some(self.uint(u64::MAX)?)
            } else {
                None
            },
            scrolled_lines: if mask & 256 != 0 {
                Some(self.uint(u64::MAX)?)
            } else {
                None
            },
            selection_generation: if mask & 512 != 0 {
                Some(self.uint(u64::MAX)?)
            } else {
                None
            },
        })
    }
}
pub(super) fn encode(packet: &Packet) -> Result<Vec<u8>, ScreenError> {
    if !match packet {
        Packet::Snapshot(s) => s.valid(),
        Packet::Delta(d) => d.valid_header(),
    } {
        return Err(ScreenError::Invalid);
    }
    let mut w = Writer(Vec::new());
    w.bytes(MAGIC)?;
    match packet {
        Packet::Snapshot(s) => {
            w.byte(0)?;
            w.scope(&s.cursor)?;
            for n in [
                s.size.rows,
                s.size.cols,
                s.size.pixel_width,
                s.size.pixel_height,
            ] {
                w.uint(u64::from(n))?;
            }
            w.metadata(&s.metadata)?;
            w.runs(&s.cells)?;
        }
        Packet::Delta(d) => {
            w.byte(1)?;
            w.scope(&d.from)?;
            w.uint(d.to.revision)?;
            w.uint(u64::from(d.to.viewport))?;
            let n = i32::from(d.scroll);
            w.uint(((n << 1) ^ (n >> 31)) as u64)?;
            w.metadata_patch(&d.metadata)?;
            w.uint(d.patches.len() as u64)?;
            for patch in &d.patches {
                w.uint(u64::from(patch.start))?;
                w.runs(&patch.cells)?;
            }
        }
    }
    Ok(w.0)
}
pub(super) fn decode(bytes: &[u8]) -> Result<Packet, ScreenError> {
    if bytes.len() > MAX_PACKET_BYTES {
        return Err(ScreenError::Limit);
    }
    let mut r = Reader { bytes, offset: 0 };
    if r.take(4)? != MAGIC {
        return Err(ScreenError::Invalid);
    }
    let packet = match r.byte()? {
        0 => {
            let cursor = r.scope()?;
            let size = Size {
                rows: r.uint(256)? as u16,
                cols: r.uint(512)? as u16,
                pixel_width: r.uint(u64::from(u16::MAX))? as u16,
                pixel_height: r.uint(u64::from(u16::MAX))? as u16,
            };
            let count = size.cells().ok_or(ScreenError::Invalid)?;
            let metadata = r.metadata()?;
            let cells = r.runs(count)?;
            Packet::Snapshot(Snapshot {
                format: FORMAT,
                cursor,
                size,
                metadata,
                cells,
            })
        }
        1 => {
            let from = r.scope()?;
            let to = Cursor {
                revision: r.uint(u64::MAX)?,
                viewport: r.uint(u64::from(MAX_HISTORY_OFFSET))? as u16,
                ..from.clone()
            };
            let n = r.uint(511)? as i32;
            let scroll = ((n >> 1) ^ -(n & 1)) as i16;
            let metadata = r.metadata_patch()?;
            let count = r.count(MAX_CELLS)?;
            let mut patches = Vec::with_capacity(count);
            let mut end = 0usize;
            for _ in 0..count {
                let start = r.count(MAX_CELLS - 1)?;
                if start < end {
                    return Err(ScreenError::Invalid);
                }
                let cells = r.runs(MAX_CELLS - start)?;
                end = start
                    + cells
                        .iter()
                        .map(|run| usize::from(run.count))
                        .sum::<usize>();
                patches.push(Patch {
                    start: start as u16,
                    cells,
                });
            }
            Packet::Delta(Delta {
                format: FORMAT,
                from,
                to,
                scroll,
                metadata,
                patches,
            })
        }
        _ => return Err(ScreenError::Invalid),
    };
    if r.offset != bytes.len() || encode(&packet)? != bytes {
        return Err(ScreenError::Invalid);
    }
    Ok(packet)
}
