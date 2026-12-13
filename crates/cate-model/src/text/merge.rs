use std::{collections::HashMap, hash::Hash, ops::Range};

const MAX_LINES: usize = 64 * 1024;
const MAX_DIFF_CELLS: usize = 2 * 1024 * 1024;
const MAX_SCALAR_DIFF: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMergeError {
    Overlap,
    Limit,
}

#[derive(PartialEq, Eq)]
struct Change<'a> {
    base: Range<usize>,
    replacement: &'a str,
}

fn lines(text: &str) -> Vec<(usize, &str)> {
    let mut offset = 0;
    text.split_inclusive('\n')
        .map(|line| {
            let start = offset;
            offset += line.len();
            (start, line)
        })
        .collect()
}

fn line_changes<'a>(
    base: &str,
    before: &[(usize, &str)],
    edited: &'a str,
) -> Result<Vec<Change<'a>>, TextMergeError> {
    let mut remaining = MAX_DIFF_CELLS;
    changes(base, before, edited, &lines(edited), &mut remaining)
}

fn changes<'a, T: Copy + Eq + Hash>(
    base: &str,
    before: &[(usize, T)],
    edited: &'a str,
    after: &[(usize, T)],
    remaining: &mut usize,
) -> Result<Vec<Change<'a>>, TextMergeError> {
    let prefix = before
        .iter()
        .zip(after)
        .take_while(|(a, b)| a.1 == b.1)
        .count();
    let suffix = before[prefix..]
        .iter()
        .rev()
        .zip(after[prefix..].iter().rev())
        .take_while(|(a, b)| a.1 == b.1)
        .count();
    let old = &before[prefix..before.len() - suffix];
    let new = &after[prefix..after.len() - suffix];
    let width = new.len() + 1;
    let cells = (old.len() + 1)
        .checked_mul(width)
        .filter(|&cells| cells <= *remaining)
        .ok_or(TextMergeError::Limit)?;
    *remaining -= cells;
    // Intern tokens once so the bounded LCS table compares integers, even for
    // long lines with shared prefixes.
    let mut ids = HashMap::new();
    let mut intern = |&(_, token)| {
        let id = ids.len();
        *ids.entry(token).or_insert(id)
    };
    let old: Vec<_> = old.iter().map(&mut intern).collect();
    let new: Vec<_> = new.iter().map(intern).collect();
    let mut lcs = vec![0u32; cells];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let at = i * width + j;
            lcs[at] = if old[i] == new[j] {
                1 + lcs[at + width + 1]
            } else {
                lcs[at + width].max(lcs[at + 1])
            };
        }
    }

    let offset = |tokens: &[(usize, T)], index: usize, end: usize| {
        tokens.get(prefix + index).map_or(end, |token| token.0)
    };
    let (mut i, mut j) = (0, 0);
    let mut changes = Vec::new();
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            i += 1;
            j += 1;
            continue;
        }
        let (start, replacement) = (i, j);
        while i < old.len() || j < new.len() {
            if i < old.len() && j < new.len() && old[i] == new[j] {
                break;
            }
            let at = i * width + j;
            if i < old.len() && (j == new.len() || lcs[at + width] >= lcs[at + 1]) {
                i += 1;
            } else {
                j += 1;
            }
        }
        changes.push(Change {
            base: offset(before, start, base.len())..offset(before, i, base.len()),
            replacement: &edited
                [offset(after, replacement, edited.len())..offset(after, j, edited.len())],
        });
    }
    Ok(changes)
}

/// Return the smallest single replacement between two UTF-8 strings.
pub fn text_splice<'a>(old: &str, new: &'a str) -> (usize, usize, &'a str) {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(character, _)| character.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(character, _)| character.len_utf8())
        .sum();
    (
        prefix,
        old.len() - prefix - suffix,
        &new[prefix..new.len() - suffix],
    )
}

