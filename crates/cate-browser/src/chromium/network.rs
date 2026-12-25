//! How pages reach the network. Pages of a workspace on this machine go by
//! themselves, with the proxy of the system or of Cate's settings. All others
//! have one way: Cate's connector on this machine, which looks names up and
//! decides what may be opened. Chromium itself then knows no name and opens
//! nothing else.
use super::{ANSWER_DEADLINE, post};
use cate_protocol::browser_host::{PageProxy, PageProxyLogin};
use cef::{
    CommandLine, CompletionCallback, ImplCommandLine, ImplCompletionCallback, ImplDictionaryValue,
    ImplPreferenceManager, ImplRequestContext, ImplValue, Value, WrapCompletionCallback,
    rc::Rc as _, wrap_completion_callback,
};
use std::{
    env,
    sync::{
        Mutex, OnceLock, PoisonError,
        mpsc::{SyncSender, sync_channel},
    },
};

const HERE: &str = "127.0.0.1";

static CONNECTOR: OnceLock<Option<PageProxyLogin>> = OnceLock::new();
/// The proxy that may ask for a login, and the login.
static LOGIN: Mutex<Option<PageProxyLogin>> = Mutex::new(None);

/// Reads the way of this process, once and before Chromium starts.
pub(super) fn prepare(direct: bool) -> std::io::Result<()> {
    let connector = if direct {
        None
    } else {
        let missing = || std::io::Error::other("the page network is not configured");
        let port = env::var("CATE_PAGE_DIAL_PORT")
            .ok()
            .and_then(|port| port.parse().ok())
            .filter(|port| *port != 0)
            .ok_or_else(missing)?;
        let password = env::var("CATE_PAGE_DIAL_TOKEN")
            .ok()
            .filter(|token| token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(missing)?;
        Some(PageProxyLogin {
            host: HERE.into(),
            port,
            name: "cate".into(),
            password,
        })
    };
    set_login(connector.clone());
    let _ = CONNECTOR.set(connector);
    Ok(())
}

fn connector() -> Option<&'static PageProxyLogin> {
    CONNECTOR.get().expect("prepared before Chromium").as_ref()
}

/// From Chromium's start on, so that no request can come before it.
pub(super) fn configure(command_line: &CommandLine) {
    let Some(connector) = connector() else { return };
    for (switch, value) in [
        (
            "proxy-server",
            format!("http://{HERE}:{}", connector.port).as_str(),
        ),
        // Also for addresses that mean this machine.
        ("proxy-bypass-list", "<-loopback>"),
        (
            "host-resolver-rules",
            &format!("MAP * ~NOTFOUND , EXCLUDE {HERE}"),
        ),
    ] {
        command_line.append_switch_with_value(Some(&switch.into()), Some(&value.into()));
    }
    command_line.append_switch(Some(&"disable-quic".into()));
}

/// Before the first page. Calls between pages would else go around a proxy.
pub(super) fn started() -> bool {
    if connector().is_none() {
        return true;
    }
    let Some(mut policy) = cef::value_create() else {
        return false;
    };
    policy.set_string(Some(&"disable_non_proxied_udp".into()));
    prefer("webrtc.ip_handling_policy", &mut policy)
}

pub(super) fn prefer(name: &str, value: &mut Value) -> bool {
    // Chromium refuses to set anything without a place for its reason.
    let mut error = cef::CefString::from(" ");
    let set = cef::request_context_get_global_context().is_some_and(|context| {
        context.set_preference(Some(&name.into()), Some(value), Some(&mut error)) == 1
    });
    if !set {
        eprintln!("cate-browser-host: Chromium does not take {name}: {error}");
    }
    set
}

wrap_completion_callback! {
    struct Closed {
        done: SyncSender<bool>,
    }

    impl CompletionCallback {
        fn on_complete(&self) {
            let _ = self.done.try_send(true);
        }
    }
}

/// Follows another proxy. False where pages have no network of their own.
pub(super) fn follow(proxy: PageProxy) -> bool {
    if connector().is_some() {
        return false;
    }
    let (done, closed) = sync_channel(1);
    post(move || {
        if !set_proxy(proxy) {
            let _ = done.try_send(false);
            return;
        }
        if let Some(context) = cef::request_context_get_global_context() {
            // What followed the old one ends.
            context.close_all_connections(Some(&mut Closed::new(done)));
        }
    });
    closed.recv_timeout(ANSWER_DEADLINE).unwrap_or(false)
}

fn set_proxy(proxy: PageProxy) -> bool {
    let (Some(mut value), Some(mut fields)) = (cef::value_create(), cef::dictionary_value_create())
    else {
        return false;
    };
    let mut login = None;
    let entries = match proxy {
        PageProxy::System => vec![("mode", "system".to_owned())],
        PageProxy::Script { url } => vec![("mode", "pac_script".to_owned()), ("pac_url", url)],
        PageProxy::Fixed {
            servers,
            bypass,
            login: given,
        } => {
            login = given;
            vec![
                ("mode", "fixed_servers".to_owned()),
                ("server", servers),
                ("bypass_list", bypass),
            ]
        }
    };
    for (name, entry) in entries {
        fields.set_string(Some(&name.into()), Some(&entry.as_str().into()));
    }
    value.set_dictionary(Some(&mut fields));
    set_login(login);
    prefer("proxy", &mut value)
}

fn set_login(login: Option<PageProxyLogin>) {
    *LOGIN.lock().unwrap_or_else(PoisonError::into_inner) = login;
}

/// The name and the password for the proxy that asks, only for ours.
pub(super) fn login(host: &str, port: i32) -> Option<(String, String)> {
    let login = LOGIN.lock().unwrap_or_else(PoisonError::into_inner);
    login
        .as_ref()
        .filter(|login| {
            login.host == host.trim_matches(['[', ']']) && i32::from(login.port) == port
        })
        .map(|login| (login.name.clone(), login.password.clone()))
}
