//! The prompt for reviewing recorded edits (legacy `recordedReviewPrompt`).

use super::{Attribution, Edit, History, error};
use crate::repository::apply_command::write_hunks;
use cate_protocol::{
    RpcError, RpcErrorCode as Code,
    agent_rpc::{EditCheckout, EditCoverage, EditDiff},
    repository_rpc::DiffSide,
    terminal_rpc::{MAX_PROMPT_BYTES, SessionId},
};
use std::fmt::Write as _;

const INTRODUCTION: &str = "Review only the recorded agent edits below. These are historical reported edits, not the current working-tree diff. Other agents may have changed the checkout since capture. Do not attribute unrelated Git changes to this review. Report findings without editing files. Fragments and unavailable patches are incomplete evidence; do not invent missing context.";
const CLOSING: &str = "Report actionable findings in your response with file paths, line references where reliable, severity, and a concise explanation.";
/// Legacy `MAX_REVIEW_CHARACTERS`: UTF-16 units of patch text, without the
/// headings.
const MAX_REVIEW_CHARACTERS: usize = 120_000;

impl History {
    /// Every retained edit of `checkout` and `source`, newest first; `None`
    /// takes all of them.
    pub(super) fn review_prompt(
        &self,
        checkout: Option<&EditCheckout>,
        source: Option<&SessionId>,
    ) -> Result<String, RpcError> {
        let mut prompt = INTRODUCTION.to_owned();
        let (mut edits, mut characters) = (0, 0);
        for record in self.records.iter().rev() {
            if !record.within(checkout, source) {
                continue;
            }
            for file in &record.files {
                edits += 1;
                prompt.push_str("\n\n");
                characters += write_edit(&mut prompt, record, file);
                if characters > MAX_REVIEW_CHARACTERS
                    || prompt.len() + CLOSING.len() + 1 > MAX_PROMPT_BYTES
                {
                    return Err(error(
                        Code::ResourceExhausted,
                        "The selected recorded edits are too large for one review. Select a source panel, conversation or turn and try again.",
                    ));
                }
            }
        }
        if edits == 0 {
            return Err(error(
                Code::Conflict,
                "There are no recorded edits to review.",
            ));
        }
        prompt.push('\n');
        prompt.push_str(CLOSING);
        Ok(prompt)
    }
}

/// Writes one file's heading and patch; answers the patch's characters.
fn write_edit(prompt: &mut String, record: &Edit, edit: &EditDiff) -> usize {
    let coverage = match edit.file.coverage {
        EditCoverage::Fragment => "fragment",
        EditCoverage::Unavailable => "unavailable",
    };
    let path = crate::workspace::native_path(edit.file.changed.path.clone()).map_or_else(
        |_| "unreadable path".into(),
        |path| path.display().to_string(),
    );
    let _ = write!(
        prompt,
        "Record {} · {}: {path} ({coverage})",
        record.id,
        record.provider.as_str()
    );
    if let Some(Attribution::Matched(commit)) = &record.attribution {
        let _ = write!(prompt, " · commit {commit}");
    }
    prompt.push('\n');
    let patch = prompt.len();
    let text = |side: &DiffSide| match side {
        DiffSide::Missing => Some(String::new()),
        DiffSide::Text { text } => Some(text.clone()),
        DiffSide::Binary | DiffSide::TooLarge | DiffSide::Unsupported => None,
    };
    if let Some(fragment) = &edit.fragment
        && let Some(hunks) = &fragment.hunks
        && let (Some(old), Some(new)) = (text(&fragment.old), text(&fragment.new))
    {
        write_hunks(prompt, &old, &new, hunks);
    }
    prompt[patch..].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::{
        super::tests::{edit, source},
        *,
    };

    #[test]
    fn the_review_prompt_holds_exactly_the_selected_edits() {
        let (first, second) = (source("one"), source("two"));
        let mut committed = edit(2, second.clone(), &[(0, 1, 0, 1)]);
        committed.attribution = Some(Attribution::Matched("c".repeat(40)));
        let history = History {
            last_id: 2,
            records: [edit(1, first.clone(), &[(0, 1, 0, 1)]), committed].into(),
            ..History::default()
        };
        let all = history.review_prompt(None, None).unwrap();
        assert!(all.starts_with(INTRODUCTION) && all.ends_with(CLOSING));
        let newer = format!(
            "Record 2 · claude-code: file-2.rs (fragment) · commit {}\n@@ -1,1 +1,1 @@\n-a\n+b\n",
            "c".repeat(40)
        );
        let older = "Record 1 · claude-code: file-1.rs (fragment)\n@@ -1,1 +1,1 @@\n-a\n+b\n";
        assert!(
            all.find(&newer).unwrap() < all.find(older).unwrap(),
            "{all}"
        );
        assert!(all.contains("Record 1 · claude-code: file-1.rs (unavailable)\n"));

        let scoped = history.review_prompt(None, Some(&first)).unwrap();
        assert!(scoped.contains(older) && !scoped.contains("file-2.rs"));
        assert_eq!(
            history
                .review_prompt(None, Some(&source("closed")))
                .unwrap_err()
                .message,
            "There are no recorded edits to review."
        );
    }

    /// Legacy "refuses an oversized reviewer prompt without starting a
    /// partial review".
    #[test]
    fn an_oversized_review_is_refused_whole() {
        let review = |text: String| {
            let mut large = edit(1, source("one"), &[(0, 1, 0, 1)]);
            large.files[0].fragment.as_mut().unwrap().new = DiffSide::Text { text };
            let history = History {
                last_id: 1,
                records: [large].into(),
                ..History::default()
            };
            history.review_prompt(None, None)
        };
        // The hunk header, the removed line and the added line's own marks.
        let marks = "@@ -1,1 +1,1 @@\n-a\n+\n".len();
        let fits = review("x".repeat(MAX_REVIEW_CHARACTERS - marks) + "\n").unwrap();
        assert!(fits.len() <= MAX_PROMPT_BYTES);
        // One character more, and text a Linux argument could not carry.
        for text in [
            "x".repeat(MAX_REVIEW_CHARACTERS - marks + 1) + "\n",
            "漢".repeat(MAX_REVIEW_CHARACTERS / 2) + "\n",
        ] {
            let refused = review(text).unwrap_err();
            assert_eq!(
                refused.message,
                "The selected recorded edits are too large for one review. Select a source panel, conversation or turn and try again."
            );
        }
    }
}
