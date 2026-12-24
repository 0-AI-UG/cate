//! Pages behind a proxy. The proxies are listeners on this machine and never
//! open a connection of their own: they answer as the site would.

use super::{tests::*, *};
use client_network::PaperNetwork;
use std::net::IpAddr;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
};

const LOGIN: &str = "Proxy-Authorization: Basic bmFtZTp3b3Jk";

/// Names and their addresses. Port 3128 of `proxy.example` is the listener.
async fn behind(
    private: bool,
    setting: &str,
    change: impl FnOnce(&mut PaperNetwork),
) -> (PageConnector, TcpListener) {
    let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut paper = PaperNetwork::default();
    for (name, address) in [
        ("proxy.example", "10.0.0.2"),
        ("site.example", "93.184.216.34"),
        ("inside.example", "10.4.5.6"),
        ("dev.example", "127.0.0.1"),
    ] {
        let address: IpAddr = address.parse().unwrap();
        paper.names.insert(name.to_owned(), vec![address]);
    }
    let at = "10.0.0.2:3128".parse().unwrap();
    paper.listeners.insert(at, proxy.local_addr().unwrap());
    change(&mut paper);
    let connector = PageConnector::bind_with(
        (Ipv4Addr::LOCALHOST, 0).into(),
        TEST_NONCE,
        private,
        setting,
        Arc::new(paper),
    )
    .await
    .unwrap();
    (connector, proxy)
}

async fn accept(proxy: &TcpListener) -> TcpStream {
    let (stream, _) = timeout(HEADER_DEADLINE, proxy.accept())
        .await
        .expect("a connection to the proxy")
        .unwrap();
    stream
}

/// Accepts one page at the proxy and returns the head of its request.
async fn head(proxy: &TcpListener) -> (BufReader<TcpStream>, String) {
    let stream = accept(proxy).await;
    let mut stream = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(stream.read_line(&mut head).await.unwrap(), 0);
    }
    (stream, head)
}

/// The page's bytes arrive behind the proxy, and the answer at the page.
async fn talks(page: &mut TcpStream, site: &mut (impl AsyncReadExt + AsyncWriteExt + Unpin)) {
    page.write_all(b"asked").await.unwrap();
    let mut heard = [0; 5];
    site.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"asked");
    site.write_all(b"told").await.unwrap();
    let mut told = [0; 4];
    page.read_exact(&mut told).await.unwrap();
    assert_eq!(&told, b"told");
}

#[tokio::test]
async fn an_http_proxy_gets_tunnels_with_its_login_and_plain_requests_without_the_pages() {
    for private in [true, false] {
        let setting = "http://name:word@proxy.example:3128";
        let (connector, proxy) = behind(private, setting, |_| {}).await;
        for (scheme, port) in [(2, 443), (3, 80), (4, 8443)] {
            let mut page = peer(&connector, &TEST_NONCE, scheme, port, b"site.example").await;
            let (mut site, head) = head(&proxy).await;
            assert_eq!(
                head,
                format!(
                    "CONNECT site.example:{port} HTTP/1.1\r\n\
                     Host: site.example:{port}\r\n{LOGIN}\r\n\r\n"
                )
            );
            site.write_all(b"HTTP/1.1 200 Connected\r\n\r\n")
                .await
                .unwrap();
            assert_eq!(status(&mut page).await, READY);
            talks(&mut page, &mut site).await;
        }
        let mut page = peer(&connector, &TEST_NONCE, 1, 80, b"site.example").await;
        assert_eq!(status(&mut page).await, READY);
        page.write_all(b"GET /front HTTP/1.1\r\nHost: site.example\r\n\r\n")
            .await
            .unwrap();
        let (mut site, head) = head(&proxy).await;
        assert!(
            head.starts_with("GET http://site.example/front HTTP/1.1\r\nHost: site.example\r\n"),
            "{head}"
        );
        assert!(head.contains(LOGIN), "{head}");
        site.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
            .await
            .unwrap();
        drop(site);
        let mut told = String::new();
        page.read_to_string(&mut told).await.unwrap();
        assert!(told.ends_with("\r\n\r\nhi"), "{told}");
    }
}

