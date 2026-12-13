use crate::support::{Fixture, SCOPE, WAIT, identity, registration, until};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep, timeout},
};

#[tokio::test]
async fn a_restart_keeps_the_pin_and_a_new_registration_restores_everything() {
    let fixture = Fixture::start(|_| {}).await;
    let (device, runtime) = (identity(), identity());
    let host = fixture.client(&runtime);
    host.register(&registration(&[&device], None), until())
        .await
        .unwrap();
    let (mut near, _far) = fixture.legs(&device, &runtime).await;
    let polling = tokio::spawn({
        let host = host.clone();
        async move { host.next_relay(SCOPE, until()).await }
    });
    sleep(Duration::from_millis(100)).await;
    let pin = fixture.service.pin;

    let fixture = fixture.restart().await;
    assert_eq!(fixture.service.pin, pin);
    let ended = timeout(WAIT, near.read(&mut [0; 1])).await.unwrap();
    assert!(matches!(ended, Ok(0) | Err(_)));
    assert!(polling.await.unwrap().is_err());
    // The clients of before still fit. This tells the runtime to register.
    assert_eq!(
        host.next_relay(SCOPE, until()).await.unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    host.register(&registration(&[&device], None), until())
        .await
        .unwrap();
    let (mut near, mut far) = fixture.legs(&device, &runtime).await;
    near.write_all(b"again").await.unwrap();
    near.flush().await.unwrap();
    let mut again = [0; 5];
    timeout(WAIT, far.read_exact(&mut again))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&again, b"again");
}

#[tokio::test]
async fn a_drain_ends_polls_at_once_and_a_session_at_its_next_pause() {
    let fixture = Fixture::start(|_| {}).await;
    let (device, runtime) = (identity(), identity());
    let host = fixture.client(&runtime);
    host.register(&registration(&[&device], None), until())
        .await
        .unwrap();
    let (mut near, mut far) = fixture.legs(&device, &runtime).await;
    let polling = tokio::spawn(async move { host.next_relay(SCOPE, until()).await });
    sleep(Duration::from_millis(100)).await;
    let http = fixture.service.http;
    let address = fixture.service.rendezvous;
    assert!(get(http, "/healthz").await.starts_with("HTTP/1.1 200"));

    let started = Instant::now();
    let stopping = tokio::spawn(fixture.service.shutdown(Duration::from_secs(20)));
    assert_eq!(
        timeout(Duration::from_secs(1), polling)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        None
    );
    // Busy for longer than the pause that would end the session.
    for _ in 0..8 {
        near.write_all(b"x").await.unwrap();
        near.flush().await.unwrap();
        timeout(WAIT, far.read_exact(&mut [0; 1]))
            .await
            .unwrap()
            .unwrap();
        sleep(Duration::from_millis(200)).await;
    }
    let health = get(http, "/healthz").await;
    assert!(health.starts_with("HTTP/1.1 503"), "{health}");
    assert!(TcpStream::connect(address).await.is_err());
    timeout(WAIT, stopping).await.unwrap().unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    let ended = timeout(WAIT, near.read(&mut [0; 1])).await.unwrap();
    assert!(matches!(ended, Ok(0) | Err(_)));
}

#[tokio::test]
async fn pages_serve_health_the_pairing_link_and_the_app_association() {
    let fixture = Fixture::start(|_| {}).await;
    let http = fixture.service.http;
    let health = get(http, "/healthz").await;
    assert!(health.ends_with(r#"{"ok":true}"#), "{health}");
    let association = get(http, "/.well-known/apple-app-site-association").await;
    assert!(association.contains("content-type: application/json"));
    let body: serde_json::Value =
        serde_json::from_str(association.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    let detail = &body["applinks"]["details"][0];
    assert_eq!(detail["appIDs"][0], "F7PH54XQ6J.com.0ai.cate.ios");
    assert_eq!(detail["components"][0]["/"], "/pair");
    let page = get(http, "/pair?x=1").await;
    assert!(page.contains("cache-control: no-store"));
    assert!(page.contains("script-src 'sha256-"));
    assert!(page.contains("cate://pair?"));
    assert!(get(http, "/other").await.starts_with("HTTP/1.1 404"));
}

async fn get(address: std::net::SocketAddr, path: &str) -> String {
    let mut tcp = TcpStream::connect(address).await.unwrap();
    tcp.write_all(format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut reply = String::new();
    timeout(WAIT, tcp.read_to_string(&mut reply))
        .await
        .unwrap()
        .unwrap();
    reply
}
