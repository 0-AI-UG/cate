use cate_client::{ReviewDiffRows, ReviewDiffRowsError};
use cate_protocol::repository_rpc::{
    DiffHunk, DiffSide, FileDiff, MAX_DIFF_HUNKS, comparison_line_chars,
};
use gix_imara_diff::{Algorithm, Diff, InternedInput};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, DispatchPhase, Element, ElementId, Entity,
    GlobalElementId, HitboxBehavior, InspectorElementId, IntoElement, LayoutId, ListOffset,
    ListState, ParentElement, Pixels, ScrollEvent, Style, Styled, Window,
    component::diff::{Diff as DiffView, DiffFile, DiffState},
    div, point, px, relative, size,
};
use std::fmt::Write;

const INVALID_DIFF: &str = "This diff could not be displayed";

/// A diff at its full height inside the list of changed files. Only the part in
/// view is laid out, so a diff of any length costs one screen of rows. The
/// outer list does all vertical scrolling.
pub(super) struct InlineDiff {
    state: Entity<DiffState>,
    outer: ListState,
    view: Option<DiffView>,
}

impl InlineDiff {
    pub fn new(state: &Entity<DiffState>, outer: &ListState, view: DiffView) -> Self {
        Self {
            state: state.clone(),
            outer: outer.clone(),
            view: Some(view),
        }
    }
}

impl IntoElement for InlineDiff {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for InlineDiff {
    type RequestLayoutState = Pixels;
    type PrepaintState = Option<(AnyElement, gpui_kit::Hitbox)>;

    fn id(&self) -> Option<ElementId> {
        Some(("inline-diff", self.state.entity_id()).into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Pixels) {
        let height = self.state.read(cx).content_height(window, cx);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = height.into();
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), height)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        height: &mut Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let shown = bounds.intersect(&window.content_mask().bounds);
        if shown.size.height <= px(0.) || shown.size.width <= px(0.) {
            return None;
        }
        // Where this element left the diff when it was drawn last.
        let id = id.expect("the diff has an id");
        let left = window.with_element_state(id, |left: Option<Option<ListOffset>>, _| {
            let left = left.flatten();
            (left, left)
        });
        let state = self.state.read(cx);
        if left.is_some_and(|left| left != state.scroll_position()) {
            // A key moved the diff. The outer list is being laid out now and
            // follows in the next frame.
            let last = (*height - shown.size.height).max(px(0.));
            let moved = state.scroll_top().min(last) - (shown.top() - bounds.top());
            if moved.abs() >= px(1.) {
                let outer = self.outer.clone();
                window.on_next_frame(move |window, _| {
                    outer.scroll_by(moved);
                    window.refresh();
                });
            }
        }
        state.set_scroll_top(shown.top() - bounds.top());

        let hitbox = window.insert_hitbox(shown, HitboxBehavior::Normal);
        let view = self.view.take()?;
        let mut view = div().size_full().child(view.size_full()).into_any_element();
        view.layout_as_root(
            size(
                AvailableSpace::Definite(shown.size.width),
                AvailableSpace::Definite(shown.size.height),
            ),
            window,
            cx,
        );
        view.prepaint_at(shown.origin, window, cx);

        let state = self.state.read(cx);
        let position = state.scroll_position();
        window.with_element_state(id, |_: Option<Option<ListOffset>>, _| ((), Some(position)));
        // Rows drawn for the first time replaced the height of one code line.
        if (state.content_height(window, cx) - *height).abs() >= px(1.) {
            window.request_animation_frame();
        }
        Some((view, hitbox))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Pixels,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((view, hitbox)) = painted else {
            return;
        };
        let (outer, hitbox) = (self.outer.clone(), hitbox.clone());
        let line_height = window.line_height();
        let current = window.current_view();
        // Before the rows below take the wheel for themselves.
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                return;
            }
            let delta = event.delta.pixel_delta(line_height);
            if delta.y.abs() <= delta.x.abs() {
                return;
            }
            let end = outer.max_offset_for_scrollbar().y;
            let top = -outer.scroll_px_offset_for_scrollbar().y;
            outer.set_offset_from_scrollbar(point(px(0.), -(top - delta.y).clamp(px(0.), end)));
            cx.stop_propagation();
            cx.notify(current);
        });
        view.paint(window, cx);
    }
}

