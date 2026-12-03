use super::{PageTarget, Transfer};
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
use cate_protocol::browser_host::{MAX_PAGE_URL_BYTES, MAX_PDF_COPY_BYTES, PageClickRequest};
use cate_protocol::browser_host::{
    MAX_PDF_INTERACTION_PAYLOAD_BYTES, PdfInteractionRequest, ProbeFrameStatus,
};
use std::io::{self, Read, Write};

impl Transfer {
    pub(super) fn control_pdf_interaction(
        &self,
        opcode: u8,
        input: &mut impl Read,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let length = PdfInteractionRequest::payload_len(opcode).ok_or_else(invalid_record)?;
        let mut payload = [0; MAX_PDF_INTERACTION_PAYLOAD_BYTES];
        input.read_exact(&mut payload[..length])?;
        let request =
            PdfInteractionRequest::decode(opcode, &payload[..length]).ok_or_else(invalid_record)?;
        if self.lease.outstanding() {
            return output.write_all(&[ProbeFrameStatus::Busy as u8]);
        }
        let target = request.target();
        if !self.slots.implicit_selected()
            || self.page.request.as_ref()
                != Some(&(target.navigation, PageTarget::Pdf(target.origin)))
            || !self.has_pdf(&target.origin)
        {
            return output.write_all(&[ProbeFrameStatus::Stale as u8]);
        }
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        return output.write_all(&[ProbeFrameStatus::Unavailable as u8]);

        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        match request {
            PdfInteractionRequest::Select { start, end, .. } => output.write_all(&[self
                .page
                .renderer
                .select_pdf_text(target.navigation, start, end)
                .map_or_else(|status| status, |()| ProbeFrameStatus::Ok)
                as u8]),
            PdfInteractionRequest::Copy { .. } => {
                match self.page.renderer.copy_pdf_text(target.navigation) {
                    Ok(Some(text)) if (1..=MAX_PDF_COPY_BYTES).contains(&text.len()) => {
                        output.write_all(&[ProbeFrameStatus::Ok as u8])?;
                        output.write_all(&(text.len() as u32).to_be_bytes())?;
                        output.write_all(text.as_bytes())
                    }
                    Ok(None) => output.write_all(&[ProbeFrameStatus::Unchanged as u8]),
                    Ok(Some(_)) => output.write_all(&[ProbeFrameStatus::Unavailable as u8]),
                    Err(status) => output.write_all(&[status as u8]),
                }
            }
            PdfInteractionRequest::Click { point: (x, y), .. } => {
                match self.page.renderer.click_pdf_link(PageClickRequest {
                    navigation: target.navigation,
                    x,
                    y,
                }) {
                    Ok(Some(target))
                        if (1..=MAX_PAGE_URL_BYTES).contains(&target.as_str().len()) =>
                    {
                        output.write_all(&[ProbeFrameStatus::Navigation as u8])?;
                        output.write_all(&(target.as_str().len() as u16).to_be_bytes())?;
                        output.write_all(target.as_str().as_bytes())
                    }
                    Ok(None) => output.write_all(&[ProbeFrameStatus::Ok as u8]),
                    Ok(Some(_)) => output.write_all(&[ProbeFrameStatus::Unavailable as u8]),
                    Err(status) => output.write_all(&[status as u8]),
                }
            }
        }
    }
}

fn invalid_record() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid PDF interaction record")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::browser_host::{COPY_PDF_TEXT, PdfInteractionTarget};

    #[test]
    fn pdf_control_checks_capture_before_contacting_the_renderer() {
        let mut transfer = Transfer::default();
        assert!(transfer.lease.publish(std::num::NonZeroU64::MIN));
        let request = PdfInteractionRequest::Copy {
            target: PdfInteractionTarget {
                navigation: 1,
                origin: *b"cate-pdf://0123456789abcdef0123456789abcdef",
            },
        }
        .encoded()
        .unwrap();
        let mut output = Vec::new();
        transfer
            .control_pdf_interaction(COPY_PDF_TEXT, &mut &request[1..], &mut output)
            .unwrap();
        assert_eq!(output, [ProbeFrameStatus::Busy as u8]);
        assert!(transfer.lease.release(1));
        output.clear();
        transfer
            .control_pdf_interaction(COPY_PDF_TEXT, &mut &request[1..], &mut output)
            .unwrap();
        assert_eq!(output, [ProbeFrameStatus::Stale as u8]);
    }
}
