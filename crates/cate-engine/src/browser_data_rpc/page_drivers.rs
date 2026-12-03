use super::{BrowserDataService, rpc_error};
use cate_model::{BrowserTab, BrowserTabOperation, Operation, PanelId};
use cate_protocol::{
    DocumentAck, DocumentCommandError, DocumentMutation, RpcError, RpcErrorCode,
    browser_data_rpc::{BrowserPageTarget, PageDriverLease, PageTitleReport},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};
use tokio::sync::{Mutex, OwnedMutexGuard};

const MAX_PAGE_DRIVERS: usize = 128;

#[derive(Default)]
pub(super) struct PageDrivers {
    next: u64,
    pages: BTreeMap<(PanelId, u64), Driver>,
}

struct Driver {
    owner: Weak<()>,
    lease: PageDriverLease,
}

pub(crate) struct LeasedPageTitle {
    report: PageTitleReport,
    owner: Weak<()>,
    _drivers: OwnedMutexGuard<PageDrivers>,
}

impl LeasedPageTitle {
    pub(crate) fn current(&self) -> Option<(&PageTitleReport, Arc<()>)> {
        Some((&self.report, self.owner.upgrade()?))
    }
}

#[derive(Clone)]
pub(crate) struct PageTitleAccess {
    drivers: Arc<Mutex<PageDrivers>>,
    owner: Weak<()>,
}

impl PageTitleAccess {
    pub(crate) async fn apply(
        &self,
        document: &crate::DocumentHandle,
        mutation: DocumentMutation,
    ) -> Result<DocumentAck, DocumentCommandError> {
        let [
            Operation::EditBrowser {
                id,
                operation:
                    BrowserTabOperation::SetTitle {
                        tab,
                        expected_navigation,
                        lease: Some(lease),
                        ..
                    },
            },
        ] = mutation.batch.operations.as_slice()
        else {
            return document.apply(mutation).await;
        };
        if lease.epoch != mutation.epoch || lease.sequence != mutation.base_sequence {
            return document.apply(mutation).await;
        }
        let Some(_owner) = self.owner.upgrade() else {
            return document.apply(mutation).await;
        };
        let drivers = self.drivers.lock().await;
        let authorized = drivers
            .pages
            .get(&(id.clone(), *tab))
            .is_some_and(|driver| {
                driver.owner.ptr_eq(&self.owner)
                    && driver.lease.generation == lease.generation
                    && driver.lease.target.epoch == mutation.epoch
                    && driver.lease.target.sequence == mutation.base_sequence
                    && driver.lease.target.navigation == *expected_navigation
            });
        // Hold ownership through the document owner's revision check and apply.
        document.apply_with_page_title(mutation, authorized).await
    }
}

impl BrowserDataService {
    pub(crate) fn title_access(&self) -> Option<PageTitleAccess> {
        Some(PageTitleAccess {
            drivers: self.data.drivers.clone(),
            owner: Arc::downgrade(self.driver_owner.as_ref()?),
        })
    }

    pub(super) async fn claim_page(
        &self,
        target: BrowserPageTarget,
    ) -> Result<PageDriverLease, RpcError> {
        let owner = self.page_driver_owner()?;
        let mut drivers = self.data.drivers.lock().await;
        self.current_page(&target).await?;
        drivers.pages.retain(|_, driver| {
            driver.owner.strong_count() != 0
                && driver.lease.target.epoch == target.epoch
                && driver.lease.target.sequence == target.sequence
        });
        let key = (target.panel.clone(), target.tab);
        if let Some(driver) = drivers.pages.get(&key) {
            if driver.owner.ptr_eq(&owner) {
                return Ok(driver.lease.clone());
            }
            return Err(rpc_error(
                RpcErrorCode::Conflict,
                "browser page already has a driver",
            ));
        }
        if drivers.pages.len() >= MAX_PAGE_DRIVERS {
            return Err(driver_capacity());
        }
        drivers.next = drivers.next.checked_add(1).ok_or_else(driver_capacity)?;
        let lease = PageDriverLease {
            target,
            generation: drivers.next,
        };
        drivers.pages.insert(
            key,
            Driver {
                owner,
                lease: lease.clone(),
            },
        );
        Ok(lease)
    }

    pub(super) async fn release_page(&self, lease: &PageDriverLease) -> Result<(), RpcError> {
        let owner = self.page_driver_owner()?;
        let mut drivers = self.data.drivers.lock().await;
        let key = (lease.target.panel.clone(), lease.target.tab);
        if drivers
            .pages
            .get(&key)
            .is_some_and(|driver| driver.owner.ptr_eq(&owner) && driver.lease == *lease)
        {
            drivers.pages.remove(&key);
        }
        Ok(())
    }

    pub(super) async fn driven_page(
        &self,
        lease: &PageDriverLease,
    ) -> Result<BrowserTab, RpcError> {
        let owner = self.page_driver_owner()?;
        let drivers = self.data.drivers.lock().await;
        require_lease(&drivers, &owner, lease)?;
        self.current_page(&lease.target).await
    }

    pub(super) async fn report_page_title(&self, report: PageTitleReport) -> Result<(), RpcError> {
        if !report.valid() {
            return Err(rpc_error(
                RpcErrorCode::InvalidRequest,
                "invalid browser page title",
            ));
        }
        let owner = self.page_driver_owner()?;
        let drivers = self.data.drivers.clone().lock_owned().await;
        require_lease(&drivers, &owner, &report.lease)?;
        // The actor keeps ownership fenced even if the RPC is canceled while queued.
        self.data
            .document
            .publish_browser_title(LeasedPageTitle {
                report,
                owner,
                _drivers: drivers,
            })
            .await
            .map_err(|error| match error {
                DocumentCommandError::StaleEpoch | DocumentCommandError::StaleBase { .. } => {
                    rpc_error(RpcErrorCode::Conflict, "browser page target is stale")
                }
                DocumentCommandError::LimitExceeded => rpc_error(
                    RpcErrorCode::ResourceExhausted,
                    "browser page title capacity reached",
                ),
                DocumentCommandError::Stopped => {
                    rpc_error(RpcErrorCode::Gone, "workspace document unavailable")
                }
                _ => rpc_error(
                    RpcErrorCode::Internal,
                    "workspace could not record browser title",
                ),
            })
    }

