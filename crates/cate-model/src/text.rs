use serde::{Deserialize, Serialize};
use std::{fmt, ops::Range};

mod merge;
mod mirror;
pub use merge::{TextMergeError, merge_text, rebase_text_selection, text_splice};
pub use mirror::TextMirror;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextError {
    InvalidIdentity,
    InvalidLimits,
    InvalidEdit,
    Stale,
    Limit,
    DifferentBuffer,
    ActorCollision,
    UndoConflict,
    InvalidReplica,
}
impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "text replica rejected ({self:?})")
    }
}
impl std::error::Error for TextError {}
macro_rules! identity {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name([u8; 16]);
        impl $name {
            pub fn new(bytes: [u8; 16]) -> Result<Self, TextError> {
                if bytes == [0; 16] {
                    Err(TextError::InvalidIdentity)
                } else {
                    Ok(Self(bytes))
                }
            }
            pub fn as_bytes(&self) -> &[u8; 16] {
                &self.0
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Self::new(<[u8; 16]>::deserialize(d)?).map_err(serde::de::Error::custom)
            }
        }
    };
}
/// Whether any of `texts` contains the search `query`, ignoring case and
/// surrounding spaces (Electron `matchesSearch`). An empty one matches all.
pub fn matches_search(query: &str, texts: &[&str]) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || texts
            .iter()
            .any(|text| text.to_lowercase().contains(&query))
}