#[tokio::test]
async fn a_proxy_that_refuses_opens_nothing() {
    let setting = "http://proxy.example:3128";
    let (connector, proxy) = behind(true, setting, |_| {}).await;
    for answer in [
        "HTTP/1.1 407 Login\r\nProxy-Authenticate: Basic realm=\"a\"\r\n\r\n",
        "HTTP/1.1 502 Bad\r\n\r\n",
        "HTTP/1.1 2000 Odd\r\n\r\n",
        "",
    ] {
        let mut page = peer(&connector, &TEST_NONCE, 2, 443, b"site.example").await;
        let (mut site, _) = head(&proxy).await;
        site.write_all(answer.as_bytes()).await.unwrap();
        drop(site);
        assert_eq!(status(&mut page).await, DENIED, "{answer}");
    }
}

#[tokio::test]
async fn socks_proxies_get_the_name_or_an_address() {
    let (connector, proxy) = behind(true, "socks5://proxy.example:3128", |_| {}).await;
    let mut page = peer(&connector, &TEST_NONCE, 1, 81, b"site.example").await;
    let mut site = accept(&proxy).await;
    let mut greeting = [0; 3];
    site.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, [5, 1, 0]);
    site.write_all(&[5, 0]).await.unwrap();
    let mut asked = [0; 19];
    site.read_exact(&mut asked).await.unwrap();
    assert_eq!(&asked, b"\x05\x01\x00\x03\x0csite.example\x00\x51");
    site.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    assert_eq!(status(&mut page).await, READY);
    talks(&mut page, &mut site).await;

    let (connector, proxy) = behind(true, "socks4://proxy.example:3128", |_| {}).await;
    let mut page = peer(&connector, &TEST_NONCE, 2, 443, b"site.example").await;
    let mut site = accept(&proxy).await;
    let mut asked = [0; 9];
    site.read_exact(&mut asked).await.unwrap();
    assert_eq!(asked, [4, 1, 1, 187, 93, 184, 216, 34, 0]);
    site.write_all(&[0, 90, 0, 0, 0, 0, 0, 0]).await.unwrap();
    assert_eq!(status(&mut page).await, READY);
    talks(&mut page, &mut site).await;
}

#[tokio::test]
async fn bypassed_hosts_and_the_runtime_go_around_the_proxy() {
    let site = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let direct = |paper: &mut PaperNetwork| {
        let at = "10.4.5.6:443".parse().unwrap();
        paper.listeners.insert(at, site.local_addr().unwrap());
    };
    // Named by the system here, and in the setting below.
    for (setting, system) in [
        ("", "http://proxy.example:3128;bypass=*.example"),
        (
            "http://proxy.example:3128;bypass=10.0.0.0/8,inside.example",
            "",
        ),
    ] {
        let (mut connector, proxy) = behind(true, setting, |paper| {
            direct(paper);
            paper.proxy = system.to_owned();
        })
        .await;
        let mut page = peer(&connector, &TEST_NONCE, 2, 443, b"inside.example").await;
        assert_eq!(status(&mut page).await, READY);
        accept(&site).await;
        let _page = peer(&connector, &TEST_NONCE, 2, 443, b"localhost").await;
        let dial = timeout(HEADER_DEADLINE, connector.next_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dial.port().get(), 443);
        let _page = peer(&connector, &TEST_NONCE, 2, 443, b"site.other").await;
        head(&proxy).await;
    }
}

