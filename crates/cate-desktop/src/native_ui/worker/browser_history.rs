use super::browser_page::{BrowserCanvasDemand, NavigationFocus};
use crate::native_ui::browser_tabs::web_url;
use cate_client::{
    BrowserDataFailure, DocumentConnectionId, LocalEditId, PageDriverCommand, PageDriverResult,
};
use cate_desktop::LocalReconnectSession;
use cate_model::{EpochId, PanelId};
use cate_protocol::{
    RpcErrorCode,
    browser_data_rpc::{BrowserPageTarget, PageDriverLease, PageTitleReport},
    browser_history_rpc::DrivenVisit,
};

type DocumentOwner = (DocumentConnectionId, EpochId);
type DriverResult = Result<PageDriverResult, BrowserDataFailure>;

pub(super) struct HistoryNavigation {
    pub owner: DocumentOwner,
    pub attachment: u64,
    pub panel: PanelId,
    pub tab: u64,
    pub previous_navigation: u64,
    pub url: String,
    pub edit: LocalEditId,
}

#[derive(Default)]
pub(super) struct BrowserHistory {
    pending: Option<PendingVisit>,
    last_reload: u64,
    title: Option<ObservedTitle>,
    attempted_title: Option<TitleReport>,
    command: Command,
}

#[derive(PartialEq, Eq)]
struct ObservedTitle {
    owner: DocumentOwner,
    demand: BrowserCanvasDemand,
    url: String,
    value: String,
}

#[derive(Clone, PartialEq, Eq)]
struct TitleReport {
    owner: DocumentOwner,
    demand: BrowserCanvasDemand,
    target: BrowserPageTarget,
    value: String,
}

impl ObservedTitle {
    fn is_viewed(&self, focus: Option<&NavigationFocus>) -> bool {
        focus.is_some_and(|focus| {
            focus.attachment == self.demand.attachment && focus.viewed.contains(&self.demand.panel)
        })
    }

    fn report(
        &self,
        client: &LocalReconnectSession,
        focus: Option<&NavigationFocus>,
    ) -> Option<TitleReport> {
        if !self.is_viewed(focus) {
            return None;
        }
        let projection = client.session().core().projection()?;
        if projection.needs_snapshot() || projection.pending().next().is_some() {
            return None;
        }
        let snapshot = projection.confirmed();
        let target = BrowserPageTarget::capture(snapshot, &self.demand.panel, self.demand.tab)?;
        let tab = target.tab_at(snapshot)?;
        if tab.url != self.url
            || tab.navigation != self.demand.navigation
            || tab.title.as_deref() == title_value(&self.value)
        {
            return None;
        }
        Some(TitleReport {
            owner: self.owner.clone(),
            demand: self.demand.clone(),
            target,
            value: self.value.clone(),
        })
    }
}

fn title_value(title: &str) -> Option<&str> {
    (!title.is_empty()).then_some(title)
}

struct PendingVisit {
    id: VisitId,
    owner: DocumentOwner,
    attachment: u64,
    panel: PanelId,
    tab: u64,
    url: String,
    previous_navigation: u64,
    next_navigation: u64,
    accepted: bool,
    loaded: Option<BrowserCanvasDemand>,
    reclaimed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitId {
    Navigation(LocalEditId),
    Reload(u64),
}

#[derive(Default)]
enum Command {
    #[default]
    Idle,
    Claiming {
        owner: DocumentOwner,
        visit: VisitId,
        target: BrowserPageTarget,
    },
    Applying {
        owner: DocumentOwner,
        lease: PageDriverLease,
    },
    ClaimingTitle(TitleReport),
    Release {
        owner: DocumentOwner,
        lease: PageDriverLease,
    },
    Releasing,
}

impl PendingVisit {
    fn matches_demand(&self, demand: &BrowserCanvasDemand) -> bool {
        demand.attachment == self.attachment && demand.panel == self.panel && demand.tab == self.tab
    }

    fn loaded_demand(&self, demand: &BrowserCanvasDemand) -> bool {
        self.matches_demand(demand) && demand.navigation == self.next_navigation
    }