pub(super) fn prepare(
    diff: &FileDiff,
    ignore_whitespace: bool,
) -> Result<Option<DiffFile>, &'static str> {
    let Some(patch) = patch(diff, ignore_whitespace)? else {
        return Ok(None);
    };
    parse(&patch).map(Some)
}

fn parse(patch: &str) -> Result<DiffFile, &'static str> {
    let mut files = DiffFile::parse(patch)
        .map_err(|_| INVALID_DIFF)?
        .into_iter();
    let file = files.next().ok_or(INVALID_DIFF)?;
    if files.next().is_some() {
        return Err(INVALID_DIFF);
    }
    Ok(file)
}

/// A diff beyond the limits of an ordinary reply, prepared off the UI thread.
pub(super) struct LargeDiff {
    pub file: Result<Option<DiffFile>, &'static str>,
    /// Electron shows such a diff only after "Load large diff".
    pub deferred: bool,
}

/// Electron's limits for a diff that shows by itself.
const SHOWN_LINES: u64 = 20_000;
const SHOWN_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn prepare_large(old: DiffSide, new: DiffSide, ignore_whitespace: bool) -> LargeDiff {
    let diff = FileDiff {
        old,
        new,
        hunks: Some(Vec::new()),
    };
    if !matches!(diff.old, DiffSide::Missing | DiffSide::Text { .. })
        || !matches!(diff.new, DiffSide::Missing | DiffSide::Text { .. })
    {
        return LargeDiff {
            file: Err(unavailable_diff_label(&diff.old, &diff.new)),
            deferred: false,
        };
    }
    let input = InternedInput::new(text(&diff.old), text(&diff.new));
    let mut changes = Diff::compute(Algorithm::Histogram, &input);
    changes.postprocess_lines(&input);
    let hunks = changes
        .hunks()
        .map(|hunk| DiffHunk {
            old_start: hunk.before.start,
            old_end: hunk.before.end,
            new_start: hunk.after.start,
            new_end: hunk.after.end,
        })
        .collect();
    let diff = FileDiff {
        hunks: Some(hunks),
        ..diff
    };
    let patch = if ignore_whitespace {
        whitespace_patch(&diff, usize::MAX)
    } else if changes.hunks().next().is_none() {
        Ok(None)
    } else {
        whole_patch(&diff).map(Some)
    };
    let changed = u64::from(changes.count_additions()) + u64::from(changes.count_removals());
    let deferred = changed > SHOWN_LINES || changed_bytes(&diff) > SHOWN_BYTES;
    LargeDiff {
        file: patch.and_then(|patch| patch.as_deref().map(parse).transpose()),
        deferred,
    }
}

fn changed_bytes(diff: &FileDiff) -> usize {
    let bytes = |side: &DiffSide, range: fn(&DiffHunk) -> (u32, u32)| {
        let mut lines = text(side).split_inclusive('\n');
        let mut position = 0;
        diff.hunks
            .iter()
            .flatten()
            .map(|hunk| {
                let (start, end) = range(hunk);
                let skipped = (start - position) as usize;
                position = end;
                lines
                    .by_ref()
                    .skip(skipped)
                    .take((end - start) as usize)
                    .map(str::len)
                    .sum::<usize>()
            })
            .sum::<usize>()
    };
    bytes(&diff.old, |hunk| (hunk.old_start, hunk.old_end))
        + bytes(&diff.new, |hunk| (hunk.new_start, hunk.new_end))
}

