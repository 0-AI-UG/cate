use crate::DirectIdentity;
use std::{io, sync::Arc};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

pub(super) async fn dial_tls<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    identity: &DirectIdentity,
    pin: [u8; 44],
    protocol: &[u8],
) -> io::Result<TlsStream<S>> {
    let config = identity.client_tls(pin, protocol)?;
    // The TLS config disables SNI. The pinned Ed25519 key names the peer.
    let server_name = "cate.invalid"
        .try_into()
        .expect("valid TLS placeholder name");
    let stream = TlsConnector::from(Arc::new(config))
        .connect(server_name, stream)
        .await?;
    require_alpn(stream.get_ref().1.alpn_protocol(), protocol)?;
    Ok(stream.into())
}

pub(super) async fn listen_tls<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    identity: &DirectIdentity,
    approved: &[[u8; 44]],
    protocol: &[u8],
) -> io::Result<(TlsStream<S>, [u8; 44])> {
    listen(stream, identity, Some(approved), protocol).await
}

/// Accept any Ed25519 key that proves possession. The caller decides from the
/// returned key what the peer may do.
pub(super) async fn listen_tls_any<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    identity: &DirectIdentity,
    protocol: &[u8],
) -> io::Result<(TlsStream<S>, [u8; 44])> {
    listen(stream, identity, None, protocol).await
}

async fn listen<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    identity: &DirectIdentity,
    approved: Option<&[[u8; 44]]>,
    protocol: &[u8],
) -> io::Result<(TlsStream<S>, [u8; 44])> {
    let config = identity.server_tls(approved, protocol)?;
    let stream = TlsAcceptor::from(Arc::new(config)).accept(stream).await?;
    let (_, tls) = stream.get_ref();
    require_alpn(tls.alpn_protocol(), protocol)?;
    let key = match tls.peer_certificates() {
        Some([key]) => key.as_ref().try_into().ok(),
        _ => None,
    }
    .ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid authenticated TLS peer key",
        )
    })?;
    Ok((stream.into(), key))
}

fn require_alpn(selected: Option<&[u8]>, expected: &[u8]) -> io::Result<()> {
    if selected == Some(expected) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected TLS application protocol",
        ))
    }
}

#[cfg(test)]
mod tests;
