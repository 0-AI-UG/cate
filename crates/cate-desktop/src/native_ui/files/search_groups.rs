//! Files content search results grouped by file, like legacy
//! `SearchResultsTree`: one header per file with its visible match count,
//! one row per matching line, and transient collapse and dismissal state
//! that resets with each new search.

use cate_client::WorkspaceSearchId;
use cate_protocol::file_rpc::{
    FilePath,
    search::{ContentMatch, SearchMatch},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// One file's matching lines, in first-arrival order.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::native_ui) struct SearchGroup {
    pub path: FilePath,
    /// Visible matches (each occurrence counts, legacy `ranges.length`).
    pub count: usize,
    pub collapsed: bool,
    pub lines: Vec<SearchLine>,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native_ui) struct SearchLine {
    pub line: u32,
    /// Index of the line's first match in the search snapshot; opening the
    /// row opens this match.
    pub first: usize,
}

/// Transient per-search view state (legacy `searchStore` dismissals and
/// collapsed groups).
pub(in crate::native_ui) struct SearchDismissals<K = WorkspaceSearchId> {
    search: Option<K>,
    files: BTreeSet<FilePath>,
    lines: BTreeSet<(FilePath, u32)>,
    collapsed: BTreeSet<FilePath>,
}

impl<K> Default for SearchDismissals<K> {
    fn default() -> Self {
        Self {
            search: None,
            files: BTreeSet::new(),
            lines: BTreeSet::new(),
            collapsed: BTreeSet::new(),
        }
    }
}

impl<K: PartialEq> SearchDismissals<K> {
    /// Forgets everything recorded for an earlier search.
    pub fn follow(&mut self, search: Option<K>) {
        if self.search != search {
            *self = Self {
                search,
                ..Self::default()
            };
        }
    }

    pub fn dismiss_file(&mut self, path: FilePath) {
        self.files.insert(path);
    }

    pub fn dismiss_line(&mut self, path: FilePath, line: u32) {
        self.lines.insert((path, line));
    }

    pub fn toggle_collapsed(&mut self, path: &FilePath) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.clone());
        }
    }

    /// Groups content matches by file, skipping dismissed files and lines.
    /// A file whose lines were all dismissed disappears with them.
    pub fn groups(&self, matches: &[SearchMatch]) -> Vec<SearchGroup> {
        let mut groups: Vec<SearchGroup> = Vec::new();
        let mut by_path: BTreeMap<&FilePath, usize> = BTreeMap::new();
        for (index, result) in matches.iter().enumerate() {
            let Some(content) = &result.content else {
                continue;
            };
            if self.files.contains(&result.path)
                || !self.lines.is_empty()
                    && self.lines.contains(&(result.path.clone(), content.line))
            {
                continue;
            }
            let group = *by_path.entry(&result.path).or_insert_with(|| {
                groups.push(SearchGroup {
                    path: result.path.clone(),
                    count: 0,
                    collapsed: self.collapsed.contains(&result.path),
                    lines: Vec::new(),
                });
                groups.len() - 1
            });
            let group = &mut groups[group];
            group.count += 1;
            if group
                .lines
                .last()
                .is_none_or(|line| line.line != content.line)
            {
                group.lines.push(SearchLine {
                    line: content.line,
                    first: index,
                });
            }
        }
        groups
    }
}

/// How much a content search found, once it found something.
pub(in crate::native_ui) fn result_count(
    groups: &[SearchGroup],
    truncated: bool,
) -> Option<String> {
    let count: usize = groups.iter().map(|group| group.count).sum();
    let plural = |count: usize| if count == 1 { "" } else { "s" };
    (count > 0).then(|| {
        format!(
            "{count} result{} in {} file{}{}",
            plural(count),
            groups.len(),
            plural(groups.len()),
            if truncated { " (truncated)" } else { "" },
        )
    })
}

/// The accessible name of a file group header (legacy count badge).
pub(in crate::native_ui) fn group_label(path: &str, count: usize) -> String {
    match count {
        1 => format!("{path}, 1 match"),
        count => format!("{path}, {count} matches"),
    }
}

/// Leading indentation a result row trims from its snippet so rows align
/// (legacy `trimLeading`).
pub(in crate::native_ui) fn snippet_indent(content: &ContentMatch) -> usize {
    content.snippet.len() - content.snippet.trim_start().len()
}