fn patch(diff: &FileDiff, ignore_whitespace: bool) -> Result<Option<String>, &'static str> {
    let rows = ReviewDiffRows::new(diff).map_err(|error| match error {
        ReviewDiffRowsError::InvalidDiff => INVALID_DIFF,
        ReviewDiffRowsError::Unavailable { old, new } => unavailable_diff_label(old, new),
    })?;
    if rows.total_rows() == 0 {
        return Ok(None);
    }
    if ignore_whitespace {
        return whitespace_patch(diff, MAX_DIFF_HUNKS);
    }
    whole_patch(diff).map(Some)
}

fn whole_patch(diff: &FileDiff) -> Result<String, &'static str> {
    let mut patch = patch_header(diff);
    let mut old = text(&diff.old).split_inclusive('\n');
    let mut new = text(&diff.new).split_inclusive('\n');
    write_hunk_header(
        &mut patch,
        (0, 0),
        (old.clone().count(), new.clone().count()),
    );
    let mut previous_old = 0;
    for hunk in diff.hunks.as_deref().ok_or(INVALID_DIFF)? {
        let common = hunk.old_start as usize - previous_old;
        for (line, _) in old.by_ref().zip(new.by_ref()).take(common) {
            line_to_patch(&mut patch, ' ', line);
        }
        for line in old.by_ref().take((hunk.old_end - hunk.old_start) as usize) {
            line_to_patch(&mut patch, '-', line);
        }
        for line in new.by_ref().take((hunk.new_end - hunk.new_start) as usize) {
            line_to_patch(&mut patch, '+', line);
        }
        previous_old = hunk.old_end as usize;
    }
    for line in old {
        line_to_patch(&mut patch, ' ', line);
    }
    Ok(patch)
}

fn patch_header(diff: &FileDiff) -> String {
    let (old_path, new_path) = (
        if diff.old == DiffSide::Missing {
            "/dev/null"
        } else {
            "a/repository-file"
        },
        if diff.new == DiffSide::Missing {
            "/dev/null"
        } else {
            "b/repository-file"
        },
    );
    // Fixed parser paths keep native path bytes out of the patch language.
    format!("--- {old_path}\n+++ {new_path}\n")
}

fn write_hunk_header(
    patch: &mut String,
    (old_start, new_start): (usize, usize),
    (old_end, new_end): (usize, usize),
) {
    let (old_count, new_count) = (old_end - old_start, new_end - new_start);
    let _ = writeln!(
        patch,
        "@@ -{},{old_count} +{},{new_count} @@",
        old_start + usize::from(old_count != 0),
        new_start + usize::from(new_count != 0),
    );
}

fn whitespace_patch(diff: &FileDiff, limit: usize) -> Result<Option<String>, &'static str> {
    let old: Vec<_> = text(&diff.old).split_inclusive('\n').collect();
    let new: Vec<_> = text(&diff.new).split_inclusive('\n').collect();
    let normalized_old = whitespace_keys(&old);
    let normalized_new = whitespace_keys(&new);
    if normalized_old == normalized_new {
        return Ok(None);
    }
    let input = InternedInput::new(normalized_old.as_str(), normalized_new.as_str());
    let mut changes = Diff::compute(Algorithm::Histogram, &input);
    changes.postprocess_lines(&input);

    let mut patch = patch_header(diff);
    let mut hunk = DisplayHunk::default();
    for (index, change) in changes.hunks().enumerate() {
        if index == limit {
            return Err("The whitespace comparison exceeds the changed range limit");
        }
        let start = (change.before.start as usize, change.after.start as usize);
        hunk.append_context(&old, &new, start, &mut patch);
        let end = (change.before.end as usize, change.after.end as usize);
        for line in &old[start.0..end.0] {
            line_to_patch(&mut hunk.body, '-', line);
        }
        for line in &new[start.1..end.1] {
            line_to_patch(&mut hunk.body, '+', line);
        }
        hunk.position = end;
        hunk.changed = true;
    }
    hunk.append_context(&old, &new, (old.len(), new.len()), &mut patch);
    hunk.flush(&mut patch);
    Ok(Some(patch))
}