    fn target(
        &mut self,
        client: &LocalReconnectSession,
        current: Option<&BrowserCanvasDemand>,
        focus: Option<&NavigationFocus>,
        owner: Option<&DocumentOwner>,
    ) -> Option<(BrowserPageTarget, bool)> {
        if owner != Some(&self.owner)
            || !focus.is_some_and(|focus| {
                focus.attachment == self.attachment && focus.viewed.contains(&self.panel)
            })
            || current.is_some_and(|demand| {
                !self.matches_demand(demand)
                    || (demand.navigation != self.previous_navigation
                        && demand.navigation != self.next_navigation)
            })
            || (matches!(self.id, VisitId::Reload(_)) && current != self.loaded.as_ref())
        {
            return None;
        }

        let projection = client.session().core().projection()?;
        if let VisitId::Navigation(id) = self.id {
            self.accepted |= projection.exact_edit_accepted(id);
            if !self.accepted
                && projection
                    .pending()
                    .find(|edit| edit.id == id)
                    .is_none_or(|edit| edit.issue.is_some())
            {
                return None;
            }
        }
        let snapshot = projection.confirmed();
        let target = BrowserPageTarget::capture(snapshot, &self.panel, self.tab)?;
        let tab = target.tab_at(snapshot)?;
        if target.navigation == self.next_navigation {
            if tab.url != self.url {
                return None;
            }
        } else if target.navigation != self.previous_navigation {
            return None;
        }
        let ready = self.accepted
            && !projection.needs_snapshot()
            && target.navigation == self.next_navigation
            && current.is_some_and(|demand| self.loaded.as_ref() == Some(demand));
        Some((target, ready))
    }
}

impl BrowserHistory {
    pub(super) fn pending_panel(&self) -> Option<&PanelId> {
        self.pending.as_ref().map(|pending| &pending.panel)
    }

    pub(super) fn title_panel(&self) -> Option<&PanelId> {
        self.title.as_ref().map(|title| &title.demand.panel)
    }

    pub(super) fn title_demand(&self) -> Option<&BrowserCanvasDemand> {
        self.title.as_ref().map(|title| &title.demand)
    }

    pub(super) fn can_report_another_title(&self) -> bool {
        self.pending.is_none() && matches!(self.command, Command::Idle)
    }

    pub fn track(&mut self, navigation: HistoryNavigation) {
        self.pending = navigation
            .previous_navigation
            .checked_add(1)
            .and_then(|next_navigation| {
                web_url(&navigation.url)?;
                Some(PendingVisit {
                    id: VisitId::Navigation(navigation.edit),
                    owner: navigation.owner,
                    attachment: navigation.attachment,
                    panel: navigation.panel,
                    tab: navigation.tab,
                    url: navigation.url,
                    previous_navigation: navigation.previous_navigation,
                    next_navigation,
                    accepted: false,
                    loaded: None,
                    reclaimed: false,
                })
            });
    }

    pub(super) fn track_loaded_reload(
        &mut self,
        owner: DocumentOwner,
        demand: &BrowserCanvasDemand,
        url: &str,
    ) {
        if self.pending.is_some() {
            return;
        }
        let Some(id) = self.last_reload.checked_add(1) else {
            return;
        };
        self.last_reload = id;
        self.pending = Some(PendingVisit {
            id: VisitId::Reload(id),
            owner,
            attachment: demand.attachment,
            panel: demand.panel.clone(),
            tab: demand.tab,
            url: url.to_owned(),
            previous_navigation: demand.navigation,
            next_navigation: demand.navigation,
            accepted: true,
            loaded: Some(demand.clone()),
            reclaimed: false,
        });
    }

