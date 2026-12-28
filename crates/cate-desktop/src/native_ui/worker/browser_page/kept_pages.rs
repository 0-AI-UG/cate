//! The pages of a workspace the window keeps but does not show. None is laid
//! out; one an operation asks for is loaded headless and driven.

use super::{BrowserPages, BrowserUpdate, Event};
use cate_desktop::{
    BrowserPageHosts, DesktopWorkspaceConnection, PagesFuture, UnshownPages, UnshownWorkspacePages,
};
use std::collections::BTreeSet;
use tokio::sync::mpsc;

pub(in crate::native_ui::worker) struct KeptPages(pub BrowserPageHosts);

impl UnshownPages for KeptPages {
    fn open(&self) -> Box<dyn UnshownWorkspacePages> {
        // Nothing is drawn: what a page would tell its window is dropped.
        let (updates, _) = mpsc::channel(1);
        Box::new(Kept {
            hosts: self.0.clone(),
            pages: BrowserPages::default(),
            event: None,
            updates,
            attached: false,
        })
    }
}

struct Kept {
    hosts: BrowserPageHosts,
    pages: BrowserPages,
    event: Option<Event>,
    updates: mpsc::Sender<BrowserUpdate>,
    attached: bool,
}

impl UnshownWorkspacePages for Kept {
    fn reconcile<'a>(
        &'a mut self,
        connection: &'a mut DesktopWorkspaceConnection,
    ) -> PagesFuture<'a> {
        Box::pin(async move {
            if let Some(event) = self.event.take() {
                self.pages
                    .service(event, connection, Some(&self.updates), &[], None)
                    .await;
            }
            self.pages
                .reconcile(
                    &self.hosts,
                    connection,
                    &[],
                    &BTreeSet::new(),
                    None,
                    Some(&self.updates),
                    true,
                    None,
                )
                .await;
            // The host now runs for this workspace too.
            if !self.attached && self.pages.host.is_some() {
                self.attached = self.hosts.attach(connection).is_ok();
            }
        })
    }

    fn wait(&mut self) -> PagesFuture<'_> {
        Box::pin(async move {
            if self.event.is_none() {
                self.event = Some(self.pages.wait().await);
            }
        })
    }

    fn close<'a>(&'a mut self, connection: &'a DesktopWorkspaceConnection) -> PagesFuture<'a> {
        let closing = std::mem::take(&mut self.attached).then(|| self.hosts.close(connection));
        Box::pin(async move {
            if let Some(closing) = closing
                && let Err(error) = closing.await
            {
                eprintln!("cate-desktop: closing a browser host: {error}");
            }
        })
    }
}
