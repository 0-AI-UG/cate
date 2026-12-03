use super::{BrowserFrameProbe, DEADLINE, invalid, status};
use cate_protocol::browser_host::{
    MAX_PAGE_URL_BYTES, MAX_PDF_COPY_BYTES, PdfInteractionRequest, ProbeFrameStatus,
    valid_page_navigation_url,
};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, Eq, PartialEq)]
pub enum PdfInteractionOutcome {
    Applied,
    NoSelection,
    Copied(String),
    Link(String),
    Busy,
    Unavailable,
    Stale,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin, T> BrowserFrameProbe<R, W, T> {
    pub(crate) async fn interact_pdf(
        &mut self,
        request: PdfInteractionRequest,
    ) -> io::Result<PdfInteractionOutcome> {
        if self.pending.is_some() {
            return Ok(PdfInteractionOutcome::Busy);
        }
        let record = request
            .encoded()
            .ok_or_else(|| invalid("invalid PDF interaction request"))?;
        self.exchange(
            DEADLINE,
            "PDF interaction deadline",
            async |input, output| {
                input.write_all(&record).await?;
                input.flush().await?;
                read_reply(output, request).await
            },
        )
        .await
    }
}

async fn read_reply(
    output: &mut (impl AsyncRead + Unpin),
    request: PdfInteractionRequest,
) -> io::Result<PdfInteractionOutcome> {
    use PdfInteractionOutcome as Outcome;
    use ProbeFrameStatus as Status;

    match (request, status(output.read_u8().await?)?) {
        (_, Status::Busy) => Ok(Outcome::Busy),
        (_, Status::Unavailable) => Ok(Outcome::Unavailable),
        (_, Status::Stale) => Ok(Outcome::Stale),
        (
            PdfInteractionRequest::Select { .. } | PdfInteractionRequest::Click { .. },
            Status::Ok,
        ) => Ok(Outcome::Applied),
        (PdfInteractionRequest::Copy { .. }, Status::Unchanged) => Ok(Outcome::NoSelection),
        (PdfInteractionRequest::Copy { .. }, Status::Ok) => {
            let length = usize::try_from(output.read_u32().await?)
                .map_err(|_| invalid("invalid PDF copy text length"))?;
            let text = read_text(output, length, MAX_PDF_COPY_BYTES).await?;
            Ok(Outcome::Copied(text))
        }
        (PdfInteractionRequest::Click { .. }, Status::Navigation) => {
            let length = usize::from(output.read_u16().await?);
            let target = read_text(output, length, MAX_PAGE_URL_BYTES).await?;
            if !valid_page_navigation_url(&target) {
                return Err(invalid("invalid PDF link target"));
            }
            Ok(Outcome::Link(target))
        }
        _ => Err(invalid("unexpected PDF interaction reply")),
    }
}

async fn read_text(
    output: &mut (impl AsyncRead + Unpin),
    length: usize,
    limit: usize,
) -> io::Result<String> {
    if !(1..=limit).contains(&length) {
        return Err(invalid("out-of-bounds PDF interaction text length"));
    }
    let mut bytes = vec![0; length];
    output.read_exact(&mut bytes).await?;
    String::from_utf8(bytes).map_err(|_| invalid("invalid PDF interaction UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::browser_host::PdfInteractionTarget;

    const TARGET: PdfInteractionTarget = PdfInteractionTarget {
        navigation: 1,
        origin: *b"cate-pdf://0123456789abcdef0123456789abcdef",
    };

    #[tokio::test]
    async fn pdf_copy_reads_exact_bounded_bytes() {
        let request = PdfInteractionRequest::Copy { target: TARGET };
        let text = "Selected Ωπ";
        let response = [
            &[ProbeFrameStatus::Ok as u8][..],
            &(text.len() as u32).to_be_bytes(),
            text.as_bytes(),
        ]
        .concat();
        assert_eq!(
            read_reply(&mut response.as_slice(), request).await.unwrap(),
            PdfInteractionOutcome::Copied(text.into())
        );
        for invalid_response in [
            vec![ProbeFrameStatus::Ok as u8, 0, 0, 0, 1, 0xff],
            vec![ProbeFrameStatus::Ok as u8, 0, 0, 0, 2, b'x'],
            vec![ProbeFrameStatus::Ok as u8, 0, 1, 0, 1],
            vec![ProbeFrameStatus::Navigation as u8],
        ] {
            assert!(
                read_reply(&mut invalid_response.as_slice(), request)
                    .await
                    .is_err()
            );
        }
        assert_eq!(
            read_reply(&mut &[ProbeFrameStatus::Unchanged as u8][..], request)
                .await
                .unwrap(),
            PdfInteractionOutcome::NoSelection
        );
    }

    #[tokio::test]
    async fn pdf_click_only_admits_web_link_replies() {
        let request = PdfInteractionRequest::Click {
            target: TARGET,
            point: (10, 20),
        };
        for (target, expected) in [
            ("http://127.0.0.1:2345/link", true),
            ("file:///outside", false),
            ("https://user@example.invalid/", false),
        ] {
            let response = [
                &[ProbeFrameStatus::Navigation as u8][..],
                &(target.len() as u16).to_be_bytes(),
                target.as_bytes(),
            ]
            .concat();
            let result = read_reply(&mut response.as_slice(), request).await;
            if expected {
                assert_eq!(result.unwrap(), PdfInteractionOutcome::Link(target.into()));
            } else {
                assert!(result.is_err());
            }
        }
    }
}