    pub fn loaded(
        &mut self,
        client: &LocalReconnectSession,
        demand: &BrowserCanvasDemand,
        url: &str,
        title: Option<String>,
    ) {
        let owner = client.repository_connection();
        if let Some(pending) = &mut self.pending
            && pending.loaded_demand(demand)
            && pending.url == url
            && owner.as_ref() == Some(&pending.owner)
            && (!matches!(pending.id, VisitId::Reload(_))
                || pending.loaded.as_ref() == Some(demand))
        {
            pending.loaded = Some(demand.clone());
        }
        if let Some((value, owner)) = title.zip(owner) {
            let observed = ObservedTitle {
                owner,
                demand: demand.clone(),
                url: url.to_owned(),
                value,
            };
            if self.title.as_ref() != Some(&observed) {
                self.attempted_title = None;
                self.title = Some(observed);
            }
        }
    }

    pub fn retire_title(&mut self) {
        self.title = None;
        self.attempted_title = None;
    }

    pub fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        current: Option<&BrowserCanvasDemand>,
        focus: Option<&NavigationFocus>,
    ) {
        let Some(client) = client else {
            *self = Self::default();
            return;
        };
        let owner = client.repository_connection();
        if self.title.as_ref().is_some_and(|title| {
            owner.as_ref() != Some(&title.owner) || current != Some(&title.demand)
        }) {
            self.retire_title();
        }
        let target = self
            .pending
            .as_mut()
            .and_then(|pending| pending.target(client, current, focus, owner.as_ref()));
        if target.is_none() {
            self.pending = None;
        }
        let current_target = target.as_ref().map(|(target, _)| target);
        let ready = target
            .as_ref()
            .and_then(|(target, ready)| ready.then_some(target));
        let report = self
            .title
            .as_ref()
            .and_then(|title| title.report(client, focus));
        let mut result = client.take_browser_page_driver_result();
        if matches!(self.command, Command::ClaimingTitle(_)) {
            self.advance_title(owner.as_ref(), report.as_ref(), result.take(), |command| {
                client.submit_browser_page_driver_command(command)
            });
        }
        let visit_title = self.title.as_ref().and_then(|title| {
            self.pending.as_ref().filter(|pending| {
                pending.loaded.as_ref() == Some(&title.demand) && pending.url == title.url
            })?;
            Some(title.value.clone())
        });
        self.advance(
            owner.as_ref(),
            current_target,
            ready,
            visit_title,
            result,
            |command| client.submit_browser_page_driver_command(command),
        );
        // A title edit advances the document revision. Give a pending visit the
        // existing revision before requesting a lease for its title.
        if matches!(self.command, Command::Idle)
            && self.pending.is_none()
            && let Some(report) = report
            && self.attempted_title.as_ref() != Some(&report)
            && client
                .submit_browser_page_driver_command(PageDriverCommand::Claim(report.target.clone()))
        {
            self.attempted_title = Some(report.clone());
            self.command = Command::ClaimingTitle(report);
        }
    }

    fn advance_title(
        &mut self,
        owner: Option<&DocumentOwner>,
        current_report: Option<&TitleReport>,
        result: Option<DriverResult>,
        submit: impl FnOnce(PageDriverCommand) -> bool,
    ) {
        self.command = match std::mem::take(&mut self.command) {
            Command::ClaimingTitle(report) => match result {
                Some(Ok(PageDriverResult::Claimed(lease))) => {
                    if self.pending.is_none()
                        && owner == Some(&report.owner)
                        && current_report == Some(&report)
                        && lease.target == report.target
                        && submit(PageDriverCommand::ReportTitle(PageTitleReport {
                            lease: lease.clone(),
                            title: title_value(&report.value).map(str::to_owned),
                        }))
                    {
                        Command::Applying {
                            owner: report.owner,
                            lease,
                        }
                    } else {
                        Command::Release {
                            owner: report.owner,
                            lease,
                        }
                    }
                }
                Some(_) => Command::Idle,
                None => Command::ClaimingTitle(report),
            },
            other => other,
        };
    }

