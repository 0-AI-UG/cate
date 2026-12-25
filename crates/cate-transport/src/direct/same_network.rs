use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};

/// This machine's address on its local network with a free port, if it has one.
pub fn same_network_bind() -> Option<SocketAddr> {
    // Connecting a UDP socket sends nothing; it picks the outgoing interface.
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = probe.local_addr().ok()?.ip();
    let local = matches!(ip, IpAddr::V4(v4) if v4.is_private() || v4.is_link_local());
    if !local {
        return None;
    }
    let port = TcpListener::bind((ip, 0)).ok()?.local_addr().ok()?.port();
    Some(SocketAddr::new(ip, port))
}
