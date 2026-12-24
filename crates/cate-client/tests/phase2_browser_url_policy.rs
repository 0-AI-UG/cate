use cate_client::{WebRoute as Route, web_route as route};
use std::num::NonZeroU16;
use url::Url;

#[test]
fn local_and_remote_file_authorities_cannot_be_routed_as_web_requests() {
    for input in [
        "file:///private-fixture/a%23b%20c.html",
        "file:///C:/private-fixture/index.html",
        "file://localhost/private-fixture/index.html",
        "file://server.test/share/index.html",
        "data:text/plain,Cate%20fixture",
        "about:blank",
    ] {
        let url = Url::parse(input).unwrap();
        assert_eq!(route(&url, None, false), Route::Denied, "{input}");
        assert_eq!(route(&url, None, true), Route::Denied, "{input}");
    }

    let url = Url::parse("https://example.test/a.html").unwrap();
    assert_eq!(
        route(&url, None, false),
        Route::Resolve {
            host: "example.test",
            port: NonZeroU16::new(443).unwrap(),
        }
    );
}

#[test]
fn normalized_loopback_hosts_route_to_the_runtime_service_at_the_selected_port() {
    for (input, port) in [
        ("http://localhost/", 80),
        ("http://localhost:3000/", 3000),
        ("http://127.0.0.1:8080/", 8080),
        ("http://[::1]:8080/", 8080),
    ] {
        let url = Url::parse(input).unwrap();
        assert_eq!(
            route(&url, None, false),
            Route::RuntimeLoopback(NonZeroU16::new(port).unwrap()),
            "{input}"
        );
    }
}
