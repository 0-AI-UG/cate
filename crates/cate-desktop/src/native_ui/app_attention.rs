//! Whether the person has the app in front, in any of its windows.

use gpui_kit::{App, Global};
use tokio::sync::watch;

pub(super) struct AppAttention(watch::Sender<bool>);

impl Global for AppAttention {}

impl Default for AppAttention {
    fn default() -> Self {
        Self(watch::channel(true).0)
    }
}

impl AppAttention {
    pub fn in_front(&self) -> watch::Receiver<bool> {
        self.0.subscribe()
    }
}

/// Called as a window becomes or stops being the active one. Asked once the
/// change is over, so moving between two windows does not count as leaving.
pub(super) fn update(cx: &mut App) {
    cx.defer(|cx| {
        let front = cx.active_window().is_some();
        if let Some(attention) = cx.try_global::<AppAttention>() {
            attention.0.send_if_modified(|shown| {
                let changed = *shown != front;
                *shown = front;
                changed
            });
        }
    });
}