/// The separate replacements that turn `old` into `new`, in order and without
/// overlap. Changed lines are narrowed to their changed words, so that two
/// distant edits do not become one that spans the text between them.
pub fn text_edits<'a>(old: &str, new: &'a str) -> Vec<(Range<usize>, &'a str)> {
    let splice = |base: Range<usize>, replacement: &'a str| {
        let (prefix, deleted, inserted) = text_splice(&old[base.clone()], replacement);
        let start = base.start + prefix;
        (start..start + deleted, inserted)
    };
    let whole = splice(0..old.len(), new);
    if whole.0.is_empty() || whole.1.is_empty() {
        return Vec::from_iter((!whole.0.is_empty() || !whole.1.is_empty()).then_some(whole));
    }
    let mut remaining = MAX_DIFF_CELLS;
    let bounded = |text: &str| text.split_inclusive('\n').take(MAX_LINES + 1).count() <= MAX_LINES;
    let lines_changed = (bounded(old) && bounded(new))
        .then(|| changes(old, &lines(old), new, &lines(new), &mut remaining).ok())
        .flatten();
    let Some(lines_changed) = lines_changed else {
        return vec![whole];
    };
    let mut edits = Vec::new();
    for change in lines_changed {
        let removed = &old[change.base.clone()];
        match changes(
            removed,
            &words(removed),
            change.replacement,
            &words(change.replacement),
            &mut remaining,
        ) {
            Ok(narrowed) => edits.extend(narrowed.into_iter().map(|edit| {
                let start = change.base.start;
                splice(
                    start + edit.base.start..start + edit.base.end,
                    edit.replacement,
                )
            })),
            Err(_) => edits.push(splice(change.base, change.replacement)),
        }
    }
    edits.retain(|(range, inserted)| !range.is_empty() || !inserted.is_empty());
    edits
}

/// Runs of letters and digits, runs of white space, and single other characters.
fn words(text: &str) -> Vec<(usize, &str)> {
    let kind = |character: char| {
        if character.is_alphanumeric() || character == '_' {
            1
        } else if character.is_whitespace() {
            2
        } else {
            0
        }
    };
    let mut words: Vec<(usize, &str)> = Vec::new();
    let mut last = 0;
    for (at, character) in text.char_indices() {
        let end = at + character.len_utf8();
        let current = kind(character);
        match words.last_mut() {
            Some((start, word)) if current != 0 && current == last => *word = &text[*start..end],
            _ => words.push((at, &text[at..end])),
        }
        last = current;
    }
    words
}

/// Carry the edits `base` to `mine` over to `theirs`, another successor of
/// `base`. Nobody's insertion is dropped, and text that either side deleted
/// stays deleted. At one place their insertion comes first.
pub fn rebase_text(base: &str, mine: &str, theirs: &str) -> String {
    if base == theirs {
        return mine.to_owned();
    }
    let edits = [text_edits(base, theirs), text_edits(base, mine)];
    let mut stops: Vec<usize> = edits
        .iter()
        .flatten()
        .flat_map(|(range, _)| [range.start, range.end])
        .chain([0, base.len()])
        .collect();
    stops.sort_unstable();
    stops.dedup();
    let mut result = String::with_capacity(mine.len().max(theirs.len()));
    let mut next = [0, 0];
    for (index, &at) in stops.iter().enumerate() {
        let mut kept = true;
        for (edits, next) in edits.iter().zip(&mut next) {
            while let Some((range, inserted)) = edits.get(*next)
                && range.start == at
            {
                result.push_str(inserted);
                *next += 1;
            }
            kept &= !next
                .checked_sub(1)
                .is_some_and(|last| edits[last].0.contains(&at));
        }
        if let Some(&end) = stops.get(index + 1).filter(|_| kept) {
            result.push_str(&base[at..end]);
        }
    }
    result
}

