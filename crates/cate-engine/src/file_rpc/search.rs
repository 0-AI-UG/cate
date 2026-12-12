use super::{FileService, error, output, read_error, resource_error};
use crate::workspace::native_path;
use crate::{TrustError, TrustHandle};
use cate_foundation::{ConfinedDirectory, DirectoryEntryKind};
use cate_model::{TextSearch, TextSearchOptions};
use cate_protocol::file_rpc::{
    FileEntryKind, FilePath, MAX_FILE_PATH_UNITS, Search as SearchMethod,
    search::{
        ContentMatch, MAX_SEARCH_EXCLUDE_BYTES, MAX_SEARCH_SNIPPET_BYTES, Search, SearchMatch,
        SearchMode, SearchResult,
    },
};
use cate_protocol::trust_rpc::{TrustCursor, TrustHealth};
use cate_protocol::{Reply, RpcErrorCode};
use gix::glob::{Pattern, pattern::Case, wildmatch::Mode};
use std::{
    borrow::Cow,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod stream;
pub(super) use stream::Streams;

const WALK_DEADLINE: Duration = Duration::from_secs(3);
const MAX_VISITED_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 32;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const PAGE_ENTRIES: usize = 32;
const PAGE_NAME_BYTES: usize = 8192;
const MAX_IGNORE_FILE_BYTES: usize = 16 * 1024;
const MAX_TOTAL_IGNORE_BYTES: usize = 1024 * 1024;
const MAX_ACTIVE_IGNORE_PATTERNS: usize = 256;

impl FileService {
    pub(super) async fn search(&self, request: Search) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest, "invalid workspace search");
        }
        if let Err(reply) = content_matcher(&request) {
            return reply;
        }
        let Some(bulk) = &self.bulk else {
            return error(
                RpcErrorCode::Unauthorized,
                "workspace device admission required",
            );
        };
        let capture = match bulk.publisher().capture() {
            Ok(capture) => capture,
            Err(failure) => return resource_error(failure),
        };
        let trust = self.trust.clone();
        let cursor = if request.mode == SearchMode::Content {
            match trusted_cursor(&trust).await {
                Ok(cursor) => Some(cursor),
                Err(reply) => return reply,
            }
        } else {
            None
        };
        let worker_cursor = cursor.clone();
        let owner = self.owner.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = CancelOnDrop(cancelled.clone());
        let result = capture
            .work(move || {
                scan(owner.search_directory(), &request, || {
                    check_search_running(&cancelled, &trust, worker_cursor.as_ref())
                })
            })
            .await;
        drop(cancel);
        let result = match result {
            Ok(Ok(result)) => result,
            Ok(Err(failure)) => return failure.reply(),
            Err(failure) => return resource_error(failure),
        };
        if let Some(expected) = cursor {
            match trusted_cursor(&self.trust).await {
                Ok(current) if current == expected => (),
                Ok(_) => return Halt::Revoked.reply(),
                Err(reply) => return reply,
            }
        }
        output::<SearchMethod>(&result)
    }
}

struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn trusted_cursor(trust: &TrustHandle) -> Result<TrustCursor, Reply> {
    match trust.verified_snapshot().await {
        Ok(state) if state.trusted && state.decided && state.health == TrustHealth::Ready => {
            Ok(state.cursor)
        }
        Err(TrustError::Capacity) => Err(error(
            RpcErrorCode::ResourceExhausted,
            "workspace trust verification is busy",
        )),
        Err(TrustError::Stopped) => Err(error(RpcErrorCode::Gone, "workspace trust stopped")),
        _ => Err(Halt::Revoked.reply()),
    }
}

fn check_search_running(
    cancelled: &AtomicBool,
    trust: &TrustHandle,
    expected: Option<&TrustCursor>,
) -> Result<(), Halt> {
    if cancelled.load(Ordering::Acquire) {
        return Err(Halt::Cancelled);
    }
    if let Some(cursor) = expected {
        let current = trust.current();
        if !current.trusted || &current.cursor != cursor {
            return Err(Halt::Revoked);
        }
    }
    Ok(())
}

#[derive(Debug)]
enum Halt {
    Cancelled,
    Revoked,
    Filesystem(io::Error),
}
impl Halt {
    fn reply(self) -> Reply {
        match self {
            Self::Cancelled => error(RpcErrorCode::Cancelled, "workspace search cancelled"),
            Self::Revoked => error(
                RpcErrorCode::Unauthorized,
                "content search requires workspace trust",
            ),
            Self::Filesystem(cause) => read_error(cause),
        }
    }
}