/// The match bounds within the trimmed snippet; none when the runtime
/// bounds do not fit it.
pub(in crate::native_ui) fn snippet_match(content: &ContentMatch) -> Option<Range<usize>> {
    let snippet = &content.snippet;
    let indent = snippet_indent(content);
    let start = usize::from(content.match_start).max(indent);
    let end = usize::from(content.match_end);
    if end > snippet.len()
        || start >= end
        || !snippet.is_char_boundary(start)
        || !snippet.is_char_boundary(end)
    {
        return None;
    }
    Some(start - indent..end - indent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::file_rpc::FileEntryKind;

    fn hit(path: &str, line: u32, start: u16) -> SearchMatch {
        SearchMatch {
            path: FilePath::Utf8(path.into()),
            kind: FileEntryKind::File,
            content: Some(ContentMatch {
                line,
                snippet: "needle needle".into(),
                snippet_start: 0,
                match_start: start,
                match_end: start + 6,
            }),
        }
    }

    fn path(path: &str) -> FilePath {
        FilePath::Utf8(path.into())
    }

    #[test]
    fn matches_group_by_file_with_one_row_per_line_and_occurrence_counts() {
        let matches = [
            hit("a.txt", 1, 0),
            hit("a.txt", 1, 7),
            hit("b.txt", 4, 0),
            hit("a.txt", 2, 0),
        ];
        let groups = SearchDismissals::<u64>::default().groups(&matches);
        assert_eq!(
            groups,
            [
                SearchGroup {
                    path: path("a.txt"),
                    count: 3,
                    collapsed: false,
                    lines: vec![
                        SearchLine { line: 1, first: 0 },
                        SearchLine { line: 2, first: 3 },
                    ],
                },
                SearchGroup {
                    path: path("b.txt"),
                    count: 1,
                    collapsed: false,
                    lines: vec![SearchLine { line: 4, first: 2 }],
                },
            ]
        );
        assert_eq!(group_label("a.txt", 3), "a.txt, 3 matches");
        assert_eq!(group_label("b.txt", 1), "b.txt, 1 match");
        assert_eq!(
            result_count(&groups, true).unwrap(),
            "4 results in 2 files (truncated)"
        );
        assert_eq!(
            result_count(&groups[1..], false).unwrap(),
            "1 result in 1 file"
        );
        assert_eq!(result_count(&[], false), None);
    }

    #[test]
    fn a_search_group_expands_again_without_changing_the_other_group() {
        let matches = [hit("a.txt", 1, 0), hit("a.txt", 2, 0), hit("b.txt", 4, 0)];
        let mut state = SearchDismissals::<u64>::default();
        let target = path("a.txt");
        let expanded = state.groups(&matches);
        assert!(expanded.iter().all(|group| !group.collapsed));

        state.toggle_collapsed(&target);
        let collapsed = state.groups(&matches);
        assert_eq!(collapsed[0].path, target);
        assert!(collapsed[0].collapsed);
        assert_eq!(collapsed[0].lines, expanded[0].lines);
        assert_eq!(collapsed[1], expanded[1]);

        state.toggle_collapsed(&target);
        assert_eq!(state.groups(&matches), expanded);
    }

    #[test]
    fn dismissing_a_line_or_file_hides_only_it_until_the_next_search() {
        let matches = [hit("a.txt", 1, 0), hit("a.txt", 2, 0), hit("b.txt", 1, 0)];
        let first = 1_u64;
        let mut state = SearchDismissals::default();
        state.follow(Some(first));
        state.dismiss_line(path("a.txt"), 1);
        let groups = state.groups(&matches);
        assert_eq!(groups[0].count, 1);
        assert_eq!(groups[0].lines, [SearchLine { line: 2, first: 1 }]);
        assert_eq!(groups[1].path, path("b.txt"));

        state.dismiss_file(path("a.txt"));
        state.toggle_collapsed(&path("b.txt"));
        let groups = state.groups(&matches);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].collapsed);

        state.follow(Some(first));
        assert_eq!(state.groups(&matches).len(), 1);
        state.follow(Some(2));
        let groups = state.groups(&matches);
        assert_eq!(groups.len(), 2);
        assert!(!groups[1].collapsed);
    }

    #[test]
    fn snippet_match_shifts_past_trimmed_indentation_and_rejects_bad_bounds() {
        let content = |snippet: &str, start: u16, end: u16| ContentMatch {
            line: 1,
            snippet: snippet.into(),
            snippet_start: 0,
            match_start: start,
            match_end: end,
        };
        let indented = content("    const x = 1", 10, 11);
        assert_eq!(snippet_indent(&indented), 4);
        assert_eq!(snippet_match(&indented), Some(6..7));
        assert_eq!(snippet_match(&content("foo", 0, 3)), Some(0..3));
        assert_eq!(snippet_match(&content("  a", 0, 3)), Some(0..1));
        assert_eq!(snippet_match(&content("foo", 2, 9)), None);
        assert_eq!(snippet_match(&content("é", 1, 2)), None);
    }
}
