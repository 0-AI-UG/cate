//! The proxies macOS names for an address: from the system's network settings
//! or from a proxy script, which CFNetwork loads and runs.
#![allow(unsafe_code)]

use super::web_proxy::{Hop, Kind, Proxy};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFError, CFNumber, CFRetained, CFRunLoop, CFRunLoopSource, CFString,
    CFType, CFURL,
};
use std::{
    cell::RefCell,
    ffi::c_void,
    io,
    ptr::NonNull,
    time::{Duration, Instant},
};
use url::Url;

/// A page waits 15 seconds, and still has to reach its site.
const SCRIPT_DEADLINE: Duration = Duration::from_secs(8);
/// A script can name another one only through the system's settings.
const MAX_SCRIPTS: usize = 2;

#[repr(C)]
struct ClientContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    describe: *const c_void,
}

type Answered = unsafe extern "C-unwind" fn(*mut c_void, *const CFArray, *const CFError);

#[link(name = "CFNetwork", kind = "framework")]
unsafe extern "C-unwind" {
    static kCFProxyTypeKey: &'static CFString;
    static kCFProxyHostNameKey: &'static CFString;
    static kCFProxyPortNumberKey: &'static CFString;
    static kCFProxyAutoConfigurationURLKey: &'static CFString;
    static kCFProxyTypeNone: &'static CFString;
    static kCFProxyTypeHTTP: &'static CFString;
    static kCFProxyTypeHTTPS: &'static CFString;
    static kCFProxyTypeSOCKS: &'static CFString;
    static kCFProxyTypeAutoConfigurationURL: &'static CFString;

    fn CFNetworkCopySystemProxySettings() -> *mut CFDictionary;
    fn CFNetworkCopyProxiesForURL(url: &CFURL, settings: &CFDictionary) -> *mut CFArray;
    fn CFNetworkExecuteProxyAutoConfigurationURL(
        script: &CFURL,
        target: &CFURL,
        answered: Answered,
        context: *mut ClientContext,
    ) -> *mut CFRunLoopSource;
}

/// Blocks, at most for the script's deadline.
pub(super) fn system(url: &Url) -> io::Result<Vec<Hop>> {
    // SAFETY: Returns an owned dictionary or null.
    let settings = unsafe { owned(CFNetworkCopySystemProxySettings()) };
    match settings {
        Some(settings) => from_settings(&settings, url),
        None => Ok(vec![Hop::Direct]),
    }
}

fn from_settings(settings: &CFDictionary, url: &Url) -> io::Result<Vec<Hop>> {
    let url = cf_url(&web_form(url))?;
    // SAFETY: Both arguments live over the call, which returns an owned array
    // or null.
    let found = unsafe { owned(CFNetworkCopyProxiesForURL(&url, settings)) };
    let found = found.ok_or_else(|| io::Error::other("macOS names no proxy"))?;
    // A script of the system that does not answer means no proxy, as in
    // Chromium. The setting of Cate names its script on purpose and fails.
    hops(&found, &url, MAX_SCRIPTS)
}

/// Blocks, at most for the script's deadline.
pub(super) fn script(script: &Url, url: &Url) -> io::Result<Vec<Hop>> {
    let url = cf_url(&web_form(url))?;
    let answer = run(&*cf_url(script)?, &url)?;
    hops(&answer, &url, 0)
}

/// CFNetwork knows web addresses, and no web sockets.
fn web_form(url: &Url) -> Url {
    let text = match url.scheme() {
        "ws" | "wss" => format!("https{}", &url[url::Position::AfterScheme..]),
        _ => return url.clone(),
    };
    Url::parse(&text).unwrap_or_else(|_| url.clone())
}

fn hops(found: &CFArray, url: &CFURL, scripts: usize) -> io::Result<Vec<Hop>> {
    let mut hops = Vec::new();
    // SAFETY: CFNetwork documents an array of dictionaries with string keys.
    let found: &CFArray<CFDictionary<CFString, CFType>> = unsafe { found.cast_unchecked() };
    for entry in found {
        // SAFETY: Constants of the framework.
        let (kind, script, keys) = unsafe {
            (
                kCFProxyTypeKey,
                kCFProxyAutoConfigurationURLKey,
                (kCFProxyHostNameKey, kCFProxyPortNumberKey),
            )
        };
        let Some(named) = entry
            .get(kind)
            .and_then(|kind| kind.downcast::<CFString>().ok())
        else {
            continue;
        };
        // SAFETY: Constants of the framework.
        let kind = unsafe {
            if *named == *kCFProxyTypeNone {
                hops.push(Hop::Direct);
                continue;
            } else if *named == *kCFProxyTypeAutoConfigurationURL {
                let script = entry
                    .get(script)
                    .and_then(|script| script.downcast::<CFURL>().ok());
                match script {
                    Some(script) if scripts > 0 => match run(&script, url) {
                        Ok(answer) => hops.extend(self::hops(&answer, url, scripts - 1)?),
                        Err(_) => hops.push(Hop::Direct),
                    },
                    _ => {}
                }
                continue;
            } else if *named == *kCFProxyTypeHTTP || *named == *kCFProxyTypeHTTPS {
                // Both are plain HTTP proxies; the second is for https pages.
                Kind::Http
            } else if *named == *kCFProxyTypeSOCKS {
                Kind::Socks5
            } else {
                continue;
            }
        };
        let host = entry
            .get(keys.0)
            .and_then(|host| host.downcast::<CFString>().ok());
        let port = entry
            .get(keys.1)
            .and_then(|port| port.downcast::<CFNumber>().ok())
            .and_then(|port| u16::try_from(port.as_i64()?).ok())
            .filter(|port| *port != 0);
        if let Some(host) = host {
            hops.push(Hop::Proxy(Proxy {
                kind,
                host: host.to_string(),
                port: port.unwrap_or(if kind == Kind::Http { 80 } else { 1080 }),
                login: None,
            }));
        }
    }
    if hops.is_empty() {
        return Err(io::Error::other(
            "the proxy script names nothing Cate can use",
        ));
    }
    Ok(hops)
}

