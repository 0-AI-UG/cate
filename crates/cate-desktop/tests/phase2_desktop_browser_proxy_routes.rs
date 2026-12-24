#![cfg(target_os = "macos")]

use cate_client::{WebRoute as Route, web_route as route};
use cate_foundation::fill_random;
use std::{
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::Command,
};
use url::Url;

const OUTSIDE: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 8));
const INSIDE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 4, 5, 6));

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let mut nonce = [0; 8];
        fill_random(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "cate-reference-proxy-{:016x}",
            u64::from_ne_bytes(nonce)
        ));
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn endpoint() -> TcpListener {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()
}

fn reference(mode: &str, port: u16, url: &Url) -> String {
    let scratch = Scratch::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("fixtures/browser-surface/launch/phase2_proxy_reference.swift");
    let output = Command::new("/usr/bin/xcrun")
        .args(["--sdk", "macosx", "swift", "-module-cache-path"])
        .arg(&scratch.0)
        .arg(source)
        .arg(mode)
        .arg(port.to_string())
        .arg(url.as_str())
        .env_clear()
        .env("HOME", &scratch.0)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the injected native proxy reference failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::str::from_utf8(&output.stdout).unwrap().trim().into()
}

fn required_proxy(
    diagnostics: &mut Vec<String>,
    context: &str,
    url: &Url,
    original_answer: IpAddr,
    expected_endpoint: SocketAddr,
) {
    // Compare the actual destination plan only. The reserved original
    // answer is never dialed.
    let observed = route(url, Some(&[original_answer]), true);
    let expected = Route::Client(vec![expected_endpoint]);
    println!("{context}: expected {expected:?}; observed {observed:?}");
    if observed != expected {
        diagnostics.push(format!(
            "{context}: observed {observed:?}, required {expected:?}"
        ));
    }
}

#[test]
#[ignore = "gap: browser-system-proxy-policy"]
fn browser_default_routing_consumes_the_native_system_proxy_selection() {
    let proxy = endpoint();
    let endpoint = proxy.local_addr().unwrap();
    let url = Url::parse("http://outside.example.invalid/default").unwrap();
    let selected = reference("system", endpoint.port(), &url).parse().unwrap();
    assert_eq!(endpoint, selected);
    let mut missing = Vec::new();
    required_proxy(
        &mut missing,
        "default system proxy",
        &url,
        OUTSIDE,
        selected,
    );
    assert!(
        missing.is_empty(),
        "native Browser ignored the isolated system proxy selection: {missing:?}"
    );
}

#[test]
#[ignore = "gap: browser-fixed-proxy-and-bypass-policy"]
fn browser_routes_fixed_socks_and_per_scheme_proxies_with_host_and_cidr_bypasses() {
    let socks = endpoint();
    let http = endpoint();
    let https = endpoint();
    let http_url = Url::parse("http://outside.example.invalid/fixed").unwrap();
    let https_url = Url::parse("https://outside.example.invalid/fixed").unwrap();
    let suffix = Url::parse("http://build.internal:8080/bypass").unwrap();
    let cidr = Url::parse("http://10.4.5.6:8080/bypass").unwrap();
    for (url, answers) in [(&suffix, Some([INSIDE])), (&cidr, None)] {
        assert_eq!(
            route(url, answers.as_ref().map(|value| &value[..]), true),
            Route::Client(vec![(INSIDE, 8080).into()])
        );
    }
    let mut missing = Vec::new();
    for (name, url, proxy) in [
        ("fixed SOCKS fallback", &http_url, &socks),
        ("fixed HTTP endpoint", &http_url, &http),
        ("fixed HTTPS endpoint", &https_url, &https),
    ] {
        required_proxy(
            &mut missing,
            name,
            url,
            OUTSIDE,
            proxy.local_addr().unwrap(),
        );
    }
    assert!(
        missing.is_empty(),
        "fixed Browser policy has no upstream selection: {missing:?}"
    );
}

#[test]
#[ignore = "gap: browser-pac-proxy-policy"]
fn browser_applies_native_pac_proxy_and_direct_results() {
    let proxy = endpoint();
    let endpoint = proxy.local_addr().unwrap();
    let proxied = Url::parse("http://outside.example.invalid/pac").unwrap();
    let direct = Url::parse("http://direct.example.invalid/pac").unwrap();
    assert_eq!(reference("pac", endpoint.port(), &direct), "direct");
    let selected = reference("pac", endpoint.port(), &proxied).parse().unwrap();
    assert_eq!(endpoint, selected);
    assert_eq!(
        route(&direct, Some(&[OUTSIDE]), true),
        Route::Client(vec![(OUTSIDE, 80).into()])
    );
    let mut missing = Vec::new();
    required_proxy(
        &mut missing,
        "PAC-selected proxy",
        &proxied,
        OUTSIDE,
        selected,
    );
    assert!(
        missing.is_empty(),
        "Browser routing has no PAC result input: {missing:?}"
    );
}

#[test]
#[ignore = "gap: browser-proxy-userinfo-scoped-endpoint"]
fn browser_proxy_userinfo_stays_out_of_the_dial_authority() {
    // Delimiter markers only. No account, password or authentication request.
    let proxy = TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)).unwrap();
    let endpoint = proxy.local_addr().unwrap();
    let spelling = format!("https://%40%3A@[::1]:{}", endpoint.port());
    let proxy_url = Url::parse(&spelling).unwrap();
    let authority = proxy_url.origin().ascii_serialization();
    assert_eq!(authority, format!("https://[::1]:{}", endpoint.port()));
    assert!(!authority.contains('@') && !authority.contains('%'));
    let target = Url::parse("https://outside.example.invalid/scoping").unwrap();
    let mut missing = Vec::new();
    required_proxy(
        &mut missing,
        "userinfo-free proxy endpoint",
        &target,
        OUTSIDE,
        endpoint,
    );
    assert!(
        missing.is_empty(),
        "Browser routing does not consume the sanitized proxy endpoint: {missing:?}"
    );
}