fn scan(
    directory: &ConfinedDirectory,
    request: &Search,
    check: impl Fn() -> Result<(), Halt>,
) -> Result<SearchResult, Halt> {
    let mut matches = Vec::new();
    let truncated = scan_matches(directory, request, check, |row| matches.push(row))?;
    Ok(SearchResult { matches, truncated })
}

/// The regular-expression or whole-word matcher a content search uses; plain
/// literal searches keep ASCII case folding without one.
fn content_matcher(request: &Search) -> Result<Option<TextSearch>, Reply> {
    if request.mode != SearchMode::Content || !(request.is_regex || request.whole_word) {
        return Ok(None);
    }
    TextSearch::new(
        &request.query,
        TextSearchOptions {
            whole_word: request.whole_word,
            ignore_case: !request.case_sensitive,
            regex: request.is_regex,
        },
    )
    .map(Some)
    .map_err(|_| {
        error(
            RpcErrorCode::InvalidRequest,
            "invalid regular expression in the search query",
        )
    })
}

fn globs(globs: &[String]) -> Vec<Pattern> {
    globs
        .iter()
        .filter_map(|glob| Pattern::from_bytes_without_negation(glob.trim().as_bytes()))
        .collect()
}

fn scan_matches(
    directory: &ConfinedDirectory,
    request: &Search,
    check: impl Fn() -> Result<(), Halt>,
    mut emit: impl FnMut(SearchMatch),
) -> Result<bool, Halt> {
    check()?;
    // Legacy content search treats blank input as no search: it completes
    // without matching literal whitespace.
    if request.mode == SearchMode::Content && request.query.trim().is_empty() {
        return Ok(false);
    }
    let scope = request
        .scope
        .clone()
        .map(native_path)
        .transpose()
        .map_err(Halt::Filesystem)?
        .unwrap_or_else(|| PathBuf::from("."));
    if scope.components().count() > MAX_DEPTH {
        return Err(Halt::Filesystem(io::Error::new(
            io::ErrorKind::InvalidInput,
            "search scope exceeds its depth limit",
        )));
    }
    let needle = if request.case_sensitive {
        Cow::Borrowed(request.query.as_str())
    } else {
        Cow::Owned(request.query.to_ascii_lowercase())
    };
    let matcher = content_matcher(request).map_err(|_| {
        Halt::Filesystem(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid regular expression in the search query",
        ))
    })?;
    let mut walk = Walk {
        directory,
        needle: needle.as_ref(),
        matcher,
        request,
        scope: &scope,
        excludes: globs(&request.excludes),
        includes: globs(&request.includes),
        ignores: Vec::new(),
        remaining_ignore_bytes: MAX_TOTAL_IGNORE_BYTES,
        deadline: Instant::now() + WALK_DEADLINE,
        check,
        visited: 0,
        remaining_bytes: MAX_TOTAL_BYTES,
        stopped: false,
        matches: 0,
        truncated: false,
        emit: &mut emit,
    };
    let verified_scope = if walk.scope_allowed()? {
        walk.visit(&scope, 0)?;
        scope.as_path()
    } else {
        Path::new(".")
    };
    (walk.check)()?;
    // Reopen the exact scope and verify the root before declaring completion.
    directory
        .list_unaliased(verified_scope)
        .map_err(Halt::Filesystem)?;
    Ok(walk.truncated)
}

struct Walk<'a, F> {
    directory: &'a ConfinedDirectory,
    needle: &'a str,
    matcher: Option<TextSearch>,
    request: &'a Search,
    scope: &'a Path,
    excludes: Vec<Pattern>,
    includes: Vec<Pattern>,
    ignores: Vec<(PathBuf, Vec<Pattern>)>,
    remaining_ignore_bytes: usize,
    deadline: Instant,
    check: F,
    visited: usize,
    remaining_bytes: usize,
    stopped: bool,
    matches: u16,
    truncated: bool,
    emit: &'a mut dyn FnMut(SearchMatch),
}

