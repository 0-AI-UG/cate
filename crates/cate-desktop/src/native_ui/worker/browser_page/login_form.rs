use cate_desktop::{DesktopBrowserPageSource, FrameDemand, PageLaunch};
use cate_protocol::browser_password_rpc::{SavedLogin, credential_origin};
use serde::Deserialize;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

const SCRIPT: &str = include_str!("login_form.js");
static NEXT_FORM: AtomicU64 = AtomicU64::new(1);

pub(super) fn enabled() -> bool {
    crate::native_ui::settings::development_flag("CATE_DEV_BROWSER_AUTOFILL")
        && std::env::var_os("CATE_DESKTOP_DATA_ROOT").is_some()
}

pub(super) fn fixture_origin(page_url: &str) -> Option<String> {
    let url = url::Url::parse(page_url).ok()?;
    let loopback = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => std::net::IpAddr::V6(ip).to_canonical().is_loopback(),
        url::Host::Domain(_) => false,
    };
    if !loopback {
        return None;
    }
    credential_origin(page_url)
}

#[derive(Clone)]
pub(in crate::native_ui) struct AutofillOffer {
    pub token: String,
    pub origin: String,
    pub form: ObservedForm,
    pub logins: Vec<SavedLogin>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::native_ui) struct ObservedForm {
    token: String,
    pub x: f64,
    pub bottom: f64,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub needs_password: bool,
}

fn script(behavior: &str, args: &impl serde::Serialize) -> Option<String> {
    let args = serde_json::to_string(args).ok()?;
    Some(format!(
        "(() => {{\n{SCRIPT}\nreturn JSON.stringify({behavior}(...{args}));\n}})()"
    ))
}

async fn evaluate(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    script: String,
) -> Option<Value> {
    let outer = source.evaluate(launch, frame, script).await.ok()?.ok()?;
    let text: String = serde_json::from_str(&outer).ok()?;
    serde_json::from_str(&text).ok()
}

pub(super) async fn observe(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    page_url: &str,
) -> Option<(String, ObservedForm)> {
    let origin = fixture_origin(page_url)?;
    let token = NEXT_FORM
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .ok()?
        .to_string();
    let request = script("observeLogin", &(&origin, &token))?;
    let form: ObservedForm =
        serde_json::from_value(evaluate(source, launch, frame, request).await?).ok()?;
    (form.token == token
        && form.viewport_width > 0.0
        && form.viewport_height > 0.0
        && (0.0..=form.viewport_width).contains(&form.x)
        && (0.0..=form.viewport_height).contains(&form.bottom))
    .then_some((origin, form))
}

impl AutofillOffer {
    pub(super) fn admitted(
        origin: String,
        form: ObservedForm,
        mut logins: Vec<SavedLogin>,
    ) -> Option<Self> {
        logins.retain(|login| login.origin == origin && login.valid());
        logins.truncate(12);
        (!logins.is_empty()).then(|| Self {
            token: form.token.clone(),
            origin,
            form,
            logins,
        })
    }

    pub(super) async fn fill(
        &self,
        source: &DesktopBrowserPageSource,
        launch: &PageLaunch,
        frame: &FrameDemand,
        login: &SavedLogin,
        password: Option<Zeroizing<String>>,
    ) -> Option<()> {
        if !self.logins.contains(login) || self.form.needs_password != password.is_some() {
            return None;
        }
        let request = script(
            "fillLogin",
            &(
                &self.origin,
                &self.token,
                &login.username,
                password.as_ref().map(|value| value.as_str()),
            ),
        )?;
        (evaluate(source, launch, frame, request).await? == Value::Bool(true)).then_some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_autofill_accepts_only_literal_loopback_web_origins() {
        assert_eq!(
            fixture_origin("http://127.0.0.1:39101/login").as_deref(),
            Some("http://127.0.0.1:39101")
        );
        assert_eq!(
            fixture_origin("https://[::1]:39101/login").as_deref(),
            Some("https://[::1]:39101")
        );
        for url in [
            "http://localhost:39101/login",
            "http://192.168.1.1/login",
            "http://0.0.0.0/login",
            "http://name@127.0.0.1:39101/login",
            "ftp://127.0.0.1/login",
        ] {
            assert!(fixture_origin(url).is_none(), "{url}");
        }
    }

    #[test]
    fn a_form_can_offer_only_logins_for_its_exact_origin() {
        let origin = "http://127.0.0.1:39101".to_owned();
        let observed = ObservedForm {
            token: "2".into(),
            x: 12.0,
            bottom: 34.0,
            viewport_width: 800.0,
            viewport_height: 600.0,
            needs_password: true,
        };
        let selected = SavedLogin {
            origin: origin.clone(),
            username: "fixture".into(),
        };
        let other = SavedLogin {
            origin: "http://127.0.0.1:39102".into(),
            username: "other".into(),
        };
        assert!(
            AutofillOffer::admitted(origin.clone(), observed.clone(), vec![other.clone()])
                .is_none()
        );
        let offer =
            AutofillOffer::admitted(origin, observed, vec![other, selected.clone()]).unwrap();
        assert_eq!(offer.token, "2");
        assert_eq!(offer.logins, [selected]);
    }
}
