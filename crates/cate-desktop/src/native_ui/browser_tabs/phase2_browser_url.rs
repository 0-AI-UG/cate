use super::{BROWSER_NEW_TAB_URL, typed_address, web_url};

#[test]
fn typed_http_addresses_preserve_explicit_schemes_and_url_components() {
    for (input, expected) in [
        ("http://example.test", "http://example.test/"),
        ("https://example.test/path", "https://example.test/path"),
        (
            "https://example.test:8443/path?q=a%23b#anchor",
            "https://example.test:8443/path?q=a%23b#anchor",
        ),
    ] {
        assert_eq!(typed_address(input).unwrap().as_str(), expected);
        assert_eq!(web_url(input).unwrap().as_str(), expected);
    }
}

#[test]
fn typed_hostnames_distinguish_domains_and_loopback_services() {
    for (input, expected) in [
        ("example.test", "https://example.test/"),
        ("localhost:3000", "http://localhost:3000/"),
        ("127.0.0.1:8080", "http://127.0.0.1:8080/"),
        ("[::1]:8080", "http://[::1]:8080/"),
    ] {
        assert_eq!(typed_address(input).unwrap().as_str(), expected);
    }
}

#[test]
#[ignore = "gap: browser-address-single-label-host-port"]
fn typed_single_label_hosts_with_explicit_ports_resolve_as_destinations() {
    let url = typed_address("myhost:8080/path").expect("the explicit port identifies a host");
    assert_eq!(url.host_str(), Some("myhost"));
    assert_eq!(url.port(), Some(8080));
    assert_eq!(url.path(), "/path");
}

#[test]
fn browser_address_input_excludes_ambient_local_file_paths_and_authorities() {
    for input in [
        "/private-fixture/index.html",
        "/private-fixture/a#b c.html",
        "/private-fixture/a?b.html",
        "/private-fixture/100%done.html",
        r"C:\private-fixture\index.html",
        "C:/private-fixture/index.html",
        r"C:\private-fixture\a#b.html",
        "file:///private-fixture/index.html",
        "file:///private-fixture/a%23b%20c.html",
        "file:///C:/private-fixture/index.html",
        "file://localhost/private-fixture/index.html",
        "file://server.test/share/index.html",
    ] {
        assert!(typed_address(input).is_none(), "{input}");
        assert!(web_url(input).is_none(), "{input}");
    }
}

#[test]
fn browser_web_admission_excludes_internal_and_data_scheme_addresses() {
    for input in [
        "about:blank",
        BROWSER_NEW_TAB_URL,
        "chrome://history/",
        "data:text/plain,Cate%20fixture",
    ] {
        assert!(typed_address(input).is_none(), "{input}");
        assert!(web_url(input).is_none(), "{input}");
    }
}

#[test]
#[ignore = "gap: browser-address-resolution-search"]
fn browser_address_input_resolves_a_search_phrase_through_a_search_provider() {
    assert_eq!(
        typed_address("cats and dogs")
            .expect("the search phrase should resolve to a search destination")
            .query_pairs()
            .find(|(name, _)| name == "q")
            .map(|(_, value)| value.into_owned()),
        Some("cats and dogs".into()),
    );
}
