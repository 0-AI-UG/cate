use cate_client::{
    REVIEW_DIFF_PAGE_ROWS, ReviewDiffLine, ReviewDiffPage, ReviewDiffRow, ReviewDiffRows,
    ReviewDiffRowsError,
};
use cate_protocol::repository_rpc::{DiffHunk, DiffSide, FileDiff};

fn text(text: impl Into<String>) -> DiffSide {
    DiffSide::Text { text: text.into() }
}

fn line(number: usize, text: &str) -> Option<ReviewDiffLine<'_>> {
    Some(ReviewDiffLine { number, text })
}

fn context(number: usize, text: &str) -> ReviewDiffRow<'_> {
    ReviewDiffRow {
        old: line(number, text),
        new: line(number, text),
    }
}

fn hunk(old: std::ops::Range<u32>, new: std::ops::Range<u32>) -> DiffHunk {
    DiffHunk {
        old_start: old.start,
        old_end: old.end,
        new_start: new.start,
        new_end: new.end,
    }
}

#[test]
fn bounds_pages_across_hunk_boundaries_without_losing_lines_or_original_numbers() {
    let old: Vec<_> = (1..=647).map(|line| format!("line {line}\n")).collect();
    let mut new = old.clone();
    new[149] = "replacement 150\n".into();
    new[348] = "replacement 349\n".into();
    new[349] = "replacement 350\n".into();
    let diff = FileDiff {
        old: text(old.concat()),
        new: text(new.concat()),
        hunks: Some(vec![hunk(149..150, 149..150), hunk(348..350, 348..350)]),
    };
    let diff = ReviewDiffRows::new(&diff).unwrap();
    let pages: Vec<_> = (0..4).map(|page| diff.page(page)).collect();
    assert_eq!(
        pages.iter().map(|page| page.rows.len()).collect::<Vec<_>>(),
        [200, 200, 200, 50],
    );
    assert!(pages.iter().all(|page| page.page_count == 4));
    assert_eq!(diff.total_rows(), 650);

    let mut expected = Vec::new();
    for (start, end) in [(149, 150), (348, 350)] {
        let prior_end = if start == 149 { 0 } else { 150 };
        expected.extend((prior_end..start).map(|index| context(index + 1, &old[index])));
        expected.extend((start..end).map(|index| ReviewDiffRow {
            old: line(index + 1, &old[index]),
            new: None,
        }));
        expected.extend((start..end).map(|index| ReviewDiffRow {
            old: None,
            new: line(index + 1, &new[index]),
        }));
    }
    expected.extend((350..647).map(|index| context(index + 1, &old[index])));
    assert_eq!(
        pages
            .into_iter()
            .flat_map(|page| page.rows)
            .collect::<Vec<_>>(),
        expected,
    );
    assert_eq!(diff.window(148, 6), expected[148..154]);
    assert_eq!(diff.window(400, usize::MAX), expected[400..600]);
    assert!(diff.window(usize::MAX, REVIEW_DIFF_PAGE_ROWS).is_empty());
}

#[test]
fn hides_only_context_and_paginates_original_line_numbers() {
    let diff = FileDiff {
        old: text(format!(
            "{}{}tail\n",
            "context\n".repeat(18),
            "old\n".repeat(191)
        )),
        new: text(format!(
            "{}{}tail\n",
            "context\n".repeat(18),
            "new\r\n".repeat(29)
        )),
        hunks: Some(vec![hunk(18..209, 18..47)]),
    };
    let rows = ReviewDiffRows::new(&diff).unwrap();
    let first = rows.page_without_context(0);
    let last = rows.page_without_context(usize::MAX);
    assert_eq!(
        (first.total_rows, first.page_count, first.rows.len()),
        (220, 2, 200)
    );
    assert_eq!(
        first.rows[0],
        ReviewDiffRow {
            old: line(19, "old\n"),
            new: None
        }
    );
    assert_eq!(
        first.rows[191],
        ReviewDiffRow {
            old: None,
            new: line(19, "new\r\n")
        }
    );
    assert_eq!((last.page, last.rows.len()), (1, 20));
    assert_eq!(last.rows[0].new, line(28, "new\r\n"));
    assert_eq!(last.rows[19].new, line(47, "new\r\n"));
    assert_eq!(rows.page(0).rows[0], context(1, "context\n"));

    let unchanged = FileDiff {
        old: text("context\n"),
        new: text("context\n"),
        hunks: Some(vec![]),
    };
    let empty = ReviewDiffRows::new(&unchanged)
        .unwrap()
        .page_without_context(9);
    assert_eq!((empty.page, empty.page_count, empty.total_rows), (0, 1, 0));
    assert!(empty.rows.is_empty());
}

