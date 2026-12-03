use servo::{FaviconThumbnail, LoadStatus};

use super::{LivePage, ProbeFrameStatus};

impl LivePage {
    pub(in super::super) fn favicon(
        &self,
        requested_navigation: u64,
    ) -> Result<(u64, Option<FaviconThumbnail>), ProbeFrameStatus> {
        let (Some(renderer), Some((navigation, url, _))) = (&self.renderer, &self.request) else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if requested_navigation != *navigation || renderer.ready.pdf.is_some() {
            return Err(ProbeFrameStatus::Stale);
        }

        renderer.servo.spin_event_loop();
        if self.offered.is_some()
            || renderer
                .view
                .url()
                .as_ref()
                .is_some_and(|actual| actual != url)
        {
            return Err(ProbeFrameStatus::Stale);
        }
        if !self.published
            || renderer.ready.load_started.get()
            || renderer.view.load_status() != LoadStatus::Complete
            || renderer.view.url().is_none()
        {
            return Err(ProbeFrameStatus::Unavailable);
        }
        let (revision, favicon) = renderer.view.active_page_favicon(url);
        Ok((revision, favicon.as_deref().cloned()))
    }
}
