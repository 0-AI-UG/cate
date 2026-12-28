use cate_protocol::{
    Message, Reply, RpcMethod,
    browser_data_rpc::{
        DrivenPages, NextPageOperation, PageOperation, PageOperationOutcome, PageOperationReport,
        PageOperationResult, PageResultReport, ReportPageOperation, ReportPageResult,
    },
};
use std::collections::VecDeque;

/// Received operations and queued reports held at once.
const MAX_HELD: usize = 4;

enum Poll {
    Idle,
    Pending(u64, DrivenPages),
    /// The runtime refused the poll; wait for the next attachment.
    Failed,
}

enum Queued {
    Outcome(PageOperationReport),
    Result(PageResultReport),
}

/// The page-driving side of `cate browser` page operations. One long poll
/// declares the pages this client renders and receives operations for them;
/// reports go back one at a time. Nothing survives a lost connection: the
/// runtime fails the unreported operations of a closed connection.
pub struct PageOperationConnection {
    attached: bool,
    next: u64,
    declared: DrivenPages,
    /// The declaration the runtime last received.
    sent: DrivenPages,
    poll: Poll,
    report: Option<u64>,
    reports: VecDeque<Queued>,
    operations: VecDeque<PageOperation>,
    cancel: Vec<u64>,
}

impl Default for PageOperationConnection {
    fn default() -> Self {
        Self {
            attached: false,
            next: 0,
            declared: DrivenPages::default(),
            sent: DrivenPages::default(),
            poll: Poll::Idle,
            report: None,
            reports: VecDeque::new(),
            operations: VecDeque::new(),
            cancel: Vec::new(),
        }
    }
}

impl PageOperationConnection {
    pub fn attach(&mut self) {
        self.connection_lost();
        self.attached = true;
    }

    pub fn connection_lost(&mut self) {
        let declared = std::mem::take(&mut self.declared);
        *self = Self {
            next: self.next,
            declared,
            ..Self::default()
        };
    }

    /// Declare the pages this client renders now. A pending poll with an
    /// older declaration is canceled and sent again.
    pub fn declare(&mut self, mut pages: DrivenPages) -> bool {
        pages.pages.sort();
        pages.parked.sort();
        if !pages.valid() {
            return false;
        }
        if let Poll::Pending(id, sent) = &self.poll
            && *sent != pages
        {
            self.cancel.push(*id);
            self.poll = Poll::Idle;
        }
        self.declared = pages;
        true
    }

    pub fn take_operation(&mut self) -> Option<PageOperation> {
        self.operations.pop_front()
    }

    /// Queue the result of an operation this connection received.
    pub fn report(&mut self, id: u64, outcome: PageOperationOutcome) -> bool {
        if !self.attached || self.reports.len() >= MAX_HELD {
            return false;
        }
        self.reports
            .push_back(Queued::Outcome(PageOperationReport { id, outcome }));
        true
    }

    /// Queue the data or failure explanation of an operation this
    /// connection received.
    pub fn report_result(&mut self, id: u64, result: PageOperationResult) -> bool {
        if !self.attached || self.reports.len() >= MAX_HELD || !result.valid() {
            return false;
        }
        self.reports
            .push_back(Queued::Result(PageResultReport { id, result }));
        true
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.pop() {
            return Some(Message::Cancel { id });
        }
        if !self.attached {
            return None;
        }
        if self.report.is_none()
            && let Some(report) = self.reports.pop_front()
        {
            let id = self.next.checked_add(1)?;
            self.next = id;
            self.report = Some(id);
            return match report {
                Queued::Outcome(report) => ReportPageOperation::request(id, &report).ok(),
                Queued::Result(report) => ReportPageResult::request(id, &report).ok(),
            };
        }
        let wanted = !self.declared.pages.is_empty()
            || !self.declared.parked.is_empty()
            || self.declared != self.sent;
        if matches!(self.poll, Poll::Idle) && wanted && self.operations.len() < MAX_HELD {
            let id = self.next.checked_add(1)?;
            let message = NextPageOperation::request(id, &self.declared).ok()?;
            self.next = id;
            self.sent = self.declared.clone();
            self.poll = Poll::Pending(id, self.declared.clone());
            return Some(message);
        }
        None
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        if self.report == Some(id) {
            self.report = None;
            return;
        }
        let Poll::Pending(pending, declared) = &self.poll else {
            return;
        };
        if *pending != id {
            return;
        }
        let declared = declared.clone();
        self.poll = match reply {
            Reply::Ok(value) => match NextPageOperation::decode_output(value) {
                Ok(None) => Poll::Idle,
                Ok(Some(operation))
                    if operation.valid()
                        && (declared.pages.contains(&operation.page)
                            || declared.parked.contains(&operation.page)) =>
                {
                    self.operations.push_back(operation);
                    Poll::Idle
                }
                _ => Poll::Failed,
            },
            Reply::Error(_) => Poll::Failed,
        };
    }

