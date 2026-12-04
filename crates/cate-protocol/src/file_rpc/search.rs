use super::{FileEntryKind, FilePath};
use serde::{Deserialize, Serialize};

pub const MAX_SEARCH_QUERY_BYTES: usize = 256;
pub const MAX_SEARCH_MATCHES: u16 = 48;
pub const MAX_SEARCH_BATCH_MATCHES: usize = 8;
pub const MAX_SEARCH_SNIPPET_BYTES: usize = 512;
pub const MAX_SEARCH_EXCLUDES: usize = 32;
pub const MAX_SEARCH_EXCLUDE_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchMode {
    Path,
    Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Search {
    /// Literal query. An empty path query returns a bounded sample.
    pub query: String,
    pub mode: SearchMode,
    /// False folds ASCII case.
    #[serde(default)]
    pub case_sensitive: bool,
    pub max_matches: u16,
    /// Workspace-relative directory. Omit this field or pass `.` to search the workspace root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<FilePath>,
    /// Case-sensitive exclusion globs. A slash anchors a glob in the selected scope.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excludes: Vec<String>,
    /// Apply default exclusions and, for content searches, local ignore files.
    #[serde(default = "default_respect_ignore")]
    pub respect_ignore: bool,
    /// Content searches read `query` as a regular expression.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_regex: bool,
    /// Content searches match only whole words.
    #[serde(default, skip_serializing_if = "is_false")]
    pub whole_word: bool,
    /// Case-sensitive inclusion globs: when any is given, a file must match
    /// one. A slash anchors a glob in the selected scope; blank globs are ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub includes: Vec<String>,
}

fn default_respect_ignore() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !value
}

fn valid_globs(globs: &[String]) -> bool {
    globs.len() <= MAX_SEARCH_EXCLUDES
        && globs.iter().all(|glob| {
            glob.len() <= MAX_SEARCH_EXCLUDE_BYTES && !glob.contains(['\0', '\r', '\n'])
        })
}

impl Search {
    pub fn valid(&self) -> bool {
        (self.mode == SearchMode::Path || !self.query.is_empty())
            && self.query.len() <= MAX_SEARCH_QUERY_BYTES
            && !self.query.contains(['\0', '\r', '\n'])
            && (1..=MAX_SEARCH_MATCHES).contains(&self.max_matches)
            && self.scope.as_ref().is_none_or(valid_scope)
            && valid_globs(&self.excludes)
            && valid_globs(&self.includes)
    }
}

fn valid_scope(path: &FilePath) -> bool {
    path.within_limit()
        && match path {
            FilePath::Utf8(path) => {
                !path.contains(['\\', ':'])
                    && valid_scope_parts(path.as_bytes(), |unit| *unit == b'/', 0, b'.')
            }
            FilePath::UnixBytes(path) => valid_scope_parts(path, |unit| *unit == b'/', 0, b'.'),
            FilePath::WindowsUtf16(path) => {
                !path.contains(&58)
                    && valid_scope_parts(path, |unit| [47, 92].contains(unit), 0, 46)
            }
        }
}

fn valid_scope_parts<T: Copy + PartialEq>(
    path: &[T],
    separator: impl FnMut(&T) -> bool,
    nul: T,
    dot: T,
) -> bool {
    path == [dot]
        || (!path.contains(&nul)
            && path
                .split(separator)
                .all(|part| !part.is_empty() && part != [dot] && part != [dot, dot]))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchResult {
    pub matches: Vec<SearchMatch>,
    /// Some eligible input could not be scanned within the search limits.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Start {
    /// Positive ID allocated by the client in increasing order on this session.
    pub search: u64,
    pub request: Search,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Poll {
    pub search: u64,
    /// Number of matches already observed. Start at zero.
    pub after: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Batch {
    pub search: u64,
    /// Offset to pass to the next poll. An idle poll leaves it unchanged.
    pub next: u16,
    pub matches: Vec<SearchMatch>,
    pub done: bool,
    /// Some eligible input could not be scanned. Set only on the final batch.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cancel {
    pub search: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchMatch {
    /// Relative path in the runtime's native encoding.
    pub path: FilePath,
    pub kind: FileEntryKind,
    pub content: Option<ContentMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContentMatch {
    /// One-based line number.
    pub line: u32,
    pub snippet: String,
    /// UTF-8 byte offset of the snippet in the full line.
    pub snippet_start: u32,
    /// Start and exclusive end UTF-8 byte offsets within the snippet.
    pub match_start: u16,
    pub match_end: u16,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_CONTROL_BYTES, Message, RpcMethod, file_rpc};

    #[test]
    fn search_defaults_and_relative_scope_validation() {
        let request: Search =
            serde_json::from_str(r#"{"query":"needle","mode":"content","maxMatches":12}"#).unwrap();
        assert!(request.valid());
        assert!(request.scope.is_none());
        assert!(request.excludes.is_empty());
        assert!(request.respect_ignore);
        for path in [".", "nested/dir"] {
            assert!(
                Search {
                    scope: Some(FilePath::Utf8(path.into())),
                    ..request.clone()
                }
                .valid()
            );
        }
        for path in [
            "",
            "/",
            "../outside",
            "dir/../other",
            "dir/./other",
            "dir/",
            "dir//other",
            "C:/other",
        ] {
            assert!(
                !Search {
                    scope: Some(FilePath::Utf8(path.into())),
                    ..request.clone()
                }
                .valid()
            );
        }
        assert!(
            Search {
                scope: Some(FilePath::UnixBytes(b"nested/\xff".to_vec())),
                excludes: vec!["**/*.min.js".into()],
                ..request.clone()
            }
            .valid()
        );
        assert!(
            !Search {
                scope: Some(FilePath::WindowsUtf16(
                    "sub\\..\\outside".encode_utf16().collect()
                )),
                ..request.clone()
            }
            .valid()
        );
        assert!(
            !Search {
                excludes: vec!["*".repeat(MAX_SEARCH_EXCLUDE_BYTES + 1)],
                ..request
            }
            .valid()
        );
    }

    #[test]
    fn maximum_search_reply_fits_the_control_frame() {
        let row = SearchMatch {
            path: FilePath::UnixBytes(vec![255; super::super::MAX_FILE_PATH_UNITS]),
            kind: FileEntryKind::File,
            content: Some(ContentMatch {
                line: u32::MAX,
                snippet: "\u{001f}".repeat(MAX_SEARCH_SNIPPET_BYTES),
                snippet_start: u32::MAX,
                match_start: 0,
                match_end: 1,
            }),
        };
        let message = Message::Response {
            id: u64::MAX,
            reply: file_rpc::Search::reply(&SearchResult {
                matches: vec![row.clone(); usize::from(MAX_SEARCH_MATCHES)],
                truncated: true,
            })
            .unwrap(),
        };
        assert!(serde_json::to_vec(&message).unwrap().len() <= MAX_CONTROL_BYTES);
        let message = Message::Response {
            id: u64::MAX,
            reply: file_rpc::SearchPoll::reply(&Batch {
                search: u64::MAX,
                next: MAX_SEARCH_MATCHES,
                matches: vec![row; MAX_SEARCH_BATCH_MATCHES],
                done: true,
                truncated: true,
            })
            .unwrap(),
        };
        assert!(serde_json::to_vec(&message).unwrap().len() <= MAX_CONTROL_BYTES);
    }
}
