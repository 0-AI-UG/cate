//! Which pages of a host changed. The host names the slot of a page once
//! after each look the desktop took at it, so nobody has to ask.
use cate_model::PanelId;
use cate_protocol::browser_host::{PAGE_DOWNLOADS_NEWS, PAGE_STATE_NEWS};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::watch,
};

type Tab = (PanelId, u64);

static NEXT_HOST: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct News {
    /// Another one for each host process.
    host: u64,
    downloads: u64,
    slots: BTreeMap<u64, Tab>,
    /// Of everything, and of everything but the pictures.
    revisions: BTreeMap<Tab, (u64, u64)>,
}

pub(super) struct PageNewsDesk(Arc<watch::Sender<News>>);

impl PageNewsDesk {
    /// Reads the host's events until it ends.
    pub(super) fn open(mut events: impl AsyncRead + Unpin + Send + 'static) -> Self {
        let sender = Arc::new(watch::Sender::new(News {
            host: NEXT_HOST.fetch_add(1, Ordering::Relaxed),
            ..News::default()
        }));
        let news = Arc::downgrade(&sender);
        tokio::spawn(async move {
            while let Ok(slot) = events.read_u64().await {
                let Some(news) = news.upgrade() else { return };
                news.send_modify(|news| {
                    if slot == PAGE_DOWNLOADS_NEWS {
                        news.downloads += 1;
                        return;
                    }
                    if let Some(tab) = news.slots.get(&(slot & !PAGE_STATE_NEWS)) {
                        let (all, state) = news.revisions.entry(tab.clone()).or_default();
                        *all += 1;
                        *state += slot >> PAGE_STATE_NEWS.trailing_zeros();
                    }
                });
            }
        });
        Self(sender)
    }

    /// This slot shows that tab from now on.
    pub(super) fn assign(&self, slot: u64, panel: &PanelId, tab: u64) {
        self.0.send_if_modified(|news| {
            let tab = (panel.clone(), tab);
            if news.slots.get(&slot) != Some(&tab) {
                news.slots.insert(slot, tab);
            }
            false
        });
    }

    /// Grows when more of this tab's page changed than its picture.
    pub(super) fn state_revision(&self, panel: &PanelId, tab: u64) -> u64 {
        let news = self.0.borrow();
        news.revisions
            .get(&(panel.clone(), tab))
            .map_or(0, |(_, state)| *state)
    }

    pub(super) fn subscribe(&self) -> PageNews {
        PageNews(self.0.subscribe())
    }
}

/// One window's view of the news of a host.
pub struct PageNews(watch::Receiver<News>);

impl PageNews {
    /// Grows with each change of this tab's page.
    pub fn revision(&self, panel: &PanelId, tab: u64) -> u64 {
        let news = self.0.borrow();
        news.revisions
            .get(&(panel.clone(), tab))
            .map_or(0, |(all, _)| *all)
    }

    /// Which host process this is, and the changes of its downloads.
    pub fn downloads(&self) -> (u64, u64) {
        let news = self.0.borrow();
        (news.host, news.downloads)
    }

    /// Waits for a change of any page; `false` once the host is gone.
    pub async fn changed(&mut self) -> bool {
        self.0.changed().await.is_ok()
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_page_with_news_is_named_by_its_tab_until_the_host_is_gone() {
    use tokio::io::AsyncWriteExt;
    let (mut host, events) = tokio::io::duplex(64);
    let desk = PageNewsDesk::open(events);
    let (one, other): (PanelId, PanelId) =
        ["one", "other"].map(|id| PanelId::new(id).unwrap()).into();
    desk.assign(7, &one, 1);
    let mut news = desk.subscribe();
    host.write_u64(9).await.unwrap();
    host.write_u64(7).await.unwrap();
    while news.revision(&one, 1) == 0 {
        assert!(news.changed().await);
    }
    assert_eq!((news.revision(&one, 1), news.revision(&other, 1)), (1, 0));
    // Only a picture so far. Its load or title is news of its own.
    assert_eq!(desk.state_revision(&one, 1), 0);
    host.write_u64(7 | PAGE_STATE_NEWS).await.unwrap();
    while news.revision(&one, 1) == 1 {
        assert!(news.changed().await);
    }
    assert_eq!(desk.state_revision(&one, 1), 1);
    host.write_u64(PAGE_DOWNLOADS_NEWS).await.unwrap();
    while news.downloads().1 == 0 {
        assert!(news.changed().await);
    }
    assert_eq!(news.revision(&one, 1), 2);
    // Another tab gets the slot.
    desk.assign(7, &other, 2);
    host.write_u64(7).await.unwrap();
    while news.revision(&other, 2) == 0 {
        assert!(news.changed().await);
    }
    assert_eq!(news.revision(&one, 1), 2);
    drop(desk);
    while news.changed().await {}
}
