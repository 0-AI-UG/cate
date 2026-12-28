//! Page operations from `cate browser back|forward|reload|click|type|press|
//! scroll`. A page-driving client declares the Browser tabs it renders with
//! each `browserData.nextPageOperation` poll; the latest declaration of a tab
//! holds its operation lease. The runtime hands an operation to that client
//! and waits for `browserData.reportPageOperation`. Nothing is queued for a
//! tab without a driver, and an operation never moves to another client.
use super::rpc_error;
use crate::{browser_passwords::PasswordStore, caller_rpc::TabsSeen};
use cate_protocol::{
    RpcError, RpcErrorCode,
    browser_data_rpc::{
        DrivenPage, DrivenPages, PAGE_OPERATION_POLL_MS, PageAction, PageOperation,
        PageOperationOutcome, PageOperationReport, PageOperationResult, PageResultReport,
    },
    external_api::BrowserDriveRefusal as Refusal,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, oneshot};
use zeroize::Zeroizing;

/// Operations waiting for a driver report, across all connections.
const MAX_PENDING: usize = 64;
/// How long a caller waits for the driving client's report.
pub(crate) const REPORT_DEADLINE: Duration = Duration::from_secs(10);
/// How long a caller waits for the driver to declare the tab's navigation.
const DECLARED_WAIT: Duration = Duration::from_secs(2);
const DECLARED_POLL: Duration = Duration::from_millis(50);
/// After a driver let a delivered operation time out, a new operation it does
/// not take within this window fails at once instead of waiting a full report
/// deadline, as the legacy one-second refusal did.
const STALLED_DELIVERY_DEADLINE: Duration = Duration::from_millis(500);

const MAX_REMEMBERED: usize = 32;

/// The ways a password may show in a page's text: as it is, inside JSON, and
/// in an address or a form's body.
fn written_forms(password: &str) -> [Zeroizing<String>; 4] {
    let json = serde_json::to_string(password).unwrap_or_default();
    let encode = |space: &str| {
        let mut encoded = String::new();
        for byte in password.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.*".contains(&byte) {
                encoded.push(char::from(byte));
            } else if byte == b' ' {
                encoded.push_str(space);
            } else {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
        Zeroizing::new(encoded)
    };
    [
        Zeroizing::new(password.to_owned()),
        Zeroizing::new(json.trim_matches('"').to_owned()),
        encode("+"),
        encode("%20"),
    ]
}

type Reply = oneshot::Sender<Result<PageOperationResult, Refusal>>;

#[derive(Clone, Default)]
pub(crate) struct PageOperationRouter(Arc<Mutex<Router>>);

#[derive(Default)]
struct Router {
    next: u64,
    drivers: Vec<Driver>,
    pending: BTreeMap<u64, Pending>,
    /// Drivers that are not on this computer.
    away: Vec<Weak<()>>,
    /// The saved logins, for `cate browser login` and `signup`.
    passwords: Option<Arc<PasswordStore>>,
    /// Passwords filled into a panel, to keep them out of what is read back.
    filled: Vec<(cate_model::PanelId, Zeroizing<String>)>,
    /// When a client that goes on last stopped showing a panel.
    left: BTreeMap<cate_model::PanelId, Instant>,
    /// What each caller has seen of each Browser's tabs.
    seen: BTreeMap<(cate_model::PanelId, cate_model::PanelId), TabsSeen>,
}

struct Driver {
    owner: Weak<()>,
    pages: Vec<DrivenPage>,
    /// Tabs it loads once an operation asks for them.
    parked: Vec<DrivenPage>,
    wake: Arc<Notify>,
    /// A delivered operation timed out and no report has arrived since.
    stalled: bool,
}

struct Pending {
    owner: Weak<()>,
    operation: PageOperation,
    delivered: bool,
    reply: Reply,
}

impl Router {
    /// Who renders the tab, else who would load it.
    fn driver_of(&self, panel: &cate_model::PanelId, tab: u64) -> Option<(&Driver, &DrivenPage)> {
        let find = |pages: fn(&Driver) -> &[DrivenPage]| {
            self.drivers.iter().find_map(|driver| {
                let page = pages(driver)
                    .iter()
                    .find(|page| &page.panel == panel && page.tab == tab)?;
                Some((driver, page))
            })
        };
        find(|driver| &driver.pages).or_else(|| find(|driver| &driver.parked))
    }

