use crate::{
    TerminalEncodingError as Error, TerminalInputEvent, TerminalKey, TerminalKeyEvent,
    TerminalKeyPhase, encode_terminal_input, terminal_modifiers::*,
};
use cate_protocol::terminal_screen::modes as m;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalMouseButton {
    Left,
    Middle,
    Right,
    /// Xterm's additional buttons 8..=11, excluding wheel directions.
    Extra(u8),
}
impl TerminalMouseButton {
    fn code(self) -> Result<u8, Error> {
        match self {
            Self::Left => Ok(0),
            Self::Middle => Ok(1),
            Self::Right => Ok(2),
            Self::Extra(n @ 8..=11) => Ok(128 + n - 8),
            Self::Extra(_) => Err(Error::InvalidEvent),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalWheelDirection {
    Up,
    Down,
    Left,
    Right,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalMouseAction {
    Press(TerminalMouseButton),
    Release(TerminalMouseButton),
    /// Native adapters emit cell changes and choose the active held button.
    Motion {
        held: Option<TerminalMouseButton>,
    },
    /// One normalized wheel step; pixel accumulation belongs to the adapter.
    Wheel(TerminalWheelDirection),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalMouseEvent {
    pub row: u16,
    pub col: u16,
    pub modifiers: u8,
    pub action: TerminalMouseAction,
}
pub(super) fn encode(modes: u32, event: TerminalMouseEvent) -> Result<Vec<u8>, Error> {
    use TerminalMouseAction::*;
    let tracking = modes & m::MOUSE_TRACKING;
    if tracking.count_ones() > 1
        || modes & (m::SGR_MOUSE | m::UTF8_MOUSE) == m::SGR_MOUSE | m::UTF8_MOUSE
    {
        return Err(Error::InvalidEvent);
    }
    let x10 = tracking == m::MOUSE_X10;
    // X10 reports presses only; the wheel acts as without tracking.
    let tracking = if x10 && matches!(event.action, Wheel(_)) {
        0
    } else {
        tracking
    };
    if x10 && matches!(event.action, Release(_) | Motion { .. }) {
        return Ok(Vec::new());
    }
    let modifiers = if x10 { 0 } else { event.modifiers };
    if modifiers & (SUPER | HYPER) != 0 {
        return Err(Error::UnsupportedModifiers);
    }
    let mut button = match event.action {
        Press(b) | Release(b) => b.code()?,
        Motion { held } => held.map_or(Ok(3), TerminalMouseButton::code)? + 32,
        Wheel(d) => match d {
            TerminalWheelDirection::Up => 64,
            TerminalWheelDirection::Down => 65,
            TerminalWheelDirection::Left => 66,
            TerminalWheelDirection::Right => 67,
        },
    };
    if tracking == 0 {
        if modes & (m::ALT_SCREEN | m::ALTERNATE_SCROLL) == m::ALT_SCREEN | m::ALTERNATE_SCROLL
            && event.modifiers & SHIFT == 0
        {
            let key = match event.action {
                Wheel(TerminalWheelDirection::Up) => Some(TerminalKey::Up),
                Wheel(TerminalWheelDirection::Down) => Some(TerminalKey::Down),
                _ => None,
            };
            if let Some(key) = key {
                // Reuse keyboard modes and explicit modifier handling; no
                // independent application-cursor or Kitty policy can drift.
                return encode_terminal_input(
                    modes,
                    TerminalInputEvent::Key(TerminalKeyEvent {
                        key,
                        modifiers: event.modifiers,
                        phase: TerminalKeyPhase::Press,
                        text: None,
                        shifted: None,
                        base_layout: None,
                    }),
                );
            }
        }
        return Ok(Vec::new());
    }
    if let Motion { held } = event.action
        && modes & m::MOUSE_MOTION == 0
        && (modes & m::MOUSE_DRAG == 0 || held.is_none())
    {
        return Ok(Vec::new());
    }
    let released = matches!(event.action, Release(_));
    if released && modes & m::SGR_MOUSE == 0 {
        button = 3;
    }
    button |= (u8::from(modifiers & SHIFT != 0) * 4)
        | (u8::from(modifiers & (ALT | META) != 0) * 8)
        | (u8::from(modifiers & CONTROL != 0) * 16);
    let col = u32::from(event.col) + 1;
    let row = u32::from(event.row) + 1;
    if modes & m::SGR_MOUSE != 0 {
        return Ok(format!(
            "\x1b[<{button};{col};{row}{}",
            if released { 'm' } else { 'M' }
        )
        .into_bytes());
    }
    let utf8 = modes & m::UTF8_MOUSE != 0;
    let max = if utf8 { 2015 } else { 223 };
    if col > max || row > max {
        return Err(Error::CoordinateOutOfRange);
    }
    let mut out = Vec::with_capacity(9);
    out.extend_from_slice(b"\x1b[M");
    for value in [u32::from(button) + 32, col + 32, row + 32] {
        if utf8 {
            let c = char::from_u32(value).ok_or(Error::CoordinateOutOfRange)?;
            let mut buf = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        } else {
            out.push(u8::try_from(value).map_err(|_| Error::CoordinateOutOfRange)?);
        }
    }
    Ok(out)
}