#[tokio::test]
async fn a_proxy_script_chooses_and_its_failure_opens_nothing() {
    let script = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let setting = format!("pac+http://{}/choose", script.local_addr().unwrap());
    let (connector, proxy) = behind(true, &setting, |_| {}).await;
    let serve = async {
        const SCRIPT: &str = "function FindProxyForURL(url, host) {
            return host === 'site.example' ? 'PROXY proxy.example:3128' : 'DIRECT';
        }";
        loop {
            let (mut stream, _) = script.accept().await.unwrap();
            let _ = stream.read(&mut [0; 4096]).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                SCRIPT.len()
            );
            let _ = stream.write_all((head + SCRIPT).as_bytes()).await;
        }
    };
    let mut page = peer(&connector, &TEST_NONCE, 2, 443, b"site.example").await;
    let (mut site, asked) = tokio::select! {
        () = serve => unreachable!("the script is served until the end"),
        heard = head(&proxy) => heard,
    };
    assert!(asked.starts_with("CONNECT site.example:443 "), "{asked}");
    site.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
    assert_eq!(status(&mut page).await, READY);

    let gone = script.local_addr().unwrap();
    drop(script);
    let setting = format!("http://{gone}/proxy.pac");
    let (connector, _proxy) = behind(true, &setting, |_| {}).await;
    let mut page = peer(&connector, &TEST_NONCE, 2, 443, b"site.example").await;
    assert_eq!(status(&mut page).await, DENIED);
}

#[tokio::test]
async fn a_workspace_elsewhere_gives_its_proxy_no_private_name_and_takes_no_other_kind() {
    let setting = "http://proxy.example:3128";
    let (mut connector, proxy) = behind(false, setting, |paper| {
        let both = ["93.184.216.34", "192.168.1.4"].map(|text| text.parse().unwrap());
        paper.names.insert("both.example".into(), both.into());
    })
    .await;
    for host in [&b"inside.example"[..], b"both.example", b"192.168.1.4"] {
        let mut page = peer(&connector, &TEST_NONCE, 2, 443, host).await;
        assert_eq!(status(&mut page).await, DENIED, "{host:?}");
    }
    let _page = peer(&connector, &TEST_NONCE, 2, 443, b"dev.example").await;
    let dial = timeout(HEADER_DEADLINE, connector.next_request())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dial.port().get(), 443);
    // Only the proxy may know this one.
    let _page = peer(&connector, &TEST_NONCE, 2, 443, b"unknown.example").await;
    let (_, asked) = head(&proxy).await;
    assert!(asked.starts_with("CONNECT unknown.example:443 "), "{asked}");

    for setting in [
        "socks5://proxy.example:3128",
        "https://proxy.example:3128",
        "http://proxy.example:3128;bypass=site.example",
        "pac+http://127.0.0.1:9/a",
    ] {
        let (connector, _proxy) = behind(false, setting, |_| {}).await;
        let mut page = peer(&connector, &TEST_NONCE, 2, 443, b"site.example").await;
        assert_eq!(status(&mut page).await, DENIED, "{setting}");
    }
}

#[tokio::test]
async fn a_changed_proxy_ends_what_is_open_and_holds_for_the_next_page() {
    let connectors = PageConnectors::default();
    let profile = std::path::Path::new("proxied");
    let shared = connectors.lease(profile, TEST_NONCE, true).await.unwrap();
    let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    // The paper network of tests has no names, so the proxy goes by address.
    assert!(shared.shared.policy.borrow().proxy.is_empty());
    let setting = format!("http://{}", proxy.local_addr().unwrap());
    connectors.set_proxy(&setting).await;
    assert_eq!(**shared.shared.policy.borrow().proxy, setting);
    let later = connectors
        .lease(std::path::Path::new("later"), TEST_NONCE, true)
        .await
        .unwrap();
    assert_eq!(**later.shared.policy.borrow().proxy, setting);

    let setting = "http://proxy.example:3128";
    let (connector, proxy) = behind(true, setting, |_| {}).await;
    let mut page = peer(&connector, &TEST_NONCE, 2, 443, b"site.example").await;
    let (mut site, _) = head(&proxy).await;
    site.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
    assert_eq!(status(&mut page).await, READY);
    connector
        .shared
        .policy
        .send_modify(|policy| policy.proxy = Arc::default());
    let ended = timeout(HEADER_DEADLINE, page.read(&mut [0])).await.unwrap();
    assert!(matches!(ended, Ok(0) | Err(_)));
}