    fn page_driver_owner(&self) -> Result<Weak<()>, RpcError> {
        self.driver_owner
            .as_ref()
            .map(Arc::downgrade)
            .ok_or_else(|| {
                rpc_error(
                    RpcErrorCode::Unauthorized,
                    "client does not declare browser page driving",
                )
            })
    }

    async fn current_page(&self, target: &BrowserPageTarget) -> Result<BrowserTab, RpcError> {
        let snapshot = self
            .data
            .document
            .snapshot()
            .await
            .map_err(|_| rpc_error(RpcErrorCode::Gone, "workspace document unavailable"))?;
        target
            .tab_at(&snapshot)
            .ok_or_else(|| rpc_error(RpcErrorCode::Conflict, "browser page target is stale"))
    }
}

fn require_lease(
    drivers: &PageDrivers,
    owner: &Weak<()>,
    lease: &PageDriverLease,
) -> Result<(), RpcError> {
    let key = (lease.target.panel.clone(), lease.target.tab);
    if drivers
        .pages
        .get(&key)
        .is_some_and(|driver| driver.owner.ptr_eq(owner) && driver.lease == *lease)
    {
        Ok(())
    } else {
        Err(rpc_error(
            RpcErrorCode::Unauthorized,
            "browser page lease unavailable to this connection",
        ))
    }
}

fn driver_capacity() -> RpcError {
    rpc_error(
        RpcErrorCode::ResourceExhausted,
        "browser page driver capacity reached",
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{DocumentGuard, DocumentTask, EngineConfig, browser_data_rpc::BrowserData};
    use cate_client::DocumentProjection;
    use cate_model::{
        Batch, Change, ClientId, DockId, DocumentError, Panel, PanelKind, PlacementTarget, WindowId,
    };
    use cate_protocol::{DocumentEvent, OperationKey};
    use cate_test_support::TestRun;
    use std::{fs, path::Path};

    #[tokio::test(start_paused = true)]
    async fn a_lost_nondurable_page_title_leaves_the_user_edit_replayable() {
        struct Guard;
        impl DocumentGuard for Guard {
            fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
                Ok(())
            }
        }

        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &run.root().join("d")).unwrap();
        let start = || async {
            config
                .acquire_local_endpoint()
                .unwrap()
                .start_document(Arc::new(Guard))
                .await
                .unwrap()
        };
        let DocumentTask {
            endpoint,
            handle,
            task,
            ..
        } = start().await;
        let client = ClientId::new("title-recovery-fixture").unwrap();
        let panel = PanelId::new("browser").unwrap();
        let create = DocumentMutation {
            epoch: endpoint.epoch().clone(),
            base_sequence: 0,
            key: OperationKey {
                client: client.clone(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        };
        let created = handle.apply(create).await.unwrap().sequence;
        assert_eq!(handle.flush().await.unwrap(), created);
        let mut subscription = handle.subscribe().await.unwrap();
        let mut projection =
            DocumentProjection::new(client.clone(), (*subscription.snapshot).clone()).unwrap();
        let data = BrowserData::new(endpoint.clone(), handle.clone());
        let mut driver = data.service(None, None);
        driver.driver_owner = Some(Arc::new(()));
        let target = BrowserPageTarget::capture(&subscription.snapshot, &panel, 1).unwrap();
        let lease = driver.claim_page(target).await.unwrap();
        driver
            .report_page_title(PageTitleReport {
                lease,
                title: Some("Temporary page title".into()),
            })
            .await
            .unwrap();
        let event = subscription.events.recv().await.unwrap();
        assert!(matches!(&event, DocumentEvent::Applied { key, .. } if key.client != client));
        projection.apply_event(event).unwrap();
        assert_eq!(projection.confirmed().durable_through, created);
        assert_eq!(projection.confirmed().sequence, created + 1);
        let edit = Batch {
            operations: vec![Operation::SetTitle {
                id: panel.clone(),
                title: "My browser".into(),
            }],
            discard: Default::default(),
        };
        projection.submit(edit.clone()).unwrap();
        let interrupted = projection.next_request().unwrap().unwrap();
        assert_eq!(interrupted.key.counter, 2);

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        drop((driver, data, handle, endpoint));
        let recovered = start().await;
        let snapshot = recovered.handle.snapshot().await.unwrap();
        assert_ne!(snapshot.epoch, interrupted.epoch);
        assert_eq!(snapshot.sequence, created);
        let target = BrowserPageTarget::capture(&snapshot, &panel, 1).unwrap();
        assert_eq!(target.tab_at(&snapshot).unwrap().title, None);
        projection.install_snapshot((*snapshot).clone()).unwrap();
        let replay = projection.next_request().unwrap().unwrap();
        assert_eq!(replay.key, interrupted.key);
        assert_eq!(replay.batch, edit);
        recovered.handle.apply(replay).await.unwrap();
        assert_eq!(
            recovered.handle.snapshot().await.unwrap().document.panels[&panel].title,
            "My browser"
        );
        recovered.handle.shutdown().await.unwrap();
        recovered.task.await.unwrap().unwrap();
    }
}