    fn advance(
        &mut self,
        owner: Option<&DocumentOwner>,
        current: Option<&BrowserPageTarget>,
        ready: Option<&BrowserPageTarget>,
        title: Option<String>,
        result: Option<DriverResult>,
        mut submit: impl FnMut(PageDriverCommand) -> bool,
    ) {
        if let Some(result) = result {
            self.command = match std::mem::take(&mut self.command) {
                Command::Claiming {
                    owner: claimant,
                    visit,
                    target,
                } => {
                    let pending = self
                        .pending
                        .as_mut()
                        .filter(|pending| pending.id == visit && pending.owner == claimant);
                    let same_owner = owner == Some(&claimant);
                    match result {
                        Ok(PageDriverResult::Claimed(lease)) => {
                            if pending.is_some()
                                && same_owner
                                && lease.target == target
                                && ready == Some(&target)
                            {
                                // A submitted visit may have an unknown outcome. Consume the
                                // navigation before sending so no frame or retry can replay it.
                                self.pending = None;
                                if submit(PageDriverCommand::RecordVisit(DrivenVisit {
                                    lease: lease.clone(),
                                    title: title.unwrap_or_default(),
                                })) {
                                    self.command = Command::Applying {
                                        owner: claimant,
                                        lease,
                                    };
                                    return;
                                }
                            } else if let Some(pending) = pending
                                && (!same_owner
                                    || current != Some(&target)
                                    || lease.target != target)
                            {
                                if same_owner && !pending.reclaimed {
                                    pending.reclaimed = true;
                                } else {
                                    self.pending = None;
                                }
                            }
                            Command::Release {
                                owner: claimant,
                                lease,
                            }
                        }
                        Err(BrowserDataFailure::Remote(error))
                            if same_owner
                                && error.code == RpcErrorCode::Conflict
                                && current
                                    .is_some_and(|current| current.sequence != target.sequence)
                                && pending.as_ref().is_some_and(|pending| !pending.reclaimed) =>
                        {
                            pending.expect("matched intent").reclaimed = true;
                            Command::Idle
                        }
                        _ => {
                            if pending.is_some() {
                                self.pending = None;
                            }
                            Command::Idle
                        }
                    }
                }
                Command::Applying { owner, lease } => Command::Release { owner, lease },
                Command::Releasing => Command::Idle,
                other => other,
            };
        }
        match &self.command {
            Command::Idle => {
                if let Some((owner, target, pending)) =
                    owner.zip(ready).and_then(|(owner, target)| {
                        self.pending
                            .as_ref()
                            .map(|pending| (owner, target, pending))
                    })
                    && submit(PageDriverCommand::Claim(target.clone()))
                {
                    self.command = Command::Claiming {
                        owner: owner.clone(),
                        visit: pending.id,
                        target: target.clone(),
                    };
                }
            }
            Command::Release {
                owner: claimant,
                lease,
            } => {
                if let Some(owner) = owner {
                    if claimant != owner {
                        self.command = Command::Idle;
                    } else if submit(PageDriverCommand::Release(lease.clone())) {
                        self.command = Command::Releasing;
                    }
                }
            }
            Command::Claiming { .. }
            | Command::Applying { .. }
            | Command::ClaimingTitle(_)
            | Command::Releasing => {}
        }
    }
}