fn run(script: &CFURL, url: &CFURL) -> io::Result<CFRetained<CFArray>> {
    type Answer = RefCell<Option<Option<CFRetained<CFArray>>>>;

    /// Runs on the loop below, on this thread.
    unsafe extern "C-unwind" fn answered(
        info: *mut c_void,
        proxies: *const CFArray,
        _: *const CFError,
    ) {
        // SAFETY: `info` is the answer below, which outlives its run loop.
        // The array belongs to the caller and is retained to be kept.
        unsafe {
            let proxies = NonNull::new(proxies.cast_mut()).map(|found| CFRetained::retain(found));
            *(*info.cast::<Answer>()).borrow_mut() = Some(proxies);
        }
    }

    let answer = Answer::default();
    let mut context = ClientContext {
        version: 0,
        info: (&raw const answer).cast_mut().cast(),
        retain: std::ptr::null(),
        release: std::ptr::null(),
        describe: std::ptr::null(),
    };
    // SAFETY: The function copies the context, and returns an owned source.
    let source = unsafe {
        owned(CFNetworkExecuteProxyAutoConfigurationURL(
            script,
            url,
            answered,
            &raw mut context,
        ))
    }
    .ok_or_else(|| io::Error::other("the proxy script cannot be loaded"))?;
    let lane = CFRunLoop::current().ok_or_else(|| io::Error::other("no run loop"))?;
    let mode = CFString::from_static_str("com.cate.app.proxy-script");
    lane.add_source(Some(&source), Some(&mode));
    let deadline = Instant::now() + SCRIPT_DEADLINE;
    while answer.borrow().is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        CFRunLoop::run_in_mode(Some(&mode), left.as_secs_f64(), true);
    }
    // No callback comes after this, so the answer may go.
    source.invalidate();
    match answer.into_inner() {
        Some(Some(found)) => Ok(found),
        Some(None) => Err(io::Error::other("the proxy script failed")),
        None => Err(io::ErrorKind::TimedOut.into()),
    }
}

fn cf_url(url: &Url) -> io::Result<CFRetained<CFURL>> {
    CFURL::from_string(None, &CFString::from_str(url.as_str()), None)
        .ok_or_else(|| io::Error::other("macOS does not read this address"))
}

/// Takes over an object that the caller must release.
///
/// # Safety
///
/// `object` is null or an object this call may own.
unsafe fn owned<T: objc2_core_foundation::Type>(object: *mut T) -> Option<CFRetained<T>> {
    // SAFETY: Guaranteed by the caller.
    NonNull::new(object).map(|object| unsafe { CFRetained::from_raw(object) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    fn text(hops: &[Hop]) -> String {
        hops.iter()
            .map(|hop| match hop {
                Hop::Direct => "direct".to_owned(),
                Hop::Proxy(proxy) => format!("{:?}|{}|{}", proxy.kind, proxy.host, proxy.port),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn at(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    #[test]
    fn the_proxies_and_exceptions_of_the_system_are_read() {
        let key = CFString::from_static_str;
        let (on, web, secure) = (
            CFNumber::new_i32(1),
            CFNumber::new_i32(81),
            CFNumber::new_i32(82),
        );
        let host = key("127.0.0.1");
        let exceptions = CFArray::from_retained_objects(&[key("*.inside.example")]);
        // The settings of a Mac on paper, never those of this one.
        let settings = CFDictionary::<CFString, CFType>::from_slices(
            &[
                &key("HTTPEnable"),
                &key("HTTPProxy"),
                &key("HTTPPort"),
                &key("HTTPSEnable"),
                &key("HTTPSProxy"),
                &key("HTTPSPort"),
                &key("ExceptionsList"),
            ],
            &[&on, &host, &web, &on, &host, &secure, &exceptions],
        );
        // SAFETY: Only forgets the types of keys and values.
        let settings: &CFDictionary = unsafe { settings.cast_unchecked() };
        for (url, expected) in [
            ("http://site.example/", "Http|127.0.0.1|81"),
            ("https://site.example/", "Http|127.0.0.1|82"),
            ("wss://site.example/", "Http|127.0.0.1|82"),
            ("https://a.inside.example/", "direct"),
        ] {
            assert_eq!(
                text(&from_settings(settings, &at(url)).unwrap()),
                expected,
                "{url}"
            );
        }
    }

    #[test]
    fn a_proxy_script_decides_for_each_host() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            const SCRIPT: &str = "function FindProxyForURL(url, host) {
                if (host === 'direct.example') return 'DIRECT';
                return 'PROXY p.example:81; SOCKS s.example:82; DIRECT';
            }";
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0; 4096]);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{SCRIPT}",
                    SCRIPT.len()
                );
            }
        });
        let pac = at(&format!("http://{address}/proxy.pac"));
        let hops = script(&pac, &at("http://site.example/")).unwrap();
        assert_eq!(text(&hops), "Http|p.example|81 Socks5|s.example|82 direct");
        let hops = script(&pac, &at("https://direct.example/")).unwrap();
        assert_eq!(text(&hops), "direct");
        // A script that is not there does not turn into no proxy.
        let gone = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let gone = at(&format!("http://{gone}/proxy.pac"));
        assert!(script(&gone, &at("http://site.example/")).is_err());
    }
}