/// Map an ordered UTF-8 selection from one observed capture to the next.
/// Large changes fall back to their common prefix and suffix.
pub fn rebase_text_selection(mut selection: Range<usize>, old: &str, new: &str) -> Range<usize> {
    if old == new {
        return selection;
    }
    let mut remaining = MAX_DIFF_CELLS;
    let line_changes = if [old, new]
        .iter()
        .all(|text| text.split_inclusive('\n').take(MAX_LINES + 1).count() <= MAX_LINES)
    {
        changes(old, &lines(old), new, &lines(new), &mut remaining).ok()
    } else {
        None
    };
    let line_changes = line_changes.unwrap_or_else(|| {
        vec![Change {
            base: 0..old.len(),
            replacement: new,
        }]
    });
    for change in line_changes.into_iter().rev() {
        let (prefix, deleted, inserted) =
            text_splice(&old[change.base.clone()], change.replacement);
        let start = change.base.start + prefix;
        let removed = &old[start..start + deleted];
        if !removed.is_empty() && !inserted.is_empty() && remaining > 0 {
            let before: Vec<_> = removed.char_indices().take(MAX_SCALAR_DIFF + 1).collect();
            let after: Vec<_> = inserted.char_indices().take(MAX_SCALAR_DIFF + 1).collect();
            if before.len() <= MAX_SCALAR_DIFF
                && after.len() <= MAX_SCALAR_DIFF
                && let Ok(refined) = changes(removed, &before, inserted, &after, &mut remaining)
            {
                for edit in refined.into_iter().rev() {
                    selection = rebase_splice(
                        selection,
                        start + edit.base.start,
                        edit.base.len(),
                        edit.replacement.len(),
                    );
                }
                continue;
            }
        }
        selection = rebase_splice(selection, start, deleted, inserted.len());
    }
    selection
}

fn rebase_splice(
    selection: Range<usize>,
    start: usize,
    deleted: usize,
    inserted: usize,
) -> Range<usize> {
    if deleted == 0 {
        // Insertions at selection edges stay outside the selection. A caret
        // at the insertion follows the inserted text.
        let shift = |offset, after| {
            if offset > start || (after && offset == start) {
                offset + inserted
            } else {
                offset
            }
        };
        return shift(selection.start, true)..shift(selection.end, selection.is_empty());
    }
    let old_end = start + deleted;
    let new_end = start + inserted;
    let shift = |offset, when_removed| {
        if offset <= start {
            offset
        } else if offset >= old_end {
            new_end + (offset - old_end)
        } else {
            when_removed
        }
    };
    if selection.is_empty() {
        let caret = shift(selection.start, new_end);
        caret..caret
    } else {
        shift(selection.start, start)..shift(selection.end, new_end)
    }
}

fn final_line_and_append<'a>(base: &str, rewritten: &str, appended: &'a str) -> Option<&'a str> {
    if base.is_empty() || base.ends_with('\n') {
        return None;
    }
    let suffix = appended.strip_prefix(base)?;
    if !suffix.starts_with('\n') && !suffix.starts_with("\r\n") {
        return None;
    }
    let line_start = base.rfind('\n').map_or(0, |index| index + 1);
    let last = rewritten.strip_prefix(&base[..line_start])?;
    // The rewrite must leave the file's final line boundary in the same
    // place. Deletions and competing additions go through conflict detection.
    (!last.is_empty() && !last.contains('\n') && !last.ends_with('\r')).then_some(suffix)
}