identity!(TextBufferId);
identity!(TextActorId);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextVersion {
    pub heads: Vec<[u8; 32]>,
}
impl TextVersion {
    pub fn valid(&self) -> bool {
        !self.heads.is_empty()
            && self.heads.len() <= 256
            && self.heads.windows(2).all(|w| w[0] < w[1])
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextLimits {
    pub max_visible_bytes: u32,
    pub max_edit_bytes: u32,
    pub max_operations: u32,
    pub max_changes: u32,
    pub max_actors: u16,
    pub max_history_bytes: u32,
    pub max_checkpoint_bytes: u32,
}
impl TextLimits {
    pub fn valid(self) -> bool {
        (1..=2 * 1024 * 1024).contains(&self.max_visible_bytes)
            && (1..=self.max_visible_bytes).contains(&self.max_edit_bytes)
            && (1..=2 * 1024 * 1024).contains(&self.max_operations)
            && (1..=65536).contains(&self.max_changes)
            && (2..=256).contains(&self.max_actors)
            && (1..=32 * 1024 * 1024).contains(&self.max_history_bytes)
            && (1..=32 * 1024 * 1024).contains(&self.max_checkpoint_bytes)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextHistoryUsage {
    pub operations: u64,
    pub changes: u64,
    pub actors: u16,
    pub raw_bytes: u64,
}

/// Text contents deliberately have no Debug implementation.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextEdit {
    pub expected: TextVersion,
    pub start: u32,
    pub delete_bytes: u32,
    pub insert: String,
}

/// One literal match at a UTF-8 byte offset, or every nonoverlapping match.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum TextReplaceTarget {
    One { start: u32 },
    All,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextReplace {
    pub expected: TextVersion,
    pub query: String,
    pub replacement: String,
    pub target: TextReplaceTarget,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole_word: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignore_case: bool,
    /// The query is a regular expression and `$1`, `${name}` and `$0` in
    /// the replacement expand to its captures.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub regex: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextInverse {
    pub expected: TextVersion,
    pub change: [u8; 32],
}

/// Case-sensitive literal matches in document order. An empty query has no matches.
pub fn find_text<'a>(text: &'a str, query: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
    (!query.is_empty())
        .then(|| text.match_indices(query))
        .into_iter()
        .flatten()
        .map(|(start, value)| start..start + value.len())
}

#[derive(Clone, Copy, Default)]
pub struct TextSearchOptions {
    pub whole_word: bool,
    pub ignore_case: bool,
    pub regex: bool,
}

/// Compiled regular expressions stay small; a larger one is rejected.
const MAX_REGEX_BYTES: usize = 1 << 20;

/// Literal or regular expression search with optional Unicode word
/// boundaries and simple case folding. Empty matches are skipped.
pub struct TextSearch {
    query: String,
    matcher: Option<regex::Regex>,
}

impl TextSearch {
    pub fn new(query: &str, options: TextSearchOptions) -> Result<Self, TextError> {
        let matcher =
            if !query.is_empty() && (options.regex || options.whole_word || options.ignore_case) {
                let pattern = if options.regex {
                    format!("(?:{query})")
                } else {
                    regex::escape(query)
                };
                let pattern = if options.whole_word {
                    format!(r"\b{{start-half}}{pattern}\b{{end-half}}")
                } else {
                    pattern
                };
                Some(
                    regex::RegexBuilder::new(&pattern)
                        .case_insensitive(options.ignore_case)
                        .size_limit(MAX_REGEX_BYTES)
                        .build()
                        .map_err(|_| TextError::InvalidEdit)?,
                )
            } else {
                None
            };
        Ok(Self {
            query: query.to_owned(),
            matcher,
        })
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn matches<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.matcher
            .as_ref()
            .into_iter()
            .flat_map(|matcher| matcher.find_iter(text).map(|found| found.range()))
            .chain(
                self.matcher
                    .is_none()
                    .then(|| find_text(text, &self.query))
                    .into_iter()
                    .flatten(),
            )
            .filter(|range| !range.is_empty())
    }

    /// Each match with its replacement. With `expand`, `$1`, `${name}` and
    /// `$0` take the match's captures and `$$` is a dollar sign; otherwise
    /// the replacement is literal.
    pub fn replacements<'a>(
        &'a self,
        text: &'a str,
        replacement: &'a str,
        expand: bool,
    ) -> impl Iterator<Item = (Range<usize>, std::borrow::Cow<'a, str>)> + 'a {
        let expanding = self.matcher.as_ref().filter(|_| expand);
        expanding
            .into_iter()
            .flat_map(move |matcher| {
                matcher.captures_iter(text).filter_map(move |captures| {
                    let range = captures.get(0)?.range();
                    let mut expanded = String::new();
                    captures.expand(replacement, &mut expanded);
                    (!range.is_empty()).then_some((range, std::borrow::Cow::Owned(expanded)))
                })
            })
            .chain(
                expanding
                    .is_none()
                    .then(|| {
                        self.matches(text)
                            .map(move |range| (range, std::borrow::Cow::Borrowed(replacement)))
                    })
                    .into_iter()
                    .flatten(),
            )
    }
}
impl TextEdit {
    pub fn range(
        &self,
        text: &str,
        version: &TextVersion,
        limits: TextLimits,
    ) -> Result<Range<usize>, TextError> {
        if !limits.valid() {
            return Err(TextError::InvalidLimits);
        }
        if !self.expected.valid() || !version.valid() {
            return Err(TextError::InvalidEdit);
        }
        if &self.expected != version {
            return Err(TextError::Stale);
        }
        let start = self.start as usize;
        let end = start
            .checked_add(self.delete_bytes as usize)
            .ok_or(TextError::InvalidEdit)?;
        if end > text.len() || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return Err(TextError::InvalidEdit);
        }
        let visible = (text.len() - (end - start))
            .checked_add(self.insert.len())
            .ok_or(TextError::Limit)?;
        if self.insert.len() > limits.max_edit_bytes as usize
            || visible > limits.max_visible_bytes as usize
        {
            return Err(TextError::Limit);
        }
        Ok(start..end)
    }
}
/// In-memory projection only; buffer wire/bulk admission is a separate contract.
pub struct TextSnapshot {
    pub buffer: TextBufferId,
    pub version: TextVersion,
    pub text: String,
    pub history: TextHistoryUsage,
}