impl<F: Fn() -> Result<(), Halt>> Walk<'_, F> {
    fn scope_allowed(&mut self) -> Result<bool, Halt> {
        let scope = self.scope;
        // A linked checkout is a repository of its own: the names and ignore
        // rules of the folders around it do not hide its files.
        let checkout = self.enclosing_checkout();
        let local = scope.strip_prefix(&checkout).unwrap_or(scope);
        if local
            .iter()
            .any(|name| name != "." && excluded_name(name.as_bytes(), self.request))
        {
            return Ok(false);
        }
        if scope != Path::new(".") {
            self.directory
                .list_unaliased(scope)
                .map_err(Halt::Filesystem)?;
        }
        let mut path = checkout;
        for name in local.iter().filter(|name| *name != ".") {
            if !self.proceed()? || !self.load_ignore(&path) {
                return Ok(false);
            }
            path.push(name);
            if self.ignored(&path, true) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The innermost folder at or above the scope that a Git worktree's
    /// `.git` file marks, or the workspace itself.
    fn enclosing_checkout(&self) -> PathBuf {
        const MAX_GIT_FILE_BYTES: usize = 8 * 1024;
        self.scope
            .ancestors()
            .filter(|folder| !folder.as_os_str().is_empty() && *folder != Path::new("."))
            .find(|folder| {
                self.directory
                    .read_unaliased(&folder.join(".git"), MAX_GIT_FILE_BYTES)
                    .is_ok_and(|bytes| bytes.starts_with(b"gitdir: "))
            })
            .map(Path::to_owned)
            .unwrap_or_default()
    }

    fn load_ignore(&mut self, path: &Path) -> bool {
        if self.request.mode != SearchMode::Content || !self.request.respect_ignore {
            return true;
        }
        let path = if path == Path::new(".") {
            Path::new("")
        } else {
            path
        };
        let limit = self.remaining_ignore_bytes.min(MAX_IGNORE_FILE_BYTES);
        if limit == 0 {
            self.truncated = true;
            self.stopped = true;
            return false;
        }
        let bytes = match self
            .directory
            .read_unaliased(&path.join(".gitignore"), limit)
        {
            Ok(bytes) => bytes,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) =>
            {
                return true;
            }
            Err(_) => {
                self.remaining_ignore_bytes -= limit;
                self.truncated = true;
                return false;
            }
        };
        self.remaining_ignore_bytes -= bytes.len();
        let allowance = MAX_ACTIVE_IGNORE_PATTERNS
            - self
                .ignores
                .iter()
                .map(|(_, patterns)| patterns.len())
                .sum::<usize>();
        let patterns: Vec<_> = gix::ignore::parse(&bytes, false)
            .take(allowance + 1)
            .map(|(pattern, _, _)| pattern)
            .collect();
        if patterns.len() > allowance
            || patterns
                .iter()
                .any(|pattern| pattern.text.len() > MAX_SEARCH_EXCLUDE_BYTES)
        {
            self.truncated = true;
            return false;
        }
        if !patterns.is_empty() {
            self.ignores.push((path.to_owned(), patterns));
        }
        true
    }

    fn ignored(&self, path: &Path, is_dir: bool) -> bool {
        self.ignores
            .iter()
            .rev()
            .find_map(|(base, patterns)| {
                let local = path.strip_prefix(base).ok()?;
                matching_pattern(patterns, local, is_dir).map(|pattern| !pattern.is_negative())
            })
            .unwrap_or(false)
    }

    fn proceed(&mut self) -> Result<bool, Halt> {
        (self.check)()?;
        if self.visited >= MAX_VISITED_ENTRIES || Instant::now() >= self.deadline {
            self.truncated = true;
            self.stopped = true;
        }
        Ok(!self.stopped)
    }

    fn visit(&mut self, path: &Path, depth: usize) -> Result<(), Halt> {
        let mut listing = match self.directory.list_unaliased(path) {
            Ok(listing) => listing,
            Err(cause) => return self.skip_directory(depth, cause),
        };
        let ancestor_rules = self.ignores.len();
        if !self.load_ignore(path) {
            return Ok(());
        }
        let result = self.visit_entries(path, depth, &mut listing);
        self.ignores.truncate(ancestor_rules);
        result
    }

    fn visit_entries(
        &mut self,
        path: &Path,
        depth: usize,
        listing: &mut cate_foundation::DirectoryListing,
    ) -> Result<(), Halt> {
        while self.proceed()? {
            let page = match listing.next_page(PAGE_ENTRIES, PAGE_NAME_BYTES) {
                Ok(page) => page,
                Err(cause) => return self.skip_directory(depth, cause),
            };
            for entry in page.entries {
                if !self.proceed()? {
                    return Ok(());
                }
                self.visited += 1;
                let name = entry.name.as_bytes();
                if excluded_name(name, self.request) {
                    continue;
                }
                let child = if path == Path::new(".") {
                    Path::new(&entry.name).to_owned()
                } else {
                    path.join(&entry.name)
                };
                let native = child.as_os_str().as_bytes();
                if native.len() > MAX_FILE_PATH_UNITS {
                    self.truncated = true;
                    continue;
                }
                let is_dir = entry.kind == DirectoryEntryKind::Directory;
                let local = child.strip_prefix(self.scope).unwrap_or(&child);
                if matching_pattern(&self.excludes, local, is_dir).is_some()
                    || self.ignored(&child, is_dir)
                {
                    continue;
                }
                if self.request.mode == SearchMode::Path && self.matches_name(name) {
                    match entry.kind {
                        DirectoryEntryKind::Directory => {
                            self.add_match(native, FileEntryKind::Directory, None)
                        }
                        DirectoryEntryKind::File => {
                            self.add_match(native, FileEntryKind::File, None)
                        }
                        _ => (),
                    }
                }
                match entry.kind {
                    DirectoryEntryKind::Directory if depth < MAX_DEPTH => {
                        if self.proceed()? {
                            self.visit(&child, depth + 1)?;
                        }
                    }
                    DirectoryEntryKind::Directory => self.truncated = true,
                    DirectoryEntryKind::File
                        if self.request.mode == SearchMode::Content
                            && (self.includes.is_empty()
                                || matching_pattern(&self.includes, local, false).is_some()) =>
                    {
                        self.scan_file(&child)?
                    }
                    _ => (),
                }
            }
            if page.complete {
                break;
            }
        }
        Ok(())
    }

    fn skip_directory(&mut self, depth: usize, cause: io::Error) -> Result<(), Halt> {
        if depth == 0 {
            return Err(Halt::Filesystem(cause));
        }
        self.truncated = true;
        Ok(())
    }

    fn matches_name(&self, name: &[u8]) -> bool {
        self.needle.is_empty()
            || name.windows(self.needle.len()).any(|part| {
                if self.request.case_sensitive {
                    part == self.needle.as_bytes()
                } else {
                    part.eq_ignore_ascii_case(self.needle.as_bytes())
                }
            })
    }

    fn scan_file(&mut self, path: &Path) -> Result<(), Halt> {
        let limit = self.remaining_bytes.min(MAX_FILE_BYTES);
        if limit == 0 {
            self.truncated = true;
            self.stopped = true;
            return Ok(());
        }
        let bytes = match self.directory.read_unaliased(path, limit) {
            Ok(bytes) => bytes,
            Err(_) => {
                // A failed capture may already have spent its byte allowance.
                self.remaining_bytes -= limit;
                self.truncated = true;
                return Ok(());
            }
        };
        self.remaining_bytes -= bytes.len();
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(());
        };
        if bytes.contains(&0) {
            return Ok(());
        }
        let native = path.as_os_str().as_bytes();
        for (index, line) in text.lines().enumerate() {
            if index.is_multiple_of(128) && !self.proceed()? {
                break;
            }
            let ranges: Vec<_> = match &self.matcher {
                Some(matcher) => matcher.matches(line).collect(),
                None => {
                    let candidate = if self.request.case_sensitive {
                        Cow::Borrowed(line)
                    } else {
                        Cow::Owned(line.to_ascii_lowercase())
                    };
                    candidate
                        .match_indices(self.needle)
                        .map(|(start, matched)| start..start + matched.len())
                        .collect()
                }
            };
            for range in ranges {
                self.add_match(
                    native,
                    FileEntryKind::File,
                    Some(content(index, line, range.start, range.len())),
                );
                if self.stopped {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn add_match(&mut self, path: &[u8], kind: FileEntryKind, content: Option<ContentMatch>) {
        if self.matches == self.request.max_matches {
            self.truncated = true;
            self.stopped = true;
        } else {
            self.matches += 1;
            (self.emit)(SearchMatch {
                path: FilePath::UnixBytes(path.to_vec()),
                kind,
                content,
            });
        }
    }
}

fn matching_pattern<'a>(patterns: &'a [Pattern], path: &Path, is_dir: bool) -> Option<&'a Pattern> {
    let bytes = path.as_os_str().as_bytes();
    let basename = bytes
        .iter()
        .rposition(|byte| *byte == b'/')
        .map(|pos| pos + 1);
    patterns.iter().rev().find(|pattern| {
        pattern.matches_repo_relative_path(
            bytes.into(),
            basename,
            Some(is_dir),
            Case::Sensitive,
            Mode::NO_MATCH_SLASH_LITERAL,
        )
    })
}

fn excluded_name(name: &[u8], request: &Search) -> bool {
    let allows_dot = match request.mode {
        SearchMode::Path => request.query.starts_with('.'),
        SearchMode::Content => !request.respect_ignore,
    };
    (!allows_dot && name.starts_with(b"."))
        || name.eq_ignore_ascii_case(b".git")
        || (request.respect_ignore
            && [
                b".DS_Store".as_slice(),
                b".Trash",
                b"node_modules",
                b"__pycache__",
                b".npm",
                b".cache",
                b".build",
                b".swiftpm",
                b"DerivedData",
                b"Pods",
            ]
            .contains(&name))
}

fn content(index: usize, line: &str, start: usize, length: usize) -> ContentMatch {
    let window_start = line.floor_char_boundary(start.saturating_sub(128));
    let window_end =
        line.floor_char_boundary(line.len().min(window_start + MAX_SEARCH_SNIPPET_BYTES));
    ContentMatch {
        line: (index + 1) as u32,
        snippet: line[window_start..window_end].to_owned(),
        snippet_start: window_start as u32,
        match_start: (start - window_start) as u16,
        match_end: (start + length - window_start) as u16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{cell::Cell, ffi::OsStr, fs, os::unix::fs::symlink};

    fn request(mode: SearchMode, query: &str, max_matches: u16) -> Search {
        Search {
            query: query.into(),
            mode,
            case_sensitive: false,
            max_matches,
            scope: None,
            excludes: vec![],
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        }
    }

    #[test]
    fn search_whole_word_matches_only_at_word_boundaries() {
        let run = TestRun::new().unwrap();
        fs::write(run.root().join("notes"), "food foo caféfoo foo!\n").unwrap();
        let directory = ConfinedDirectory::open(&run.root().canonicalize().unwrap()).unwrap();
        let plain = request(SearchMode::Content, "foo", 16);
        assert_eq!(
            scan(&directory, &plain, || Ok(())).unwrap().matches.len(),
            4
        );

        let mut wire = serde_json::to_value(plain).unwrap();
        wire["wholeWord"] = true.into();
        let whole_word: Search =
            serde_json::from_value(wire).expect("search must admit the whole-word option");
        let matches = scan(&directory, &whole_word, || Ok(())).unwrap().matches;
        let starts: Vec<_> = matches
            .iter()
            .map(|hit| hit.content.as_ref().unwrap().match_start)
            .collect();
        assert_eq!(starts, [5, 18]);
    }

    #[test]
    fn search_switches_between_literal_and_regex_matching() {
        let run = TestRun::new().unwrap();
        fs::write(run.root().join("notes"), "foo[0-9]\nfoo4\nfooZ\n").unwrap();
        let directory = ConfinedDirectory::open(&run.root().canonicalize().unwrap()).unwrap();
        let literal = request(SearchMode::Content, "foo[0-9]", 16);
        let matches = scan(&directory, &literal, || Ok(())).unwrap().matches;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].content.as_ref().unwrap().line, 1);

        let mut wire = serde_json::to_value(literal).unwrap();
        wire["isRegex"] = true.into();
        let regex: Search =
            serde_json::from_value(wire).expect("search must admit the regex option");
        let matches = scan(&directory, &regex, || Ok(())).unwrap().matches;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].content.as_ref().unwrap().line, 2);
    }

    #[test]
    fn search_applies_include_and_exclude_globs_with_project_ignores() {
        let run = TestRun::new().unwrap();
        for path in ["src", "docs", "node_modules", ".git"] {
            fs::create_dir(run.root().join(path)).unwrap();
        }
        for path in [
            "src/keep.ts",
            "docs/guide.md",
            "docs/guide.html",
            "src/skip.test.ts",
            "src/skip.txt",
            "outside.ts",
            "node_modules/packages.ts",
            ".git/config.ts",
        ] {
            fs::write(run.root().join(path), "needle\n").unwrap();
        }
        let directory = ConfinedDirectory::open(&run.root().canonicalize().unwrap()).unwrap();
        let mut wire = serde_json::to_value(request(SearchMode::Content, "needle", 16)).unwrap();
        wire["includes"] = serde_json::json!(["src/*.ts", "docs/*.md"]);
        wire["excludes"] = serde_json::json!(["*.test.ts"]);
        let filtered: Search =
            serde_json::from_value(wire).expect("search must admit multiple include globs");
        assert!(filtered.valid());
        let matches = scan(&directory, &filtered, || Ok(())).unwrap().matches;
        let mut paths: Vec<_> = matches.into_iter().map(|hit| hit.path).collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                FilePath::UnixBytes(b"docs/guide.md".to_vec()),
                FilePath::UnixBytes(b"src/keep.ts".to_vec()),
            ]
        );
    }

    #[test]
    fn blank_excludes_have_no_effect_and_git_remains_excluded() {
        let run = TestRun::new().unwrap();
        fs::create_dir(run.root().join(".git")).unwrap();
        fs::write(run.root().join(".git/config"), "needle\n").unwrap();
        fs::write(run.root().join("notes"), "needle\n").unwrap();
        let directory = ConfinedDirectory::open(&run.root().canonicalize().unwrap()).unwrap();
        let unfiltered = Search {
            respect_ignore: false,
            ..request(SearchMode::Content, "needle", 16)
        };
        let expected = scan(&directory, &unfiltered, || Ok(())).unwrap();
        assert_eq!(expected.matches.len(), 1);
        assert_eq!(
            expected.matches[0].path,
            FilePath::UnixBytes(b"notes".to_vec())
        );

        let blank_filters = Search {
            excludes: vec![String::new(), "  ".into()],
            ..unfiltered
        };
        assert!(blank_filters.valid(), "blank excludes should be ignored");
        assert_eq!(
            scan(&directory, &blank_filters, || Ok(())).unwrap(),
            expected
        );

        let mut wire = serde_json::to_value(blank_filters).unwrap();
        wire["includes"] = serde_json::json!(["  ", ""]);
        let blank_filters: Search =
            serde_json::from_value(wire).expect("search must admit blank include filters");
        assert!(blank_filters.valid(), "blank includes should be ignored");
        assert_eq!(
            scan(&directory, &blank_filters, || Ok(())).unwrap(),
            expected
        );
    }

    #[test]
    #[ignore = "gap: workspace-search-context-lines"]
    fn search_keeps_context_rows_separate_from_highlighted_matches() {
        let run = TestRun::new().unwrap();
        fs::write(run.root().join("notes"), "before\nneedle\nafter\n").unwrap();
        let directory = ConfinedDirectory::open(&run.root().canonicalize().unwrap()).unwrap();
        let request = request(SearchMode::Content, "needle", 16);
        let matches = scan(&directory, &request, || Ok(())).unwrap().matches;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].content.as_ref().unwrap().line, 2);

        let mut wire = serde_json::to_value(request).unwrap();
        wire["contextLines"] = 1.into();
        let with_context: Search =
            serde_json::from_value(wire).expect("search must admit a context-line option");
        let rows = scan(&directory, &with_context, || Ok(())).unwrap().matches;
        let content: Vec<_> = rows
            .iter()
            .map(|row| row.content.as_ref().unwrap())
            .collect();
        assert_eq!(
            content
                .iter()
                .filter(|row| row.match_start < row.match_end)
                .count(),
            1
        );
        let lines: Vec<_> = content
            .iter()
            .map(|row| (row.line, row.snippet.as_str()))
            .collect();
        assert_eq!(lines, [(1, "before"), (2, "needle"), (3, "after")]);
    }

    #[test]
    fn search_keeps_native_paths_line_offsets_and_workspace_boundaries() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        for directory in ["source", ".git", "node_modules"] {
            fs::create_dir(workspace.join(directory)).unwrap();
        }
        let leaf = if cfg!(target_os = "linux") {
            OsStr::from_bytes(b"Notebook-\xff.txt")
        } else {
            OsStr::new("Notebook-é.txt")
        };
        let text = format!("first line\r\n{}Naïve needle\n", "é".repeat(400));
        fs::write(workspace.join("source").join(leaf), text).unwrap();
        fs::write(workspace.join("source/binary"), b"\x00needle").unwrap();
        fs::write(workspace.join(".secret"), b"needle").unwrap();
        fs::write(workspace.join(".git/config"), b"needle").unwrap();
        fs::write(workspace.join("node_modules/index.js"), b"needle").unwrap();
        fs::write(workspace.join("widget.ts"), []).unwrap();
        fs::write(workspace.join("node_modules/widget.js"), []).unwrap();
        fs::write(run.root().join("outside"), b"needle").unwrap();
        symlink(run.root().join("outside"), workspace.join("out-link")).unwrap();
        symlink(".git", workspace.join("git-alias")).unwrap();
        symlink("source", workspace.join("source-alias")).unwrap();
        let directory = ConfinedDirectory::open(&workspace).unwrap();

        let widgets = scan(&directory, &request(SearchMode::Path, "widget", 3), || {
            Ok(())
        })
        .unwrap();
        assert_eq!(
            widgets.matches,
            [SearchMatch {
                path: FilePath::UnixBytes(b"widget.ts".to_vec()),
                kind: FileEntryKind::File,
                content: None,
            }]
        );
        assert!(!widgets.truncated);

        let paths = scan(
            &directory,
            &request(SearchMode::Path, "notebook", 3),
            || Ok(()),
        )
        .unwrap();
        let expected = FilePath::UnixBytes(
            Path::new("source")
                .join(leaf)
                .as_os_str()
                .as_bytes()
                .to_vec(),
        );
        assert_eq!(
            paths.matches,
            [SearchMatch {
                path: expected.clone(),
                kind: FileEntryKind::File,
                content: None
            }]
        );
        assert!(!paths.truncated);
        let folders = scan(&directory, &request(SearchMode::Path, "source", 3), || {
            Ok(())
        })
        .unwrap();
        assert_eq!(
            folders.matches,
            [SearchMatch {
                path: FilePath::UnixBytes(b"source".to_vec()),
                kind: FileEntryKind::Directory,
                content: None,
            }]
        );
        let dotted = scan(&directory, &request(SearchMode::Path, ".", 3), || Ok(())).unwrap();
        assert!(
            dotted
                .matches
                .iter()
                .any(|hit| hit.path == FilePath::UnixBytes(b".secret".to_vec()))
        );
        assert!(
            dotted
                .matches
                .iter()
                .all(|hit| hit.path != FilePath::UnixBytes(b".git".to_vec()))
        );
        let sample = scan(&directory, &request(SearchMode::Path, "", 1), || Ok(())).unwrap();
        assert_eq!(sample.matches.len(), 1);
        assert!(sample.truncated);

        let lines = scan(
            &directory,
            &request(SearchMode::Content, "naïve NEEDLE", 3),
            || Ok(()),
        )
        .unwrap();
        assert!(!lines.truncated);
        assert_eq!(lines.matches.len(), 1);
        let found = &lines.matches[0];
        assert_eq!(found.path, expected);
        let range = found.content.as_ref().unwrap();
        assert_eq!(range.line, 2);
        assert!(range.snippet_start > 0);
        assert_eq!(
            &range.snippet[usize::from(range.match_start)..usize::from(range.match_end)],
            "Naïve needle"
        );
        assert_eq!(range.snippet_start + u32::from(range.match_start), 800);

        let all = scan(
            &directory,
            &request(SearchMode::Content, "needle", 3),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(all.matches.len(), 1);
        assert!(directory.list_unaliased(Path::new("source-alias")).is_err());
        assert!(
            directory
                .read_unaliased(&Path::new("source-alias").join(leaf), 1024)
                .is_err()
        );
        assert!(
            directory
                .read_unaliased(Path::new("out-link"), 1024)
                .is_err()
        );
    }

    #[test]
    fn scoped_search_applies_globs_and_local_ignore_rules_without_following_aliases() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().canonicalize().unwrap();
        for path in ["src/sub/node_modules", "blocked", ".git"] {
            fs::create_dir_all(workspace.join(path)).unwrap();
        }
        fs::write(workspace.join(".gitignore"), "shared.txt\n/blocked/\n").unwrap();
        fs::write(
            workspace.join("src/sub/.gitignore"),
            "!shared.txt\nlocal.txt\n",
        )
        .unwrap();
        for path in [
            "outside.txt",
            "blocked/block.txt",
            ".git/config",
            "src/shared.txt",
            "src/sub/shared.txt",
            "src/sub/local.txt",
            "src/sub/generated.txt",
            "src/sub/skip.tmp",
            "src/sub/.hidden",
            "src/sub/node_modules/dependency.txt",
        ] {
            fs::write(workspace.join(path), "needle\n").unwrap();
        }
        symlink("src", workspace.join("alias")).unwrap();
        let directory = ConfinedDirectory::open(&workspace).unwrap();
        let scoped = Search {
            scope: Some(FilePath::Utf8("src".into())),
            excludes: vec!["/sub/generated.txt".into(), "*.tmp".into()],
            ..request(SearchMode::Content, "needle", 12)
        };
        let result = scan(&directory, &scoped, || Ok(())).unwrap();
        assert!(!result.truncated);
        assert_eq!(result.matches.len(), 1);
        assert_eq!(
            result.matches[0].path,
            FilePath::UnixBytes(b"src/sub/shared.txt".to_vec())
        );

        let no_ignore = scan(
            &directory,
            &Search {
                respect_ignore: false,
                ..scoped.clone()
            },
            || Ok(()),
        )
        .unwrap();
        let mut paths: Vec<_> = no_ignore.matches.into_iter().map(|hit| hit.path).collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                FilePath::UnixBytes(b"src/shared.txt".to_vec()),
                FilePath::UnixBytes(b"src/sub/.hidden".to_vec()),
                FilePath::UnixBytes(b"src/sub/local.txt".to_vec()),
                FilePath::UnixBytes(b"src/sub/node_modules/dependency.txt".to_vec()),
                FilePath::UnixBytes(b"src/sub/shared.txt".to_vec()),
            ]
        );

        let rooted = scan(
            &directory,
            &request(SearchMode::Content, "needle", 12),
            || Ok(()),
        )
        .unwrap();
        assert!(rooted.matches.iter().all(|hit| {
            hit.path != FilePath::UnixBytes(b"blocked/block.txt".to_vec())
                && hit.path != FilePath::UnixBytes(b"src/shared.txt".to_vec())
        }));
        for path in ["blocked", ".git"] {
            let found = scan(
                &directory,
                &Search {
                    scope: Some(FilePath::Utf8(path.into())),
                    respect_ignore: path != ".git",
                    ..scoped.clone()
                },
                || Ok(()),
            )
            .unwrap();
            assert!(found.matches.is_empty());
            assert!(!found.truncated);
        }
        let aliased = scan(
            &directory,
            &Search {
                scope: Some(FilePath::Utf8("alias/sub".into())),
                ..scoped
            },
            || Ok(()),
        );
        assert!(matches!(aliased, Err(Halt::Filesystem(_))));
    }

    #[test]
    fn a_search_in_a_linked_checkout_follows_only_that_checkouts_ignore_rules() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().canonicalize().unwrap();
        let checkout = ".cate/worktrees/feature";
        fs::create_dir_all(workspace.join(checkout).join("src")).unwrap();
        fs::create_dir_all(workspace.join(".cate/other")).unwrap();
        fs::write(workspace.join(".gitignore"), ".cate/\n").unwrap();
        for (path, text) in [
            ("main.txt", "needle\n"),
            (".cate/other/state.txt", "needle\n"),
            (".cate/worktrees/feature/.git", "gitdir: /elsewhere\n"),
            (".cate/worktrees/feature/.gitignore", "local.txt\n"),
            (".cate/worktrees/feature/local.txt", "needle\n"),
            (".cate/worktrees/feature/.hidden", "needle\n"),
            (".cate/worktrees/feature/src/file.txt", "needle\n"),
        ] {
            fs::write(workspace.join(path), text).unwrap();
        }
        let directory = ConfinedDirectory::open(&workspace).unwrap();
        let found = |mode, query: &str, scope: Option<&str>| -> Vec<FilePath> {
            let search = Search {
                scope: scope.map(|scope| FilePath::Utf8(scope.into())),
                ..request(mode, query, 8)
            };
            let result = scan(&directory, &search, || Ok(())).unwrap();
            assert!(!result.truncated);
            result.matches.into_iter().map(|hit| hit.path).collect()
        };
        let file = FilePath::UnixBytes(b".cate/worktrees/feature/src/file.txt".to_vec());
        for scope in [checkout, ".cate/worktrees/feature/src"] {
            assert_eq!(
                found(SearchMode::Content, "needle", Some(scope)),
                std::slice::from_ref(&file)
            );
            assert_eq!(
                found(SearchMode::Path, "file", Some(scope)),
                std::slice::from_ref(&file)
            );
        }
        // Other hidden folders stay hidden, and so does the checkout from the
        // workspace itself.
        assert!(found(SearchMode::Content, "needle", Some(".cate/other")).is_empty());
        assert_eq!(
            found(SearchMode::Content, "needle", None),
            [FilePath::UnixBytes(b"main.txt".to_vec())]
        );
    }

    #[test]
    fn legacy_literal_search_keeps_a_flag_like_query_within_its_selected_root() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().canonicalize().unwrap();
        fs::create_dir(workspace.join("chosen")).unwrap();
        fs::write(
            workspace.join("chosen/input.txt"),
            "prefix\n-Flag.[0] -Flag.x -flag.[0]\n",
        )
        .unwrap();
        fs::write(workspace.join("another.txt"), "-Flag.[0]\n").unwrap();
        let directory = ConfinedDirectory::open(&workspace).unwrap();
        let query = Search {
            scope: Some(FilePath::Utf8("chosen".into())),
            ..request(SearchMode::Content, "-Flag.[0]", 8)
        };
        assert!(query.valid());
        let seen = |query: &Search| {
            let result = scan(&directory, query, || Ok(())).unwrap();
            assert!(!result.truncated);
            result
                .matches
                .iter()
                .map(|hit| {
                    assert_eq!(hit.path, FilePath::UnixBytes(b"chosen/input.txt".to_vec()));
                    let hit = hit.content.as_ref().unwrap();
                    assert_eq!(hit.line, 2);
                    hit.snippet[usize::from(hit.match_start)..usize::from(hit.match_end)].to_owned()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(seen(&query), ["-Flag.[0]", "-flag.[0]"]);
        assert_eq!(
            seen(&Search {
                case_sensitive: true,
                ..query
            }),
            ["-Flag.[0]"]
        );
    }

    #[test]
    fn search_bounds_results_and_stops_when_a_running_request_is_cancelled() {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().canonicalize().unwrap();
        fs::write(workspace.join("notes"), b"needle and needle\n").unwrap();
        let directory = ConfinedDirectory::open(&workspace).unwrap();
        let bounded = scan(
            &directory,
            &request(SearchMode::Content, "needle", 1),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(bounded.matches.len(), 1);
        assert!(bounded.truncated);
        let complete = scan(
            &directory,
            &request(SearchMode::Content, "needle", 2),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(complete.matches.len(), 2);
        assert!(!complete.truncated);

        let checks = Cell::new(0);
        let result = scan(
            &directory,
            &request(SearchMode::Content, "needle", 3),
            || {
                checks.set(checks.get() + 1);
                if checks.get() == 5 {
                    Err(Halt::Cancelled)
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(result, Err(Halt::Cancelled)));
    }
}
