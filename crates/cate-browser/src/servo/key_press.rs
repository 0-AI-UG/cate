use super::Transfer;
use cate_protocol::browser_host::{
    PAGE_KEY_PRESS_HEADER_BYTES, PageKeyPress, PageKeyPressHeader, PageKeyUse, ProbeFrameStatus,
    encode_copied_len,
};
use std::io::{self, Read, Write};

type Pressed = Result<(PageKeyUse, Option<String>), ProbeFrameStatus>;

impl Transfer {
    pub(super) fn control_key_press(
        &self,
        input: &mut impl Read,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let mut header = [0; PAGE_KEY_PRESS_HEADER_BYTES];
        input.read_exact(&mut header)?;
        let header = PageKeyPressHeader::decode(header).ok_or_else(invalid_record)?;
        let mut payload = vec![0; header.payload_len()];
        input.read_exact(&mut payload)?;
        let press = header.decode_press(payload).map_err(|_| invalid_record())?;
        let pressed = if self.lease.outstanding() {
            Err(ProbeFrameStatus::Busy)
        } else if let Some(status) = self.reject_selected_input(header.navigation) {
            Err(status)
        } else {
            self.press_page(header.navigation, press)
        };
        reply(pressed, output)
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn press_page(&self, navigation: u64, press: PageKeyPress) -> Pressed {
        let state = self
            .slots
            .selected(&self.page)
            .ok_or(ProbeFrameStatus::Stale)?;
        state
            .renderer
            .press(navigation, press)
            .map(|outcome| (outcome.used, outcome.copied))
    }

    #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
    fn press_page(&self, _: u64, _: PageKeyPress) -> Pressed {
        Err(ProbeFrameStatus::Unavailable)
    }
}

fn reply(pressed: Pressed, output: &mut impl Write) -> io::Result<()> {
    let (used, copied) = match pressed {
        Ok(pressed) => pressed,
        Err(status) => return output.write_all(&[status as u8]),
    };
    let (used, copied, length) = match encode_copied_len(copied.as_deref()) {
        Some(length) => (used, copied, length),
        None => (
            PageKeyUse::CopyTooLarge,
            None,
            encode_copied_len(None).expect("no text has a length"),
        ),
    };
    output.write_all(&[ProbeFrameStatus::Ok as u8, used as u8])?;
    output.write_all(&length)?;
    output.write_all(copied.unwrap_or_default().as_bytes())
}

fn invalid_record() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid page key press")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::browser_host::{MAX_PAGE_CLIPBOARD_BYTES, PageKeyModifiers};

    fn record() -> Vec<u8> {
        PageKeyPress {
            modifiers: PageKeyModifiers {
                command: true,
                ..PageKeyModifiers::default()
            },
            repeat: false,
            answer: true,
            key: "v".into(),
            code: "KeyV".into(),
            clipboard: Some("lent".into()),
        }
        .encode(1)
        .unwrap()
    }

    #[test]
    fn a_press_is_read_whole_and_refused_while_a_frame_is_out_or_no_page_is_shown() {
        let mut transfer = Transfer::default();
        let record = record();
        let mut input = record.as_slice();
        let mut output = Vec::new();
        transfer.control_key_press(&mut input, &mut output).unwrap();
        assert_eq!(output, [ProbeFrameStatus::Unavailable as u8]);
        assert!(input.is_empty());

        assert!(transfer.lease.publish(std::num::NonZeroU64::MIN));
        let mut input = record.as_slice();
        output.clear();
        transfer.control_key_press(&mut input, &mut output).unwrap();
        assert_eq!(output, [ProbeFrameStatus::Busy as u8]);
        assert!(input.is_empty());
    }

    #[test]
    fn a_malformed_press_ends_the_control_connection_without_a_reply() {
        let transfer = Transfer::default();
        let mut invalid = record();
        invalid[8] = 0x10;
        for input in [invalid, record()[..20].to_vec(), record()[..3].to_vec()] {
            let mut output = Vec::new();
            transfer
                .control_key_press(&mut input.as_slice(), &mut output)
                .unwrap_err();
            assert!(output.is_empty());
        }
    }

    #[test]
    fn a_reply_carries_the_copied_text_or_says_that_it_is_too_large() {
        let mut output = Vec::new();
        reply(Ok((PageKeyUse::Used, Some("é".into()))), &mut output).unwrap();
        assert_eq!(output, [0, 1, 0, 0, 0, 2, 0xc3, 0xa9]);
        output.clear();
        reply(Ok((PageKeyUse::Unused, None)), &mut output).unwrap();
        assert_eq!(output, [0, 2, 255, 255, 255, 255]);
        output.clear();
        let large = "x".repeat(MAX_PAGE_CLIPBOARD_BYTES + 1);
        reply(Ok((PageKeyUse::Used, Some(large))), &mut output).unwrap();
        assert_eq!(output, [0, 3, 255, 255, 255, 255]);
    }
}