    /// Fail every pending operation of `owner` that `keep` rejects: stale when
    /// `owner` renders another navigation of the tab, a moved lease when
    /// another connection now declares it, otherwise no renderer.
    fn settle(&mut self, owner: &Weak<()>, keep: impl Fn(&PageOperation) -> bool) {
        let failed: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.owner.ptr_eq(owner) && !keep(&pending.operation))
            .map(|(id, _)| *id)
            .collect();
        for id in failed {
            let pending = self.pending.remove(&id).expect("listed operation");
            let page = &pending.operation.page;
            let refusal = match self.driver_of(&page.panel, page.tab) {
                Some((driver, _)) if driver.owner.ptr_eq(owner) => Refusal::Stale,
                Some(_) => Refusal::LeaseMoved,
                None => Refusal::NoRenderer,
            };
            let _ = pending.reply.send(Err(refusal));
        }
    }

    fn prune(&mut self) {
        let dead: Vec<Weak<()>> = self
            .drivers
            .iter()
            .filter(|driver| driver.owner.strong_count() == 0)
            .map(|driver| driver.owner.clone())
            .collect();
        self.drivers
            .retain(|driver| driver.owner.strong_count() != 0);
        for owner in dead {
            self.settle(&owner, |_| false);
        }
    }
}

impl PageOperationRouter {
    /// Remembers what `caller` saw of the tabs; returns what it saw before.
    pub(crate) fn saw_tabs(
        &self,
        caller: &cate_model::PanelId,
        panel: &cate_model::PanelId,
        now: TabsSeen,
    ) -> Option<TabsSeen> {
        let key = (caller.clone(), panel.clone());
        self.0.lock().ok()?.seen.insert(key, now)
    }

    /// Whether a client that goes on stopped showing `panel` within `within`.
    pub(crate) fn just_left(&self, panel: &cate_model::PanelId, within: Duration) -> bool {
        self.0.lock().is_ok_and(|router| {
            let left = router.left.get(panel);
            left.is_some_and(|left| left.elapsed() < within)
        })
    }

    pub(crate) fn keep_passwords(&self, passwords: Option<Arc<PasswordStore>>) {
        if let Ok(mut router) = self.0.lock() {
            router.passwords = passwords;
        }
    }

    pub(crate) fn passwords(&self) -> Option<Arc<PasswordStore>> {
        self.0.lock().ok()?.passwords.clone()
    }

    /// `owner` drives from another computer: it gets no password.
    pub(crate) fn drives_from_away(&self, owner: &Arc<()>) {
        if let Ok(mut router) = self.0.lock() {
            router.away.retain(|away| away.strong_count() > 0);
            router.away.push(Arc::downgrade(owner));
        }
    }

    /// Whether the client that renders `page` is on this computer.
    pub(crate) fn driven_here(&self, page: &DrivenPage) -> bool {
        self.0.lock().is_ok_and(|router| {
            router
                .driver_of(&page.panel, page.tab)
                .is_some_and(|(driver, _)| {
                    !router.away.iter().any(|away| away.ptr_eq(&driver.owner))
                })
        })
    }

    /// Remembers a password that went into a page of `panel`.
    pub(crate) fn filled(&self, panel: &cate_model::PanelId, password: &str) {
        if let Ok(mut router) = self.0.lock() {
            if router.filled.len() >= MAX_REMEMBERED {
                router.filled.remove(0);
            }
            router
                .filled
                .push((panel.clone(), Zeroizing::new(password.to_owned())));
        }
    }

    /// `text` without any password that went into a page of `panel`.
    pub(crate) fn without_passwords(
        &self,
        panel: &cate_model::PanelId,
        mut text: String,
    ) -> String {
        if let Ok(router) = self.0.lock() {
            for (_, password) in router.filled.iter().filter(|(of, _)| of == panel) {
                for form in written_forms(password) {
                    if text.contains(form.as_str()) {
                        text = text.replace(form.as_str(), "••••");
                    }
                }
            }
        }
        text
    }