#[cfg(test)]
#[path = "browser_history/mobile_followed_load.rs"]
mod mobile_followed_load;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::DocumentConnection;
    use cate_model::ClientId;

    fn intent() -> (HistoryNavigation, BrowserPageTarget) {
        let epoch = EpochId::new("workspace").unwrap();
        let panel = PanelId::new("browser").unwrap();
        let connection = DocumentConnection::new(ClientId::new("desktop").unwrap())
            .attach()
            .unwrap();
        let navigation = HistoryNavigation {
            owner: (connection, epoch.clone()),
            attachment: 1,
            panel: panel.clone(),
            tab: 2,
            previous_navigation: 3,
            url: "http://localhost/visited".into(),
            edit: serde_json::from_str("1").unwrap(),
        };
        let target = BrowserPageTarget {
            panel,
            tab: 2,
            navigation: 4,
            epoch,
            sequence: 5,
        };
        (navigation, target)
    }

    fn next_command(
        history: &mut BrowserHistory,
        owner: &DocumentOwner,
        ready: Option<&BrowserPageTarget>,
        result: Option<DriverResult>,
    ) -> Option<PageDriverCommand> {
        let mut issued = None;
        history.advance(Some(owner), ready, ready, None, result, |command| {
            assert!(issued.replace(command).is_none());
            true
        });
        issued
    }

    #[test]
    fn an_unknown_visit_is_released_and_never_replayed() {
        let (navigation, target) = intent();
        let owner = navigation.owner.clone();
        let mut history = BrowserHistory::default();
        history.track(navigation);
        let ready = Some(&target);
        let lease = PageDriverLease {
            target: target.clone(),
            generation: 1,
        };
        assert!(next_command(&mut history, &owner, None, None).is_none());
        assert!(
            matches!(next_command(&mut history, &owner, ready, None), Some(PageDriverCommand::Claim(claimed)) if claimed == target)
        );
        assert!(
            matches!(next_command(&mut history, &owner, ready, Some(Ok(PageDriverResult::Claimed(lease.clone())))), Some(PageDriverCommand::RecordVisit(visit)) if visit.lease == lease)
        );
        assert!(
            matches!(next_command(&mut history, &owner, ready, Some(Err(BrowserDataFailure::Unknown))), Some(PageDriverCommand::Release(released)) if released == lease)
        );
        assert!(
            next_command(
                &mut history,
                &owner,
                ready,
                Some(Ok(PageDriverResult::Released))
            )
            .is_none()
        );
        assert!(next_command(&mut history, &owner, ready, None).is_none());
    }

    #[test]
    fn a_loaded_reload_claims_and_records_the_unchanged_navigation_once() {
        let (navigation, target) = intent();
        let owner = navigation.owner;
        let demand = BrowserCanvasDemand {
            panel: target.panel.clone(),
            tab: target.tab,
            navigation: target.navigation,
            attachment: navigation.attachment,
            width: 800,
            height: 600,
            generation: 1,
            scale: 1000,
        };
        let mut history = BrowserHistory::default();
        history.track_loaded_reload(owner.clone(), &demand, &navigation.url);
        let pending = history.pending.as_ref().unwrap();
        assert!(pending.loaded_demand(&demand));
        assert_eq!(pending.previous_navigation, target.navigation);
        assert_eq!(pending.next_navigation, target.navigation);

        assert!(matches!(
            next_command(&mut history, &owner, Some(&target), None),
            Some(PageDriverCommand::Claim(claimed)) if claimed == target
        ));
        let lease = PageDriverLease {
            target: target.clone(),
            generation: 1,
        };
        assert!(matches!(
            next_command(&mut history, &owner, Some(&target), Some(Ok(PageDriverResult::Claimed(lease.clone())))),
            Some(PageDriverCommand::RecordVisit(visit)) if visit.lease == lease
        ));
        assert!(history.pending.is_none());
        assert!(matches!(
            next_command(&mut history, &owner, Some(&target), Some(Err(BrowserDataFailure::Unknown))),
            Some(PageDriverCommand::Release(released)) if released == lease
        ));
        assert!(
            next_command(
                &mut history,
                &owner,
                Some(&target),
                Some(Ok(PageDriverResult::Released)),
            )
            .is_none()
        );
        assert!(next_command(&mut history, &owner, Some(&target), None).is_none());
    }

    #[test]
    fn a_late_claim_is_released_without_consuming_a_new_navigation() {
        let (mut navigation, target) = intent();
        let owner = navigation.owner.clone();
        let mut history = BrowserHistory::default();
        history.track(intent().0);
        assert!(matches!(
            next_command(&mut history, &owner, Some(&target), None),
            Some(PageDriverCommand::Claim(_))
        ));
        navigation.edit = serde_json::from_str("2").unwrap();
        navigation.previous_navigation += 1;
        history.track(navigation);
        let next_target = BrowserPageTarget {
            navigation: 5,
            sequence: 6,
            ..target.clone()
        };
        let lease = PageDriverLease {
            target,
            generation: 1,
        };
        assert!(
            matches!(next_command(&mut history, &owner, Some(&next_target), Some(Ok(PageDriverResult::Claimed(lease.clone())))), Some(PageDriverCommand::Release(released)) if released == lease)
        );
        assert!(
            matches!(next_command(&mut history, &owner, Some(&next_target), Some(Ok(PageDriverResult::Released))), Some(PageDriverCommand::Claim(claimed)) if claimed == next_target)
        );
    }

    #[test]
    fn a_replacement_view_waits_for_its_frame_without_using_the_revision_retry() {
        let (navigation, target) = intent();
        let owner = navigation.owner.clone();
        let mut history = BrowserHistory::default();
        history.track(navigation);
        assert!(matches!(
            next_command(&mut history, &owner, Some(&target), None),
            Some(PageDriverCommand::Claim(_))
        ));
        let lease = PageDriverLease {
            target: target.clone(),
            generation: 1,
        };
        history.advance(
            Some(&owner),
            Some(&target),
            None,
            None,
            Some(Ok(PageDriverResult::Claimed(lease.clone()))),
            |command| {
                assert!(
                    matches!(command, PageDriverCommand::Release(released) if released == lease)
                );
                true
            },
        );
        assert!(!history.pending.as_ref().unwrap().reclaimed);
        assert!(
            next_command(
                &mut history,
                &owner,
                None,
                Some(Ok(PageDriverResult::Released))
            )
            .is_none()
        );
        assert!(
            matches!(next_command(&mut history, &owner, Some(&target), None), Some(PageDriverCommand::Claim(claimed)) if claimed == target)
        );
    }

    #[test]
    fn an_admitted_visit_carries_its_observed_title() {
        let (navigation, target) = intent();
        let owner = navigation.owner.clone();
        let mut history = BrowserHistory::default();
        history.track(navigation);
        assert!(matches!(
            next_command(&mut history, &owner, Some(&target), None),
            Some(PageDriverCommand::Claim(_))
        ));
        let lease = PageDriverLease {
            target: target.clone(),
            generation: 1,
        };
        history.advance(
            Some(&owner),
            Some(&target),
            Some(&target),
            Some("First page".into()),
            Some(Ok(PageDriverResult::Claimed(lease.clone()))),
            |command| {
                assert!(matches!(
                    command,
                    PageDriverCommand::RecordVisit(visit)
                        if visit.lease == lease && visit.title == "First page"
                ));
                true
            },
        );
        assert!(history.pending.is_none());
    }

    #[test]
    fn a_title_claim_consumes_only_the_exact_current_observation() {
        let (navigation, target) = intent();
        let report = TitleReport {
            owner: navigation.owner,
            demand: BrowserCanvasDemand {
                attachment: navigation.attachment,
                panel: navigation.panel,
                tab: navigation.tab,
                navigation: target.navigation,
                generation: 1,
                width: 640,
                height: 480,
                scale: 1000,
            },
            target: target.clone(),
            value: String::new(),
        };
        let lease = PageDriverLease {
            target,
            generation: 1,
        };
        let claimed = || Some(Ok(PageDriverResult::Claimed(lease.clone())));

        let mut history = BrowserHistory {
            command: Command::ClaimingTitle(report.clone()),
            ..BrowserHistory::default()
        };
        let mut replacement = report.clone();
        replacement.demand.generation += 1;
        history.advance_title(Some(&report.owner), Some(&replacement), claimed(), |_| {
            panic!("a replacement viewport cannot consume the old title grant")
        });
        assert!(matches!(history.command, Command::Release { .. }));

        history.command = Command::ClaimingTitle(report.clone());
        history.advance_title(Some(&report.owner), Some(&report), claimed(), |command| {
            assert!(matches!(
                command,
                PageDriverCommand::ReportTitle(actual) if actual.lease == lease && actual.title.is_none()
            ));
            true
        });
        assert!(matches!(history.command, Command::Applying { .. }));
    }
}
