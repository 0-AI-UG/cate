use crate::browser_data_rpc::{BrowserPage, BrowserUrl, PageDriverLease, valid_page};
use serde::{Deserialize, Serialize};

// Bound even a page of maximum-length, JSON-escaped records below a control frame.
pub const MAX_QUERY_RESULTS: u16 = 32;
const MAX_QUERY_BYTES: usize = 1024;

crate::rpc::methods! {
    include [];
    QueryHistory, QUERY_HISTORY, "browserData.queryHistory", HistoryQuery => HistoryPage, Workspace, 5000;
    PollHistory, POLL_HISTORY, "browserData.pollHistory", HistoryPoll => Option<String>, Workspace, 30000;
    RecordVisit, RECORD_VISIT, "browserData.recordVisit", BrowserPage => (), Workspace, 5000;
    RecordDrivenVisit, RECORD_DRIVEN_VISIT, "browserData.recordDrivenVisit", DrivenVisit => (), Workspace, 5000;
    RemoveHistoryEntry, REMOVE_HISTORY_ENTRY, "browserData.removeHistoryEntry", BrowserUrl => (), Workspace, 5000;
    ClearHistory, CLEAR_HISTORY, "browserData.clearHistory", () => (), Workspace, 5000;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrivenVisit {
    pub lease: PageDriverLease,
    pub title: String,
}

impl DrivenVisit {
    pub fn valid(&self) -> bool {
        self.lease.valid() && crate::browser_data_rpc::valid_title(&self.title)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryPage {
    pub cursor: String,
    pub entries: Vec<HistoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryPoll {
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    pub query: String,
    pub limit: u16,
}
impl HistoryQuery {
    pub fn valid(&self) -> bool {
        self.query.len() <= MAX_QUERY_BYTES && self.limit <= MAX_QUERY_RESULTS
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub last_visited: u64,
    pub visit_count: u64,
}
impl HistoryEntry {
    pub fn valid(&self) -> bool {
        self.visit_count != 0 && valid_page(&self.url, &self.title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_CONTROL_BYTES, Message, RpcMethod};

    #[test]
    fn the_largest_valid_query_page_fits_a_control_reply() {
        let page: Vec<_> = (0..MAX_QUERY_RESULTS)
            .map(|index| {
                let prefix = format!("https://example.test/{index:02}");
                let url = format!("{prefix}{}", "\"".repeat(8192 - prefix.len()));
                HistoryEntry {
                    url,
                    title: "\0".repeat(1024),
                    last_visited: u64::MAX,
                    visit_count: u64::MAX,
                }
            })
            .collect();
        assert!(page.iter().all(HistoryEntry::valid));
        let reply = Message::Response {
            id: u64::MAX,
            reply: QueryHistory::reply(&HistoryPage {
                cursor: "a".repeat(64),
                entries: page,
            })
            .unwrap(),
        };
        assert!(serde_json::to_vec(&reply).unwrap().len() <= MAX_CONTROL_BYTES);
    }
}