    /// Route `action` to the connection that renders `page` and wait for its
    /// report. `page` is the tab and navigation the caller resolved.
    pub(crate) async fn dispatch(
        &self,
        page: DrivenPage,
        action: PageAction,
    ) -> Result<PageOperationResult, Refusal> {
        // A navigation the driver has not declared yet is on its way to it.
        let declared_by = tokio::time::Instant::now() + DECLARED_WAIT;
        while tokio::time::Instant::now() < declared_by
            && self.0.lock().is_ok_and(|router| {
                router
                    .driver_of(&page.panel, page.tab)
                    .is_some_and(|(_, declared)| declared.navigation < page.navigation)
            })
        {
            tokio::time::sleep(DECLARED_POLL).await;
        }
        let receiver = {
            let mut router = self.0.lock().map_err(|_| Refusal::NoDriver)?;
            router.prune();
            let Some((driver, declared)) = router.driver_of(&page.panel, page.tab) else {
                return Err(Refusal::NoDriver);
            };
            if declared.navigation != page.navigation {
                return Err(Refusal::Stale);
            }
            if router.pending.len() >= MAX_PENDING {
                return Err(Refusal::Refused);
            }
            let owner = driver.owner.clone();
            let wake = driver.wake.clone();
            let stalled = driver.stalled;
            let id = router.next.checked_add(1).ok_or(Refusal::Refused)?;
            router.next = id;
            let (reply, receiver) = oneshot::channel();
            router.pending.insert(
                id,
                Pending {
                    owner,
                    operation: PageOperation { id, page, action },
                    delivered: false,
                    reply,
                },
            );
            wake.notify_one();
            (id, receiver, stalled)
        };
        let (id, mut receiver, stalled) = receiver;
        // A caller that stops waiting withdraws its operation, so an abandoned
        // action never reaches the renderer ahead of a live successor.
        let _withdraw = Withdraw(self, id);
        let deadline = tokio::time::Instant::now() + REPORT_DEADLINE;
        let result = match stalled {
            true => match tokio::time::timeout(STALLED_DELIVERY_DEADLINE, &mut receiver).await {
                Ok(reply) => Some(reply),
                Err(_) if !self.delivered(id) => None,
                Err(_) => tokio::time::timeout_at(deadline, receiver).await.ok(),
            },
            false => tokio::time::timeout_at(deadline, receiver).await.ok(),
        };
        if let Ok(mut router) = self.0.lock()
            && let Some(pending) = router.pending.remove(&id)
            && pending.delivered
            && result.is_none()
            && let Some(driver) = router
                .drivers
                .iter_mut()
                .find(|driver| driver.owner.ptr_eq(&pending.owner))
        {
            driver.stalled = true;
        }
        match result {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err(Refusal::NoDriver),
            None => Err(Refusal::Timeout),
        }
    }

    fn withdraw(&self, id: u64) {
        if let Ok(mut router) = self.0.lock() {
            router.pending.remove(&id);
        }
    }

    fn delivered(&self, id: u64) -> bool {
        self.0.lock().is_ok_and(|router| {
            router
                .pending
                .get(&id)
                .is_some_and(|pending| pending.delivered)
        })
    }

    /// Record `owner`'s declaration and wait for an operation for one of its
    /// pages, or `None` when the poll window ends.
    pub(crate) async fn next(
        &self,
        owner: &Arc<()>,
        declared: DrivenPages,
    ) -> Result<Option<PageOperation>, RpcError> {
        if !declared.valid() {
            return Err(rpc_error(
                RpcErrorCode::InvalidRequest,
                "invalid driven browser pages",
            ));
        }
        let weak = Arc::downgrade(owner);
        let wake = {
            let mut router = self.lock()?;
            router.prune();
            // The newest declaration of a tab takes its operation lease.
            for driver in &mut router.drivers {
                if !driver.owner.ptr_eq(&weak) {
                    driver.pages.retain(|page| {
                        !declared
                            .pages
                            .iter()
                            .any(|new| new.panel == page.panel && new.tab == page.tab)
                    });
                }
            }
            let before = router.drivers.iter().find(|d| d.owner.ptr_eq(&weak));
            let now = Instant::now();
            let left: Vec<_> = before
                .into_iter()
                .flat_map(|driver| &driver.pages)
                .filter(|page| {
                    !(declared.pages.iter().chain(&declared.parked))
                        .any(|new| new.panel == page.panel)
                })
                .map(|page| (page.panel.clone(), now))
                .collect();
            router.left.extend(left);
            let wake = match router.drivers.iter_mut().find(|d| d.owner.ptr_eq(&weak)) {
                Some(driver) => {
                    driver.pages = declared.pages;
                    driver.parked = declared.parked;
                    driver.wake.clone()
                }
                None => {
                    let wake = Arc::new(Notify::new());
                    router.drivers.push(Driver {
                        owner: weak.clone(),
                        pages: declared.pages,
                        parked: declared.parked,
                        wake: wake.clone(),
                        stalled: false,
                    });
                    wake
                }
            };
            let others: Vec<Weak<()>> = router
                .drivers
                .iter()
                .map(|driver| driver.owner.clone())
                .collect();
            for other in others {
                let pages = router
                    .drivers
                    .iter()
                    .find(|driver| driver.owner.ptr_eq(&other))
                    .map(|driver| [&driver.pages[..], &driver.parked[..]].concat())
                    .unwrap_or_default();
                router.settle(&other, |operation| pages.contains(&operation.page));
            }
            wake
        };
        let deadline = tokio::time::Instant::now() + Duration::from_millis(PAGE_OPERATION_POLL_MS);
        loop {
            let notified = wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut router = self.lock()?;
                if let Some(pending) = router
                    .pending
                    .values_mut()
                    .find(|pending| pending.owner.ptr_eq(&weak) && !pending.delivered)
                {
                    pending.delivered = true;
                    return Ok(Some(pending.operation.clone()));
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return Ok(None);
            }
        }
    }

