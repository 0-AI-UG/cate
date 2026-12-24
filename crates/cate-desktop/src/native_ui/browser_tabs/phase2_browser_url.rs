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
        assert_eq!(typed_address(input, "google").unwrap().as_str(), expected);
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
        assert_eq!(typed_address(input, "google").unwrap().as_str(), expected);
    }
}

#[test]
fn typed_single_label_hosts_with_explicit_ports_resolve_as_destinations() {
    let url =
        typed_address("myhost:8080/path", "google").expect("the explicit port identifies a host");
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
        assert!(typed_address(input, "google").is_none(), "{input}");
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
        assert!(typed_address(input, "google").is_none(), "{input}");
        assert!(web_url(input).is_none(), "{input}");
    }
}

#[test]
fn words_go_to_the_search_engine_of_the_workspace() {
    for (engine, words, expected) in [
        (
            "google",
            "cats and dogs",
            "https://www.google.com/search?q=cats+and+dogs",
        ),
        ("duckDuckGo", " rust ", "https://duckduckgo.com/?q=rust"),
        ("bing", "a&b", "https://www.bing.com/search?q=a%26b"),
        (
            "brave",
            "how to use file://",
            "https://search.brave.com/search?q=how+to+use+file%3A%2F%2F",
        ),
        (
            "removed",
            "std::fmt",
            "https://www.google.com/search?q=std%3A%3Afmt",
        ),
    ] {
        assert_eq!(typed_address(words, engine).unwrap().as_str(), expected);
    }
}
