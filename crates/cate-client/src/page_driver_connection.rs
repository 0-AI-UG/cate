use crate::BrowserDataFailure;
use cate_protocol::{
    Message, Reply, RpcMethod,
    browser_data_rpc::{
        BrowserPageTarget, ClaimPage, PageDriverLease, PageTitleReport, ReleasePage,
        ReportPageTitle,
    },
    browser_history_rpc::{DrivenVisit, RecordDrivenVisit},
};

pub enum PageDriverCommand {
    Claim(BrowserPageTarget),
    Release(PageDriverLease),
    RecordVisit(DrivenVisit),
    ReportTitle(PageTitleReport),
}

#[derive(Debug, PartialEq, Eq)]
pub enum PageDriverResult {
    Claimed(PageDriverLease),
    Released,
    VisitRecorded,
    TitleReported,
}

enum Request {
    Queued(PageDriverCommand),
    Pending(u64, PageDriverCommand),
    Complete(Result<PageDriverResult, BrowserDataFailure>),
}

/// One explicit page driver command at a time. Commands belong to the
/// connection that submitted them and are never replayed on reconnect.
#[derive(Default)]
pub struct PageDriverConnection {
    attached: bool,
    next: u64,
    request: Option<Request>,
    cancel: Option<u64>,
}

impl PageDriverConnection {
    pub fn attach(&mut self) {
        self.connection_lost();
        self.attached = true;
    }

    pub fn connection_lost(&mut self) {
        self.attached = false;
        self.cancel = None;
        self.request = match self.request.take() {
            Some(Request::Pending(..) | Request::Complete(Ok(PageDriverResult::Claimed(_)))) => {
                Some(Request::Complete(Err(BrowserDataFailure::Unknown)))
            }
            Some(Request::Queued(_)) => Some(Request::Complete(Err(BrowserDataFailure::NotSent))),
            other => other,
        };
    }

    pub fn submit(&mut self, command: PageDriverCommand) -> bool {
        let valid = match &command {
            PageDriverCommand::Claim(target) => target.tab != 0,
            PageDriverCommand::Release(lease) => lease.valid(),
            PageDriverCommand::RecordVisit(visit) => visit.valid(),
            PageDriverCommand::ReportTitle(report) => report.valid(),
        };
        if !self.attached || !valid || self.request.is_some() {
            return false;
        }
        self.request = Some(Request::Queued(command));
        true
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let command = match self.request.take() {
            Some(Request::Queued(command)) => command,
            other => {
                self.request = other;
                return None;
            }
        };
        if let Some(id) = self.next.checked_add(1)
            && let Ok(message) = match &command {
                PageDriverCommand::Claim(target) => ClaimPage::request(id, target),
                PageDriverCommand::Release(lease) => ReleasePage::request(id, lease),
                PageDriverCommand::RecordVisit(visit) => RecordDrivenVisit::request(id, visit),
                PageDriverCommand::ReportTitle(report) => ReportPageTitle::request(id, report),
            }
        {
            self.next = id;
            self.request = Some(Request::Pending(id, command));
            return Some(message);
        }
        self.request = Some(Request::Complete(Err(BrowserDataFailure::NotSent)));
        None
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        if !self.is_pending(id) {
            return;
        }
        let Some(Request::Pending(_, command)) = self.request.take() else {
            unreachable!("matched page driver request")
        };
        self.request = Some(Request::Complete(match reply {
            Reply::Ok(value) => match command {
                PageDriverCommand::Claim(target) => ClaimPage::decode_output(value)
                    .ok()
                    .filter(|lease| lease.valid() && lease.target == target)
                    .map(PageDriverResult::Claimed),
                PageDriverCommand::Release(_) if value.is_null() => {
                    Some(PageDriverResult::Released)
                }
                PageDriverCommand::RecordVisit(_) if value.is_null() => {
                    Some(PageDriverResult::VisitRecorded)
                }
                PageDriverCommand::ReportTitle(_) if value.is_null() => {
                    Some(PageDriverResult::TitleReported)
                }
                _ => None,
            }
            .ok_or(BrowserDataFailure::InvalidReply),
            Reply::Error(error) => Err(BrowserDataFailure::Remote(error)),
        }));
    }

    pub fn request_expired(&mut self, id: u64) {
        if self.is_pending(id) {
            self.cancel = Some(id);
            self.request = Some(Request::Complete(Err(BrowserDataFailure::Unknown)));
        }
    }

    fn is_pending(&self, id: u64) -> bool {
        matches!(self.request, Some(Request::Pending(pending, _)) if pending == id)
    }

    pub fn take_result(&mut self) -> Option<Result<PageDriverResult, BrowserDataFailure>> {
        match self.request.take() {
            Some(Request::Complete(result)) => Some(result),
            other => {
                self.request = other;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};

    fn report() -> PageTitleReport {
        PageTitleReport {
            lease: PageDriverLease {
                target: BrowserPageTarget {
                    panel: PanelId::new("browser").unwrap(),
                    tab: 1,
                    navigation: 2,
                    epoch: EpochId::new("fixture").unwrap(),
                    sequence: 3,
                },
                generation: 4,
            },
            title: Some("Loaded page".into()),
        }
    }

    fn request(connection: &mut PageDriverConnection, report: PageTitleReport) -> u64 {
        assert!(connection.submit(PageDriverCommand::ReportTitle(report.clone())));
        let request = connection.take_request().unwrap();
        let Message::Request { id, .. } = request else {
            panic!("expected page title request");
        };
        assert_eq!(request, ReportPageTitle::request(id, &report).unwrap());
        id
    }

    #[test]
    fn a_title_report_requires_a_valid_lease_and_an_empty_success_for_its_request() {
        let mut connection = PageDriverConnection::default();
        connection.attach();
        let mut invalid = report();
        invalid.lease.generation = 0;
        assert!(!connection.submit(PageDriverCommand::ReportTitle(invalid)));

        let id = request(&mut connection, report());
        connection.receive(id + 1, ReportPageTitle::reply(&()).unwrap());
        assert!(connection.take_result().is_none());
        connection.receive(id, Reply::Ok(true.into()));
        assert_eq!(
            connection.take_result(),
            Some(Err(BrowserDataFailure::InvalidReply))
        );

        let id = request(&mut connection, report());
        connection.receive(id, ReportPageTitle::reply(&()).unwrap());
        assert_eq!(
            connection.take_result(),
            Some(Ok(PageDriverResult::TitleReported))
        );
    }

    #[test]
    fn an_expired_title_report_cancels_and_never_replays() {
        let mut connection = PageDriverConnection::default();
        connection.attach();
        let id = request(&mut connection, report());
        connection.request_expired(id);
        assert_eq!(connection.take_request(), Some(Message::Cancel { id }));
        connection.attach();
        connection.receive(id, ReportPageTitle::reply(&()).unwrap());
        assert_eq!(
            connection.take_result(),
            Some(Err(BrowserDataFailure::Unknown))
        );
        assert!(connection.take_request().is_none());
    }
}
