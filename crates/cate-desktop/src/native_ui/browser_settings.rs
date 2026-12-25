//! Settings > Browser: where links open, and the proxy of this device.

use super::{
    WorkspacesView,
    design::{self, ui_px},
    worker::{Request, Snapshot},
};
use cate_desktop::BrowserPreferences;
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, ParentElement, Styled, Subscription, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};

const PROXY: &str = "Local workspaces use your system proxy when empty. Supports authenticated HTTP/HTTPS proxies, SOCKS proxies, PAC URLs (.pac or pac+https://\u{2026}), and ;bypass= lists. Remote workspaces support HTTP proxy URLs only.";

/// The proxy's text, rebuilt when the setting changes from elsewhere.
pub(super) struct ProxyInput {
    shown: BrowserPreferences,
    input: Entity<InputState>,
    _events: Subscription,
}

impl ProxyInput {
    fn new(
        shown: BrowserPreferences,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://proxy.company.com:8080")
                .default_value(shown.proxy.clone())
        });
        let events = cx.subscribe(&input, |view, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let proxy = input.read(cx).value().trim().to_owned();
                view.change_browser_preferences(BrowserPreferences { proxy }, cx);
            }
        });
        Self {
            shown,
            input,
            _events: events,
        }
    }
}

impl WorkspacesView {
    fn change_browser_preferences(&mut self, changed: BrowserPreferences, cx: &mut Context<Self>) {
        let Some(input) = self.browser_settings_input.as_mut() else {
            return;
        };
        if !changed.valid() || input.shown == changed {
            return;
        }
        input.shown = changed.clone();
        self.snapshot.browser_preferences = Some(changed.clone());
        self.request(Request::SaveBrowserPreferences(changed), cx);
    }

    pub(super) fn browser_page(
        snapshot: &Snapshot,
        input: &mut Option<ProxyInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preferences = snapshot.browser_preferences.clone().unwrap_or_default();
        if input
            .as_ref()
            .is_none_or(|input| input.shown != preferences)
        {
            *input = Some(ProxyInput::new(preferences.clone(), window, cx));
        }
        let input = input.as_ref().expect("the proxy's text");
        // A proxy that cannot be used stops every page, so say why here.
        let description = match preferences.proxy_problem() {
            Some(problem) => format!("Pages do not open: {problem}. {PROXY}"),
            None => PROXY.to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .child(design::setting_row(
                "Open links",
                Some(
                    "Where a web link opens when you \u{2318}-click it in a terminal. \u{21e7}\u{2318}-click always uses the system browser."
                        .into(),
                ),
                Self::link_open_select(super::terminal_settings::current(cx).link_open_target, cx),
                cx,
            ))
            .child(design::setting_row(
                "Proxy",
                Some(description.into()),
                div().w(ui_px(260.0)).child(
                    Input::new(&input.input)
                        .small()
                        .id("browser-proxy")
                        .aria_label("Proxy"),
                ),
                cx,
            ))
            .into_any_element()
    }
}
