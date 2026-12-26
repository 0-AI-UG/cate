use super::{browser_tabs::web_url, worker::BrowserCanvasDemand};
use cate_model::{BrowserTab, PanelId};
use cate_protocol::browser_host::page_icon_allowed;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, ObjectFit, RenderImage, Window, img, prelude::*, px,
};
use image::{Frame, RgbaImage};
use std::{collections::VecDeque, sync::Arc};
use url::Url;

const SIDE: u32 = 32;
const BYTES: usize = SIDE as usize * SIDE as usize * 4;
const RETAINED: usize = 64;

/// Private Desktop frame metadata. A host must prove the observation's
/// document identity and the icon's initiating and final addresses before
/// forwarding it.
pub(super) struct FaviconObservation {
    pub page_url: String,
    pub request_url: String,
    pub response_url: String,
    pub rgba: Vec<u8>,
}

impl FaviconObservation {
    fn validate(self, expected: &str) -> Option<(Url, RgbaImage)> {
        let page = web_url(expected)?;
        let allowed = |url: &str| {
            web_url(url).is_some_and(|url| page_icon_allowed(page.as_str(), url.as_str()))
        };
        if web_url(&self.page_url)? != page
            || !allowed(&self.request_url)
            || !allowed(&self.response_url)
            || self.rgba.len() != BYTES
        {
            return None;
        }
        let mut pixels = self.rgba;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some((page, RgbaImage::from_raw(SIDE, SIDE, pixels)?))
    }
}

struct Cached {
    attachment: u64,
    panel: PanelId,
    tab: u64,
    navigation: u64,
    url: Url,
    image: Arc<RenderImage>,
}

#[derive(Default)]
pub(super) struct BrowserFavicons(VecDeque<Cached>);

impl BrowserFavicons {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_release(|cache, cx| {
            cache.clear(cx);
        })
        .detach();
        Self::default()
    }

    pub fn admit(
        &mut self,
        demand: &BrowserCanvasDemand,
        expected: &str,
        observed: FaviconObservation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((url, pixels)) = observed.validate(expected) else {
            return;
        };
        let matching = self.0.iter().position(|row| {
            row.attachment == demand.attachment
                && row.panel == demand.panel
                && row.tab == demand.tab
                && row.navigation == demand.navigation
                && row.url == url
        });
        if matching.is_some_and(|index| {
            self.0[index].image.as_bytes(0) == Some(pixels.as_raw().as_slice())
        }) {
            return;
        }
        let retired = if let Some(index) = matching {
            self.0.remove(index)
        } else if self.0.len() == RETAINED {
            self.0.pop_front()
        } else {
            None
        };
        if let Some(retired) = retired {
            cx.drop_image(retired.image, Some(window));
        }
        self.0.push_back(Cached {
            attachment: demand.attachment,
            panel: demand.panel.clone(),
            tab: demand.tab,
            navigation: demand.navigation,
            url,
            image: Arc::new(RenderImage::new([Frame::new(pixels)])),
        });
        cx.notify();
    }

    pub fn tab(
        &self,
        attachment: u64,
        panel: &PanelId,
        tab: &BrowserTab,
    ) -> Option<&Arc<RenderImage>> {
        if self.0.is_empty() {
            return None;
        }
        let url = web_url(&tab.url)?;
        self.0.iter().rev().find_map(|row| {
            (row.attachment == attachment
                && &row.panel == panel
                && row.tab == tab.id
                && row.navigation == tab.navigation
                && row.url == url)
                .then_some(&row.image)
        })
    }

    pub fn page(&self, url: &str) -> Option<&Arc<RenderImage>> {
        if self.0.is_empty() {
            return None;
        }
        let url = web_url(url)?;
        self.0
            .iter()
            .rev()
            .find_map(|row| (row.url == url).then_some(&row.image))
    }

    pub fn clear(&mut self, cx: &mut App) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let retired = std::mem::take(&mut self.0);
        // A window being updated is outside App's window list until the
        // update ends. Remove the atlas entries after it is restored.
        cx.defer(move |cx| {
            for entry in retired {
                cx.drop_image(entry.image, None);
            }
        });
        true
    }

    pub fn clear_tab(
        &mut self,
        demand: &BrowserCanvasDemand,
        expected: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(url) = web_url(expected)
            && let Some(index) = self.0.iter().position(|row| {
                row.attachment == demand.attachment
                    && row.panel == demand.panel
                    && row.tab == demand.tab
                    && row.navigation == demand.navigation
                    && row.url == url
            })
            && let Some(retired) = self.0.remove(index)
        {
            cx.drop_image(retired.image, Some(window));
            cx.notify();
        }
    }
}

