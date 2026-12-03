use super::{DATA_BYTES, Frame, Kind, WINDOW_BYTES, invalid_frame, invalid_input};
use bytes::Bytes;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const PREFIX_BYTES: usize = 5;
const OPEN: u8 = 1;
const DATA: u8 = 2;
const CREDIT: u8 = 3;
const FINISH: u8 = 4;
const RESET: u8 = 5;
const RESET_ACK: u8 = 6;

/// Read one frame, yielding None only at EOF between frames. Keep this future
/// alive across scheduling delays. If it is cancelled, discard the connection.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Frame>> {
    let mut length = [0; 4];
    if reader.read(&mut length[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut length[1..]).await?;
    let length = u32::from_be_bytes(length) as usize;
    if !(PREFIX_BYTES..=PREFIX_BYTES + DATA_BYTES).contains(&length) {
        return Err(invalid_frame("invalid relay frame length"));
    }
    let tag = reader.read_u8().await?;
    let stream = reader.read_u32().await?;
    let payload = length - PREFIX_BYTES;
    let kind = match (tag, payload) {
        (OPEN, 0) => Kind::Open,
        (DATA, 1..) => {
            let mut data = vec![0; payload];
            reader.read_exact(&mut data).await?;
            Kind::Data(Bytes::from(data))
        }
        (CREDIT, 4) => {
            let credit = reader.read_u32().await?;
            if !(1..=WINDOW_BYTES).contains(&credit) {
                return Err(invalid_frame("invalid relay credit size"));
            }
            Kind::Credit(credit)
        }
        (FINISH, 0) => Kind::Finish,
        (RESET, 0) => Kind::Reset,
        (RESET_ACK, 0) => Kind::ResetAck,
        _ => return Err(invalid_frame("invalid relay frame kind or payload size")),
    };
    Ok(Some(Frame { stream, kind }))
}

/// Write and flush a complete frame. If the future is cancelled or writing
/// fails partway, discard the connection.
pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &Frame) -> io::Result<()> {
    let credit;
    let (tag, payload) = match &frame.kind {
        Kind::Open => (OPEN, &[][..]),
        Kind::Data(data) if !data.is_empty() && data.len() <= DATA_BYTES => (DATA, data.as_ref()),
        Kind::Credit(bytes) if (1..=WINDOW_BYTES).contains(bytes) => {
            credit = bytes.to_be_bytes();
            (CREDIT, &credit[..])
        }
        Kind::Finish => (FINISH, &[][..]),
        Kind::Reset => (RESET, &[][..]),
        Kind::ResetAck => (RESET_ACK, &[][..]),
        _ => return Err(invalid_input("invalid relay frame payload")),
    };
    let length = (PREFIX_BYTES + payload.len()) as u32;
    let mut header = [0; 4 + PREFIX_BYTES];
    header[..4].copy_from_slice(&length.to_be_bytes());
    header[4] = tag;
    header[5..].copy_from_slice(&frame.stream.to_be_bytes());
    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}
