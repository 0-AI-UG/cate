use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr},
    num::NonZeroU16,
    time::Duration,
};
use tokio::{
    net::TcpStream,
    time::{Instant, timeout_at},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Open an admitted port on the runtime's machine. The caller supplies only
/// the port, and both numeric loopback addresses share one deadline.
pub(crate) async fn connect(port: NonZeroU16) -> io::Result<TcpStream> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    // Give IPv6 a bounded first attempt. A dual-stack server should see a
    // single connection, so open IPv4 only if the first attempt fails.
    if let Ok(Ok(stream)) = timeout_at(
        deadline - CONNECT_TIMEOUT / 2,
        TcpStream::connect((Ipv6Addr::LOCALHOST, port.get())),
    )
    .await
    {
        return Ok(stream);
    }
    timeout_at(
        deadline,
        TcpStream::connect((Ipv4Addr::LOCALHOST, port.get())),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "loopback connection timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    #[tokio::test]
    async fn connects_to_runtime_loopback_on_each_address_family() {
        for address in [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ] {
            let listener = TcpListener::bind((address, 0)).await.unwrap();
            let bound = listener.local_addr().unwrap();
            let port = NonZeroU16::new(bound.port()).unwrap();
            let stream = connect(port).await.unwrap();
            let (_, accepted) = timeout(CONNECT_TIMEOUT, listener.accept())
                .await
                .unwrap()
                .unwrap();

            assert_eq!(stream.peer_addr().unwrap(), bound);
            assert_eq!(stream.local_addr().unwrap(), accepted);
        }
    }

    #[tokio::test]
    async fn dual_stack_listener_receives_one_connection() {
        let ipv6 = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
        let port = NonZeroU16::new(ipv6.local_addr().unwrap().port()).unwrap();
        let ipv4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port.get()))
            .await
            .unwrap();
        let stream = connect(port).await.unwrap();
        assert_eq!(stream.peer_addr().unwrap(), ipv6.local_addr().unwrap());
        assert!(
            timeout(Duration::from_millis(50), ipv4.accept())
                .await
                .is_err()
        );
    }
}