#[test]
fn clamps_pages_after_a_selection_shrinks_and_handles_empty_diffs() {
    let diff = FileDiff {
        old: DiffSide::Missing,
        new: text("new\n".repeat(220)),
        hunks: Some(vec![hunk(0..0, 0..220)]),
    };
    let diff = ReviewDiffRows::new(&diff).unwrap();
    let page = diff.page(usize::MAX);
    assert_eq!((page.page, page.page_count, page.total_rows), (1, 2, 220));
    assert_eq!(page.rows.len(), 20);
    assert_eq!(page.rows[0].new, line(201, "new\n"));

    let empty = FileDiff {
        old: text(""),
        new: text(""),
        hunks: Some(vec![]),
    };
    assert_eq!(
        ReviewDiffRows::new(&empty).unwrap().page(99),
        ReviewDiffPage {
            page: 0,
            page_count: 1,
            total_rows: 0,
            rows: Vec::new(),
        },
    );
}

#[test]
fn retains_shifted_context_numbers_and_original_line_endings() {
    let diff = FileDiff {
        old: text("first\r\nold\nremove\n\nlast"),
        new: text("first\r\n🦀\r\n\nlast"),
        hunks: Some(vec![hunk(1..3, 1..2)]),
    };
    let rows = ReviewDiffRows::new(&diff).unwrap().window(0, 10);
    assert_eq!(
        rows,
        [
            context(1, "first\r\n"),
            ReviewDiffRow {
                old: line(2, "old\n"),
                new: None,
            },
            ReviewDiffRow {
                old: line(3, "remove\n"),
                new: None,
            },
            ReviewDiffRow {
                old: None,
                new: line(2, "🦀\r\n"),
            },
            ReviewDiffRow {
                old: line(4, "\n"),
                new: line(3, "\n"),
            },
            ReviewDiffRow {
                old: line(5, "last"),
                new: line(4, "last"),
            },
        ],
    );

    let changed_ending = FileDiff {
        old: text("last"),
        new: text("last\n"),
        hunks: Some(vec![hunk(0..1, 0..1)]),
    };
    let rows = ReviewDiffRows::new(&changed_ending).unwrap().window(0, 10);
    assert_eq!(rows[0].old, line(1, "last"));
    assert_eq!(rows[1].new, line(1, "last\n"));
    assert_eq!(rows.len(), 2);
}

#[test]
fn preserves_unavailable_sides_and_rejects_inconsistent_hunk_ranges() {
    for side in [
        DiffSide::Binary,
        DiffSide::TooLarge,
        DiffSide::Unsupported,
        text("new"),
    ] {
        let diff = FileDiff {
            old: text("old"),
            new: side,
            hunks: None,
        };
        let Err(ReviewDiffRowsError::Unavailable { old, new }) = ReviewDiffRows::new(&diff) else {
            panic!("expected unavailable diff sides");
        };
        assert_eq!((old, new), (&diff.old, &diff.new));
    }

    for hunks in [
        vec![],
        vec![hunk(0..9, 0..1)],
        vec![hunk(0..0, 0..0)],
        vec![hunk(0..2, 0..2), hunk(1..2, 1..2)],
        vec![hunk(0..1, 1..2)],
        vec![hunk(1..2, 1..2)],
    ] {
        let diff = FileDiff {
            old: text("old\nlast\n"),
            new: text("new\nlast\n"),
            hunks: Some(hunks),
        };
        assert!(matches!(
            ReviewDiffRows::new(&diff),
            Err(ReviewDiffRowsError::InvalidDiff)
        ));
    }
}