pub(super) fn thumbnail(image: &Arc<RenderImage>) -> AnyElement {
    img(Arc::clone(image))
        .size(px(13.0))
        .flex_none()
        .object_fit(ObjectFit::Contain)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observed() -> FaviconObservation {
        FaviconObservation {
            page_url: "https://example.test/view".into(),
            request_url: "https://EXAMPLE.test:443/icon.png".into(),
            response_url: "https://example.test/icons/raster.png".into(),
            rgba: [255, 0, 127, 255].repeat(BYTES / 4),
        }
    }

    #[test]
    fn an_icon_is_https_of_any_origin_or_http_of_the_pages_own() {
        let admitted = |page: &str, icon: &str| {
            let mut request = observed();
            request.page_url = page.into();
            request.request_url = icon.into();
            let mut response = observed();
            response.page_url = page.into();
            response.response_url = icon.into();
            let both = [request, response].map(|icon| icon.validate(page).is_some());
            assert_eq!(both[0], both[1]);
            both[0]
        };
        let https = "https://example.test/view";
        let http = "http://localhost:3000/view";
        for (page, icon) in [
            (https, "https://elsewhere.test/icon.png"),
            (https, "https://example.test:444/icon.png"),
            (http, "http://localhost:3000/icon.png"),
            (http, "https://elsewhere.test/icon.png"),
        ] {
            assert!(admitted(page, icon), "{page} {icon}");
        }
        for (page, icon) in [
            (https, "http://example.test/icon.png"),
            (http, "http://localhost:3001/icon.png"),
            (http, "http://127.0.0.1:3000/icon.png"),
            (https, "https://user@example.test/icon.png"),
            (https, "data:image/png;base64,"),
        ] {
            assert!(!admitted(page, icon), "{page} {icon}");
        }
    }

    #[test]
    fn favicon_requires_the_exact_page_and_a_bounded_bitmap() {
        let page = "https://example.test/view";
        let (_, image) = observed().validate(page).unwrap();
        assert_eq!(image.dimensions(), (SIDE, SIDE));
        assert_eq!(image.get_pixel(0, 0).0, [127, 0, 255, 255]);
        assert!(observed().validate("https://example.test/other").is_none());
        let mut oversized = observed();
        oversized.rgba.push(0);
        assert!(oversized.validate(page).is_none());
    }

    #[test]
    fn favicon_lookup_does_not_follow_a_different_tab_navigation_or_page() {
        let panel = PanelId::new("browser").unwrap();
        let mut tab = BrowserTab {
            id: 2,
            url: "https://example.test/view".into(),
            navigation: 3,
            title: None,
            pinned: false,
        };
        let (url, pixels) = observed().validate(&tab.url).unwrap();
        let cache = BrowserFavicons(VecDeque::from([Cached {
            attachment: 7,
            panel: panel.clone(),
            tab: tab.id,
            navigation: tab.navigation,
            url,
            image: Arc::new(RenderImage::new([Frame::new(pixels)])),
        }]));
        assert!(cache.tab(7, &panel, &tab).is_some());
        assert!(cache.tab(8, &panel, &tab).is_none());
        tab.navigation += 1;
        assert!(cache.tab(7, &panel, &tab).is_none());
        assert!(cache.page("https://EXAMPLE.test:443/view").is_some());
        assert!(cache.page("https://example.test/other").is_none());
    }
}