fn whitespace_keys(lines: &[&str]) -> String {
    let mut keys = String::new();
    for line in lines {
        keys.extend(comparison_line_chars(line));
        keys.push('\n');
    }
    keys
}

#[derive(Default)]
struct DisplayHunk {
    start: (usize, usize),
    position: (usize, usize),
    body: String,
    changed: bool,
}

impl DisplayHunk {
    fn append_context(
        &mut self,
        old: &[&str],
        new: &[&str],
        end: (usize, usize),
        patch: &mut String,
    ) {
        for (old_line, new_line) in old[self.position.0..end.0]
            .iter()
            .zip(&new[self.position.1..end.1])
        {
            if old_line == new_line {
                line_to_patch(&mut self.body, ' ', old_line);
            } else {
                // Unified context has one source string for both sides. Leave a gap
                // when their original lines differ and retain the true line numbers.
                self.flush(patch);
                self.start = (self.position.0 + 1, self.position.1 + 1);
            }
            self.position.0 += 1;
            self.position.1 += 1;
        }
    }

    fn flush(&mut self, patch: &mut String) {
        if self.changed {
            write_hunk_header(patch, self.start, self.position);
            patch.push_str(&self.body);
        }
        self.changed = false;
        self.body.clear();
    }
}

fn text(side: &DiffSide) -> &str {
    match side {
        DiffSide::Text { text } => text,
        _ => "",
    }
}

fn line_to_patch(patch: &mut String, prefix: char, line: &str) {
    let _ = write!(patch, "{prefix}{line}");
    if !line.ends_with('\n') {
        patch.push_str("\n\\ No newline at end of file\n");
    }
}

