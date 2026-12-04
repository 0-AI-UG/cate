use super::{dial_tls, listen_tls};
use crate::{DirectIdentity, Frame, FrameReader, FrameWriter};
use bytes::Bytes;
use cate_foundation::SigningKey;
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, duplex, split},
    time::timeout,
};
use tokio_rustls::TlsStream;

const PROTOCOL: &[u8] = b"cate.test.secure-channel";
const DEADLINE: Duration = Duration::from_secs(5);

fn identity() -> DirectIdentity {
    let (_, secret) = SigningKey::generate().unwrap();
    DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
}

#[tokio::test]
async fn pinned_tls_authenticates_both_keys_and_exchanges_bidirectional_frames() {
    timeout(DEADLINE, async {
        let client_identity = identity();
        let runtime_identity = identity();
        let client_pin = *client_identity.public_key();
        let runtime_pin = *runtime_identity.public_key();
        let approved = [client_pin];
        let (client_io, runtime_io) = duplex(4096);
        let (client, runtime) = tokio::join!(
            dial_tls(client_io, &client_identity, runtime_pin, PROTOCOL),
            listen_tls(runtime_io, &runtime_identity, &approved, PROTOCOL),
        );
        let TlsStream::Client(client) = client.unwrap() else {
            panic!("the dialing side did not negotiate a TLS client session");
        };
        let (TlsStream::Server(runtime), authenticated_client) = runtime.unwrap() else {
            panic!("the listening side did not negotiate a TLS server session");
        };
        let certificates = client.get_ref().1.peer_certificates().unwrap();
        assert_eq!(certificates.len(), 1);
        assert_eq!(certificates[0].as_ref(), runtime_pin);
        assert_eq!(authenticated_client, client_pin);

        let label = b"EXPORTER-Cate-test-channel";
        let client_binding = client
            .get_ref()
            .1
            .export_keying_material([0; 32], label, Some(PROTOCOL))
            .unwrap();
        let runtime_binding = runtime
            .get_ref()
            .1
            .export_keying_material([0; 32], label, Some(PROTOCOL))
            .unwrap();
        assert_eq!(client_binding, runtime_binding);

        let (client_read, client_write) = split(client);
        let (runtime_read, runtime_write) = split(runtime);
        let mut client_read = FrameReader::new(client_read);
        let mut client_write = FrameWriter::new(client_write);
        let mut runtime_read = FrameReader::new(runtime_read);
        let mut runtime_write = FrameWriter::new(runtime_write);

        let greeting = Frame::Binary(Bytes::from_static(b"hello"));
        client_write.enqueue(&greeting).unwrap();
        client_write.flush().await.unwrap();
        assert_eq!(runtime_read.next_frame().await.unwrap(), Some(greeting));

        let reply = Frame::Binary(Bytes::new());
        runtime_write.enqueue(&reply).unwrap();
        runtime_write.flush().await.unwrap();
        assert_eq!(client_read.next_frame().await.unwrap(), Some(reply));
    })
    .await
    .expect("the isolated TLS frame exchange must finish");
}

#[tokio::test]
async fn pinned_tls_reports_eof_when_the_peer_closes_during_handshake() {
    timeout(DEADLINE, async {
        let client = identity();
        let runtime_pin = *identity().public_key();
        let (client_io, mut peer) = duplex(4096);
        let opening = dial_tls(client_io, &client, runtime_pin, PROTOCOL);
        let close_after_opening = async move {
            // Wait for the dialer to start before retiring the in-memory peer.
            peer.read_u8().await.unwrap();
        };
        let (result, ()) = tokio::join!(opening, close_after_opening);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    })
    .await
    .expect("a retired TLS peer must release the pending handshake");
}
