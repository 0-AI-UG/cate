use super::{browser_tabs::web_url, settings, worker::BrowserCanvasDemand};
use cate_model::{BrowserTab, PanelId};
use cate_protocol::browser_host::page_icon_allowed;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, ObjectFit, RenderImage, Window, img, prelude::*, px,
};
use image::{Frame, RgbaImage};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use url::Url;

const SIDE: u32 = 32;
const BYTES: usize = SIDE as usize * SIDE as usize * 4;
const RETAINED: usize = 64;
/// Sites whose last icon this device keeps for the history and suggestions.
const SITES: usize = 512;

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
pub(super) struct BrowserFavicons {
    rows: VecDeque<Cached>,
    /// The last icon seen for a site, by the hash of its origin. Only pixels
    /// a browser here has shown: nothing is fetched for a list.
    sites: HashMap<String, Arc<RenderImage>>,
    folder: Option<PathBuf>,
}

fn site_key(url: &Url) -> String {
    Sha256::digest(url.origin().ascii_serialization().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn saved_sites(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let name = entry.file_name().into_string().ok()?;
            let mut pixels = Vec::with_capacity(BYTES + 1);
            fs::File::open(entry.path())
                .ok()?
                .take(BYTES as u64 + 1)
                .read_to_end(&mut pixels)
                .ok()?;
            (name.len() == 64 && pixels.len() == BYTES).then_some((name, pixels))
        })
        .take(SITES)
        .collect()
}

fn render_image(pixels: Vec<u8>) -> Option<Arc<RenderImage>> {
    let pixels = RgbaImage::from_raw(SIDE, SIDE, pixels)?;
    Some(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

impl BrowserFavicons {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_release(|cache, cx| {
            cache.clear(cx);
        })
        .detach();
        let folder = settings::data_root()
            .ok()
            .flatten()
            .map(|root| root.join("device/site-icons"));
        if let Some(folder) = folder.clone() {
            let read = cx
                .background_executor()
                .spawn(async move { saved_sites(&folder) });
            cx.spawn(async move |cache, cx| {
                let saved = read.await;
                let _ = cache.update(cx, |cache, cx| {
                    for (key, pixels) in saved {
                        if let Some(image) = render_image(pixels) {
                            cache.sites.entry(key).or_insert(image);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        Self {
            folder,
            ..Self::default()
        }
    }

    /// Keep the site's icon past this run.
    fn keep_site(
        &mut self,
        url: &Url,
        image: &Arc<RenderImage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = site_key(url);
        let known = self.sites.get(&key);
        if known.is_some_and(|known| known.as_bytes(0) == image.as_bytes(0)) {
            return;
        }
        let dropped = if known.is_none() && self.sites.len() >= SITES {
            self.sites.keys().next().cloned()
        } else {
            None
        };
        if let Some(dropped) = &dropped
            && let Some(image) = self.sites.remove(dropped)
        {
            cx.drop_image(image, Some(window));
        }
        // Its own copy: a tab's image is dropped with the tab.
        let Some(own) = image
            .as_bytes(0)
            .and_then(|pixels| render_image(pixels.to_vec()))
        else {
            return;
        };
        if let Some(retired) = self.sites.insert(key.clone(), Arc::clone(&own)) {
            cx.drop_image(retired, Some(window));
        }
        if let Some(folder) = self.folder.clone() {
            cx.background_executor()
                .spawn(async move {
                    if let Some(dropped) = dropped {
                        let _ = fs::remove_file(folder.join(dropped));
                    }
                    // Losing an icon costs a globe until the next visit.
                    if let Some(pixels) = own.as_bytes(0)
                        && fs::create_dir_all(&folder).is_ok()
                    {
                        let _ = fs::write(folder.join(key), pixels);
                    }
                })
                .detach();
        }
    }

    /// Drop the kept site icons with the browsing history.
    pub fn forget_sites(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (_, image) in std::mem::take(&mut self.sites) {
            cx.drop_image(image, Some(window));
        }
        if let Some(folder) = self.folder.clone() {
            cx.background_executor()
                .spawn(async move {
                    let _ = fs::remove_dir_all(folder);
                })
                .detach();
        }
        cx.notify();
    }

    /// The page's own icon, else the last one seen for its site.
    pub fn site(&self, url: &str) -> Option<&Arc<RenderImage>> {
        self.page(url)
            .or_else(|| self.sites.get(&site_key(&web_url(url)?)))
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
        let image = Arc::new(RenderImage::new([Frame::new(pixels)]));
        self.keep_site(&url, &image, window, cx);
        let matching = self.rows.iter().position(|row| {
            row.attachment == demand.attachment
                && row.panel == demand.panel
                && row.tab == demand.tab
                && row.navigation == demand.navigation
                && row.url == url
        });
        if matching.is_some_and(|index| self.rows[index].image.as_bytes(0) == image.as_bytes(0)) {
            return;
        }
        let retired = if let Some(index) = matching {
            self.rows.remove(index)
        } else if self.rows.len() == RETAINED {
            self.rows.pop_front()
        } else {
            None
        };
        if let Some(retired) = retired {
            cx.drop_image(retired.image, Some(window));
        }
        self.rows.push_back(Cached {
            attachment: demand.attachment,
            panel: demand.panel.clone(),
            tab: demand.tab,
            navigation: demand.navigation,
            url,
            image,
        });
        cx.notify();
    }

    pub fn tab(
        &self,
        attachment: u64,
        panel: &PanelId,
        tab: &BrowserTab,
    ) -> Option<&Arc<RenderImage>> {
        if self.rows.is_empty() {
            return None;
        }
        let url = web_url(&tab.url)?;
        self.rows.iter().rev().find_map(|row| {
            (row.attachment == attachment
                && &row.panel == panel
                && row.tab == tab.id
                && row.navigation == tab.navigation
                && row.url == url)
                .then_some(&row.image)
        })
    }

    pub fn page(&self, url: &str) -> Option<&Arc<RenderImage>> {
        if self.rows.is_empty() {
            return None;
        }
        let url = web_url(url)?;
        self.rows
            .iter()
            .rev()
            .find_map(|row| (row.url == url).then_some(&row.image))
    }

    pub fn clear(&mut self, cx: &mut App) -> bool {
        if self.rows.is_empty() {
            return false;
        }
        let retired = std::mem::take(&mut self.rows);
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
            && let Some(index) = self.rows.iter().position(|row| {
                row.attachment == demand.attachment
                    && row.panel == demand.panel
                    && row.tab == demand.tab
                    && row.navigation == demand.navigation
                    && row.url == url
            })
            && let Some(retired) = self.rows.remove(index)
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
            opener: None,
            id: 2,
            url: "https://example.test/view".into(),
            navigation: 3,
            title: None,
            pinned: false,
        };
        let (url, pixels) = observed().validate(&tab.url).unwrap();
        let cache = BrowserFavicons {
            rows: VecDeque::from([Cached {
                attachment: 7,
                panel: panel.clone(),
                tab: tab.id,
                navigation: tab.navigation,
                url,
                image: Arc::new(RenderImage::new([Frame::new(pixels)])),
            }]),
            ..Default::default()
        };
        assert!(cache.tab(7, &panel, &tab).is_some());
        assert!(cache.tab(8, &panel, &tab).is_none());
        tab.navigation += 1;
        assert!(cache.tab(7, &panel, &tab).is_none());
        assert!(cache.page("https://EXAMPLE.test:443/view").is_some());
        assert!(cache.page("https://example.test/other").is_none());
    }
}