    pub(crate) fn report(
        &self,
        owner: &Arc<()>,
        report: PageOperationReport,
    ) -> Result<(), RpcError> {
        let outcome = match report.outcome {
            PageOperationOutcome::Done => Ok(PageOperationResult::Done { result: None }),
            PageOperationOutcome::Stale => Err(Refusal::Stale),
            PageOperationOutcome::NoRenderer => Err(Refusal::NoRenderer),
            PageOperationOutcome::Refused => Err(Refusal::Refused),
        };
        self.settle_report(owner, report.id, outcome)
    }

    /// A reading or explainable operation's result.
    pub(crate) fn report_result(
        &self,
        owner: &Arc<()>,
        report: PageResultReport,
    ) -> Result<(), RpcError> {
        if !report.result.valid() {
            return Err(rpc_error(
                RpcErrorCode::InvalidRequest,
                "invalid browser page result",
            ));
        }
        self.settle_report(owner, report.id, Ok(report.result))
    }

    fn settle_report(
        &self,
        owner: &Arc<()>,
        id: u64,
        outcome: Result<PageOperationResult, Refusal>,
    ) -> Result<(), RpcError> {
        let weak = Arc::downgrade(owner);
        let mut router = self.lock()?;
        if !router
            .pending
            .get(&id)
            .is_some_and(|pending| pending.owner.ptr_eq(&weak) && pending.delivered)
        {
            return Err(rpc_error(
                RpcErrorCode::Unauthorized,
                "browser page operation unavailable to this connection",
            ));
        }
        let pending = router.pending.remove(&id).expect("checked operation");
        if let Some(driver) = router
            .drivers
            .iter_mut()
            .find(|driver| driver.owner.ptr_eq(&weak))
        {
            driver.stalled = false;
        }
        let page = &pending.operation.page;
        let result = match router.driver_of(&page.panel, page.tab) {
            Some((driver, _)) if !driver.owner.ptr_eq(&weak) => Err(Refusal::LeaseMoved),
            Some((_, declared)) if declared.navigation != page.navigation => Err(Refusal::Stale),
            _ => outcome,
        };
        let _ = pending.reply.send(result);
        Ok(())
    }

    /// A page-driving connection ended.
    pub(crate) fn retire(&self, owner: &Arc<()>) {
        let weak = Arc::downgrade(owner);
        if let Ok(mut router) = self.0.lock() {
            router.drivers.retain(|driver| !driver.owner.ptr_eq(&weak));
            router.settle(&weak, |_| false);
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Router>, RpcError> {
        self.0
            .lock()
            .map_err(|_| rpc_error(RpcErrorCode::Internal, "browser page operations failed"))
    }
}

struct Withdraw<'a>(&'a PageOperationRouter, u64);

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        self.0.withdraw(self.1);
    }
}

#[cfg(test)]
mod phase2_browser_service_durability;

#[cfg(test)]
mod phase2_browser_service_preemption;