fn unavailable_diff_label(old: &DiffSide, new: &DiffSide) -> &'static str {
    match (old, new) {
        (DiffSide::TooLarge, _) | (_, DiffSide::TooLarge) => "A file exceeds the diff size limit",
        (DiffSide::Binary, _) | (_, DiffSide::Binary) => "Binary diff unavailable",
        (DiffSide::Unsupported, _) | (_, DiffSide::Unsupported) => {
            "This file type has no text diff"
        }
        _ => "The comparison exceeds the changed range limit",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::diff::DiffFileStatus;

    #[test]
    fn a_large_diff_loads_by_itself_up_to_electrons_limits() {
        let text = |lines: u32| DiffSide::Text {
            text: (0..lines).map(|line| format!("line {line}\n")).collect(),
        };
        let small = prepare_large(text(19_000), text(19_010), false);
        assert!(!small.deferred);
        assert!(small.file.unwrap().is_some());
        let same = prepare_large(text(19_000), text(19_000), false);
        assert!(same.file.unwrap().is_none());

        let many_lines = prepare_large(DiffSide::Missing, text(20_001), false);
        assert!(many_lines.deferred);
        assert!(many_lines.file.unwrap().is_some());
        let long_line = DiffSide::Text {
            text: "x".repeat(SHOWN_BYTES + 1),
        };
        assert!(prepare_large(long_line, DiffSide::Missing, false).deferred);

        // More separate changes than an ordinary reply carries.
        let every_other = DiffSide::Text {
            text: (0..4_000)
                .map(|line| {
                    if line % 2 == 0 {
                        format!("line {line}\n")
                    } else {
                        format!("other {line}\n")
                    }
                })
                .collect(),
        };
        for ignore_whitespace in [false, true] {
            let file = prepare_large(text(4_000), every_other.clone(), ignore_whitespace).file;
            assert!(file.unwrap().is_some());
        }
        assert!(
            prepare_large(DiffSide::Binary, text(1), false)
                .file
                .is_err()
        );
    }

    #[test]
    fn repository_diff_viewer_keeps_unicode_line_order_and_final_newline_markers() {
        let diff = FileDiff {
            old: DiffSide::Text {
                text: "steady\r\n--- café".into(),
            },
            new: DiffSide::Text {
                text: "steady\r\n+++ tea\nlast".into(),
            },
            hunks: Some(vec![DiffHunk {
                old_start: 1,
                old_end: 2,
                new_start: 1,
                new_end: 3,
            }]),
        };
        assert!(patch(&diff, false).unwrap().unwrap().ends_with(
            " steady\r\n---- café\n\\ No newline at end of file\n++++ tea\n+last\n\\ No newline at end of file\n"
        ));
        let file = prepare(&diff, false).unwrap().unwrap();
        assert_eq!((file.additions(), file.deletions()), (2, 1));
    }

    #[test]
    fn repository_diff_viewer_preserves_missing_sides_and_rejects_bad_ranges() {
        let mut diff = FileDiff {
            old: DiffSide::Missing,
            new: DiffSide::Text {
                text: "added\n".into(),
            },
            hunks: Some(vec![DiffHunk {
                old_start: 0,
                old_end: 0,
                new_start: 0,
                new_end: 1,
            }]),
        };
        assert_eq!(
            prepare(&diff, false).unwrap().unwrap().status(),
            DiffFileStatus::Added
        );
        assert_eq!(
            prepare(&diff, true).unwrap().unwrap().status(),
            DiffFileStatus::Added
        );
        diff.hunks.as_mut().unwrap()[0].new_end = 2;
        assert!(prepare(&diff, false).is_err());
        assert!(prepare(&diff, true).is_err());
        diff.new = DiffSide::Binary;
        assert!(matches!(
            prepare(&diff, false),
            Err("Binary diff unavailable")
        ));
        assert!(matches!(
            prepare(&diff, true),
            Err("Binary diff unavailable")
        ));
    }

    #[test]
    fn repository_diff_ignore_whitespace_retains_original_text_and_line_numbers() {
        let diff = FileDiff {
            old: DiffSide::Text {
                text: " a \n \tb\nsame\nold café".into(),
            },
            new: DiffSide::Text {
                text: "a\nextra\nb\nsame\nnew café\n".into(),
            },
            hunks: Some(vec![DiffHunk {
                old_start: 0,
                old_end: 4,
                new_start: 0,
                new_end: 5,
            }]),
        };
        let file = prepare(&diff, true).unwrap().unwrap();
        assert_eq!((file.additions(), file.deletions()), (2, 1));
        assert!(patch(&diff, true).unwrap().unwrap().ends_with(
            "@@ -1,0 +2,1 @@\n+extra\n@@ -3,2 +4,2 @@\n same\n-old café\n\\ No newline at end of file\n+new café\n"
        ));
        let file = prepare(&diff, false).unwrap().unwrap();
        assert_eq!((file.additions(), file.deletions()), (5, 4));
    }

    #[test]
    fn repository_diff_ignore_whitespace_keeps_git_line_boundaries_and_non_ascii_spaces() {
        let mut diff = FileDiff {
            old: DiffSide::Text {
                text: " a b\r\n".into(),
            },
            new: DiffSide::Text {
                text: "ab\t".into(),
            },
            hunks: Some(vec![DiffHunk {
                old_start: 0,
                old_end: 1,
                new_start: 0,
                new_end: 1,
            }]),
        };
        assert!(prepare(&diff, true).unwrap().is_none());

        diff.new = DiffSide::Text {
            text: "a\u{a0}b".into(),
        };
        assert!(prepare(&diff, true).unwrap().is_some());

        diff.new = DiffSide::Text {
            text: "ab\n \n".into(),
        };
        diff.hunks.as_mut().unwrap()[0].new_end = 2;
        let file = prepare(&diff, true).unwrap().unwrap();
        assert_eq!((file.additions(), file.deletions()), (1, 0));
    }
}