    pub fn request_expired(&mut self, id: u64) {
        if self.report == Some(id) {
            self.report = None;
            self.cancel.push(id);
        } else if matches!(&self.poll, Poll::Pending(pending, _) if *pending == id) {
            self.cancel.push(id);
            self.poll = Poll::Idle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::PanelId;
    use cate_protocol::browser_data_rpc::{DrivenPage, PageAction};

    fn pages(navigation: u64) -> DrivenPages {
        DrivenPages {
            pages: vec![DrivenPage {
                panel: PanelId::new("browser").unwrap(),
                tab: 1,
                navigation,
            }],
            parked: Vec::new(),
        }
    }

    fn poll_id(message: Message, declared: &DrivenPages) -> u64 {
        let Message::Request { id, .. } = message else {
            panic!("expected a poll");
        };
        assert_eq!(message, NextPageOperation::request(id, declared).unwrap());
        id
    }

    #[test]
    fn a_poll_declares_pages_and_delivers_only_operations_for_them() {
        let mut connection = PageOperationConnection::default();
        assert!(connection.take_request().is_none());
        connection.attach();
        assert!(connection.take_request().is_none());
        assert!(connection.declare(pages(2)));
        let id = poll_id(connection.take_request().unwrap(), &pages(2));
        assert!(connection.take_request().is_none());

        let foreign = PageOperation {
            id: 9,
            page: pages(3).pages[0].clone(),
            action: PageAction::Reload,
        };
        connection.receive(id, NextPageOperation::reply(&Some(foreign)).unwrap());
        assert!(connection.take_operation().is_none());
        assert!(
            connection.take_request().is_none(),
            "a refused reply stops polling"
        );

        connection.attach();
        let id = poll_id(connection.take_request().unwrap(), &pages(2));
        let operation = PageOperation {
            id: 10,
            page: pages(2).pages[0].clone(),
            action: PageAction::Back,
        };
        connection.receive(
            id,
            NextPageOperation::reply(&Some(operation.clone())).unwrap(),
        );
        assert_eq!(connection.take_operation(), Some(operation));
        assert!(connection.report(10, PageOperationOutcome::Done));
        let Some(Message::Request { id: report, .. }) = connection.take_request() else {
            panic!("expected a report");
        };
        assert_eq!(
            connection.take_request(),
            Some(NextPageOperation::request(report + 1, &pages(2)).unwrap())
        );
        connection.receive(report, ReportPageOperation::reply(&()).unwrap());
    }

    #[test]
    fn a_new_declaration_cancels_the_pending_poll_and_an_empty_one_is_sent_once() {
        let mut connection = PageOperationConnection::default();
        connection.attach();
        connection.declare(pages(2));
        let first = poll_id(connection.take_request().unwrap(), &pages(2));
        connection.declare(pages(2));
        assert!(connection.take_request().is_none());
        connection.declare(pages(3));
        assert_eq!(
            connection.take_request(),
            Some(Message::Cancel { id: first })
        );
        let second = poll_id(connection.take_request().unwrap(), &pages(3));
        connection.receive(first, NextPageOperation::reply(&None).unwrap());
        let empty = DrivenPages::default();
        connection.declare(empty.clone());
        assert_eq!(
            connection.take_request(),
            Some(Message::Cancel { id: second })
        );
        let last = poll_id(connection.take_request().unwrap(), &empty);
        connection.receive(last, NextPageOperation::reply(&None).unwrap());
        assert!(connection.take_request().is_none());
    }
}
