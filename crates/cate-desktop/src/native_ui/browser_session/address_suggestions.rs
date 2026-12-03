use crate::native_ui::browser_tabs::web_url;
use cate_protocol::{browser_data_rpc::BrowserBookmark, browser_history_rpc::HistoryEntry};
use std::collections::BTreeSet;
use tokio::{sync::oneshot, time::Instant};

const LIMIT: usize = 8;

pub(in crate::native_ui) struct AddressSuggestionQuery {
    pub query: String,
    pub reply: oneshot::Sender<Vec<AddressSuggestion>>,
    pub deadline: Instant,
}

pub(in crate::native_ui) struct AddressSuggestion {
    pub url: String,
    pub title: String,
}

pub(super) fn matches(
    query: &str,
    history: &[HistoryEntry],
    bookmarks: &[BrowserBookmark],
) -> Vec<AddressSuggestion> {
    let query = query.trim().to_lowercase();
    let bookmarks = bookmarks.iter().filter(|row| {
        row.url.to_lowercase().contains(&query) || row.title.to_lowercase().contains(&query)
    });
    let mut seen = BTreeSet::new();
    history
        .iter()
        .map(|row| (&row.url, &row.title))
        .chain(bookmarks.map(|row| (&row.url, &row.title)))
        .filter_map(|(url, title)| {
            let url: String = web_url(url)?.into();
            seen.insert(url.clone()).then(|| AddressSuggestion {
                url,
                title: title.clone(),
            })
        })
        .take(LIMIT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_suggestions_deduplicate_normalized_urls_and_ignore_unsupported_pages() {
        let history = [HistoryEntry {
            url: "https://EXAMPLE.test/".into(),
            title: "Bookmark history result".into(),
            last_visited: 1,
            visit_count: 1,
        }];
        let bookmarks = [
            ("https://example.test", "Duplicate bookmark"),
            ("https://other.test/", "Another bookmark"),
            ("https://unrelated.test/", "Unrelated"),
            ("chrome://history/", "Unsupported bookmark"),
        ]
        .map(|(url, title)| BrowserBookmark {
            url: url.into(),
            title: title.into(),
            added_at: 1,
        });
        let rows = matches(" BOOKMARK ", &history, &bookmarks);
        assert_eq!(
            rows.iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            ["Bookmark history result", "Another bookmark"]
        );
    }

    #[test]
    fn address_suggestions_limit_the_combined_rows() {
        let bookmarks = (0..10)
            .map(|index| BrowserBookmark {
                url: format!("https://example.test/{index}"),
                title: String::new(),
                added_at: index,
            })
            .collect::<Vec<_>>();
        assert_eq!(matches("", &[], &bookmarks).len(), LIMIT);
    }
}