#[cfg(test)]
mod phase2_desktop_panels_page_wait;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::PanelId;

    fn page(navigation: u64) -> DrivenPage {
        DrivenPage {
            panel: PanelId::new("browser").unwrap(),
            tab: 1,
            navigation,
        }
    }

    fn pages(navigation: u64) -> DrivenPages {
        DrivenPages {
            pages: vec![page(navigation)],
            parked: Vec::new(),
        }
    }

    async fn declare(router: &PageOperationRouter, owner: &Arc<()>, declared: DrivenPages) {
        // A short poll records the declaration; nothing is pending yet.
        let poll = router.next(owner, declared);
        tokio::pin!(poll);
        assert!(
            tokio::time::timeout(Duration::from_millis(1), &mut poll)
                .await
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_operation_reaches_the_declaring_connection_and_returns_its_report() {
        let router = PageOperationRouter::default();
        assert_eq!(
            router.dispatch(page(2), PageAction::Reload).await,
            Err(Refusal::NoDriver)
        );
        let driver = Arc::new(());
        declare(&router, &driver, pages(2)).await;
        assert_eq!(
            router.dispatch(page(1), PageAction::Reload).await,
            Err(Refusal::Stale)
        );
        let caller = tokio::spawn({
            let router = router.clone();
            async move { router.dispatch(page(2), PageAction::Back).await }
        });
        let operation = router.next(&driver, pages(2)).await.unwrap().unwrap();
        assert_eq!(operation.action, PageAction::Back);
        let stranger = Arc::new(());
        assert!(
            router
                .report(
                    &stranger,
                    PageOperationReport {
                        id: operation.id,
                        outcome: PageOperationOutcome::Done,
                    },
                )
                .is_err()
        );
        router
            .report(
                &driver,
                PageOperationReport {
                    id: operation.id,
                    outcome: PageOperationOutcome::Done,
                },
            )
            .unwrap();
        assert_eq!(
            caller.await.unwrap(),
            Ok(PageOperationResult::Done { result: None })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_reading_operation_returns_the_drivers_result_or_explanation() {
        use cate_protocol::browser_data_rpc::{PageResult, PageResultReport};
        let router = PageOperationRouter::default();
        let driver = Arc::new(());
        declare(&router, &driver, pages(2)).await;
        for result in [
            PageOperationResult::Done {
                result: Some(PageResult::Text {
                    text: "- button \"Save\" [id=3]".into(),
                }),
            },
            PageOperationResult::Failed {
                message: "no element matches".into(),
            },
        ] {
            let caller = tokio::spawn({
                let router = router.clone();
                async move {
                    router
                        .dispatch(
                            page(2),
                            PageAction::Snapshot {
                                element: None,
                                baseline: None,
                            },
                        )
                        .await
                }
            });
            let operation = router.next(&driver, pages(2)).await.unwrap().unwrap();
            // An invalid result is refused and leaves the operation pending.
            assert!(
                router
                    .report_result(
                        &driver,
                        PageResultReport {
                            id: operation.id,
                            result: PageOperationResult::Failed {
                                message: String::new(),
                            },
                        },
                    )
                    .is_err()
            );
            router
                .report_result(
                    &driver,
                    PageResultReport {
                        id: operation.id,
                        result: result.clone(),
                    },
                )
                .unwrap();
            assert_eq!(caller.await.unwrap(), Ok(result));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_newer_declaration_moves_the_lease_and_fails_the_old_drivers_operation() {
        let router = PageOperationRouter::default();
        let first = Arc::new(());
        declare(&router, &first, pages(2)).await;
        let caller = tokio::spawn({
            let router = router.clone();
            async move { router.dispatch(page(2), PageAction::Reload).await }
        });
        let operation = router.next(&first, pages(2)).await.unwrap().unwrap();
        let second = Arc::new(());
        declare(&router, &second, pages(2)).await;
        assert_eq!(caller.await.unwrap(), Err(Refusal::LeaseMoved));
        assert!(
            router
                .report(
                    &first,
                    PageOperationReport {
                        id: operation.id,
                        outcome: PageOperationOutcome::Done,
                    },
                )
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_or_silent_driver_fails_the_caller() {
        let router = PageOperationRouter::default();
        let driver = Arc::new(());
        declare(&router, &driver, pages(2)).await;
        let caller = tokio::spawn({
            let router = router.clone();
            async move { router.dispatch(page(2), PageAction::Reload).await }
        });
        tokio::task::yield_now().await;
        router.retire(&driver);
        assert_eq!(caller.await.unwrap(), Err(Refusal::NoRenderer));

        let silent = Arc::new(());
        declare(&router, &silent, pages(2)).await;
        let caller = tokio::spawn({
            let router = router.clone();
            async move { router.dispatch(page(2), PageAction::Reload).await }
        });
        router.next(&silent, pages(2)).await.unwrap().unwrap();
        assert_eq!(caller.await.unwrap(), Err(Refusal::Timeout));
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_the_driver_stops_rendering_fails_with_no_renderer() {
        let router = PageOperationRouter::default();
        let driver = Arc::new(());
        declare(&router, &driver, pages(2)).await;
        let caller = tokio::spawn({
            let router = router.clone();
            async move { router.dispatch(page(2), PageAction::Reload).await }
        });
        tokio::task::yield_now().await;
        declare(&router, &driver, DrivenPages::default()).await;
        assert_eq!(caller.await.unwrap(), Err(Refusal::NoRenderer));
    }
}