/// Merge complete lines against a shared base. Overlaps are left to the caller.
pub fn merge_text(
    base: &str,
    draft: &str,
    disk: &str,
    max_bytes: usize,
) -> Result<String, TextMergeError> {
    if [base, draft, disk]
        .iter()
        .any(|text| text.len() > max_bytes)
    {
        return Err(TextMergeError::Limit);
    }
    if draft == disk || disk == base {
        return Ok(draft.to_owned());
    }
    if draft == base {
        return Ok(disk.to_owned());
    }
    if [base, draft, disk]
        .iter()
        .any(|text| text.split_inclusive('\n').take(MAX_LINES + 1).count() > MAX_LINES)
    {
        return Err(TextMergeError::Limit);
    }
    // The newline that starts a pure append belongs to the appended text.
    // In the line diff it would otherwise look like a second edit to the
    // original unterminated last line.
    for (rewritten, appended) in [(draft, disk), (disk, draft)] {
        if let Some(suffix) = final_line_and_append(base, rewritten, appended) {
            if suffix.len() > max_bytes - rewritten.len() {
                return Err(TextMergeError::Limit);
            }
            return Ok([rewritten, suffix].concat());
        }
    }
    let before = lines(base);
    let mut edits = line_changes(base, &before, draft)?;
    edits.extend(line_changes(base, &before, disk)?);
    edits.sort_unstable_by_key(|change| (change.base.start, change.base.end));
    let mut result = String::new();
    let mut end = 0;
    let mut previous: Option<Change<'_>> = None;
    for change in edits {
        if previous.as_ref() == Some(&change) {
            continue;
        }
        if change.base.start < end
            || previous
                .as_ref()
                .is_some_and(|last| last.base.is_empty() && last.base == change.base)
        {
            return Err(TextMergeError::Overlap);
        }
        result.push_str(&base[end..change.base.start]);
        result.push_str(change.replacement);
        end = change.base.end;
        previous = Some(change);
    }
    result.push_str(&base[end..]);
    if result.len() > max_bytes {
        return Err(TextMergeError::Limit);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebasing_keeps_what_both_sides_typed_and_deleted() {
        for (base, mine, theirs, expected) in [
            ("base", "base one", "base", "base one"),
            ("base", "base", "peer base", "peer base"),
            ("base", "base one", "peer base", "peer base one"),
            ("base", "base mine", "base theirs", "base theirs mine"),
            // Two distant edits of one long line keep the change between them.
            (
                "one two three four five",
                "ONE two three four FIVE",
                "one two 3 four five",
                "ONE two 3 four FIVE",
            ),
            (
                "a\nb\nc\nd\n",
                "A\nb\nc\nD\n",
                "a\nc\nnew\nd\n",
                "A\nc\nnew\nD\n",
            ),
            // Both deleted the same text, and one typed inside it.
            ("keep gone", "keep", "keep", "keep"),
            ("a long word b", "a b", "a long new word b", "a new b"),
            ("", "mine", "theirs", "theirsmine"),
            (
                "\u{754c}x",
                "\u{754c}xy",
                "\u{1f642}\u{754c}x",
                "\u{1f642}\u{754c}xy",
            ),
        ] {
            let rebased = rebase_text(base, mine, theirs);
            assert_eq!(rebased, expected, "{base:?} {mine:?} {theirs:?}");
        }
    }

    #[test]
    fn separate_edits_lead_from_one_text_to_the_other() {
        let samples = [
            "",
            "a",
            "a b c\nd e f\n",
            "a B c\nd e\nnew\n",
            "\u{754c} b c\nlast",
            "x\ny\nz",
        ];
        for old in samples {
            for new in samples {
                let mut text = old.to_owned();
                for (range, inserted) in text_edits(old, new).into_iter().rev() {
                    text.replace_range(range, inserted);
                }
                assert_eq!(text, new, "{old:?} to {new:?}");
                assert_eq!(rebase_text(old, new, old), new);
                assert_eq!(rebase_text(old, old, new), new);
            }
        }
        let edits = text_edits("one two three", "1 two 3");
        assert_eq!(edits, [(0..3, "1"), (8..13, "3")]);
    }

    #[test]
    fn selection_keeps_unchanged_text_between_disjoint_edits() {
        for (old, new) in [
            ("old\nkeep 界\nend\n", "★\nchanged\nkeep 界\nlast\n"),
            ("αkeep 界β", "🙂!keep 界終わり"),
            ("αkeep 界β", "🙂!keep 界β end"),
        ] {
            let old_start = old.find("keep 界").unwrap();
            let new_start = new.find("keep 界").unwrap();
            let len = "keep 界".len();
            assert_eq!(
                rebase_text_selection(old_start..old_start + len, old, new),
                new_start..new_start + len
            );
            let offset = "keep ".len();
            assert_eq!(
                rebase_text_selection(old_start + offset..old_start + offset, old, new),
                new_start + offset..new_start + offset
            );
        }
        assert_eq!(rebase_text_selection(1..4, "a界b", "a🙂界!b"), 5..8);
    }

    #[test]
    fn large_rewrite_keeps_selection_in_the_shared_scalar_prefix_and_suffix() {
        let old = format!("α{}界", "x".repeat(MAX_SCALAR_DIFF + 1));
        let new = format!("α{}界", "y".repeat(MAX_SCALAR_DIFF + 5));
        assert_eq!(rebase_text_selection(0..2, &old, &new), 0..2);
        assert_eq!(
            rebase_text_selection(old.len() - 3..old.len(), &old, &new),
            new.len() - 3..new.len()
        );
    }

    #[test]
    fn preserves_identical_or_unilateral_edits_and_trailing_newlines() {
        let base = "a\nb\nc";
        let draft = "a\nB\nc";
        let disk = "a\nb\nC";
        for (base, draft, disk, merged) in [
            (base, base, base, base),
            (base, draft, base, draft),
            (base, base, disk, disk),
            (base, draft, draft, draft),
            ("a\nb\n", "A\nb\n", "a\nb\n", "A\nb\n"),
        ] {
            assert_eq!(merge_text(base, draft, disk, 128).as_deref(), Ok(merged));
        }
    }

    #[test]
    fn keeps_a_rewritten_unterminated_line_and_an_independent_append() {
        for (base, edited, appended, expected) in [
            (
                "Hallo test. AAAAA",
                "Hallo test. AAAAAaaaaaaa",
                "Hallo test. AAAAA\n\nThe Quiet Machine\na single test at last turns green.",
                "Hallo test. AAAAAaaaaaaa\n\nThe Quiet Machine\na single test at last turns green.",
            ),
            (
                "heading\r\nlast",
                "heading\r\n終わり",
                "heading\r\nlast\r\nnext\r\n",
                "heading\r\n終わり\r\nnext\r\n",
            ),
        ] {
            assert_eq!(
                merge_text(base, edited, appended, 128).as_deref(),
                Ok(expected)
            );
            assert_eq!(
                merge_text(base, appended, edited, 128).as_deref(),
                Ok(expected)
            );
        }
        assert_eq!(
            merge_text("last", "LOCAL\nlocal appendix", "last\nexternal", 128),
            Err(TextMergeError::Overlap)
        );
        assert_eq!(
            merge_text("last", "LOCAL", "last suffix", 128),
            Err(TextMergeError::Overlap)
        );
        assert_eq!(
            merge_text("last", "LOCAL", "last\nnext", 9),
            Err(TextMergeError::Limit)
        );
    }

    #[test]
    fn merges_multiple_disjoint_and_shared_line_changes_without_normalizing_text() {
        let base = "a\r\nb\r\nc\r\nmiddle\r\nd\r\ne";
        let draft = "α\r\nb\r\nc\r\nmiddle\r\n共\r\ne";
        let disk = "a\r\nb\r\n界\r\nmiddle\r\n共\r\ne";
        assert_eq!(
            merge_text(base, draft, disk, 128),
            Ok("α\r\nb\r\n界\r\nmiddle\r\n共\r\ne".into())
        );
        assert_eq!(
            merge_text("a\nb\n", "a\n", "a\nb\nadded\n", 128),
            Ok("a\nadded\n".into())
        );
    }

    #[test]
    fn overlapping_lines_and_competing_insertions_leave_merge_unresolved() {
        assert_eq!(
            merge_text("a\nb\n", "draft\nb\n", "disk\nb\n", 128),
            Err(TextMergeError::Overlap)
        );
        assert_eq!(
            merge_text("a\nb\n", "a\ndraft\nb\n", "a\ndisk\nb\n", 128),
            Err(TextMergeError::Overlap)
        );
    }

    #[test]
    fn both_diff_work_and_combined_byte_size_are_bounded() {
        assert_eq!(
            merge_text("a\nb", "αα\nb", "a\nββ", 6),
            Err(TextMergeError::Limit)
        );
        assert_eq!(
            merge_text(
                &"a\n".repeat(1500),
                &"d\n".repeat(1500),
                &"e\n".repeat(1500),
                4096,
            ),
            Err(TextMergeError::Limit)
        );
    }
}
