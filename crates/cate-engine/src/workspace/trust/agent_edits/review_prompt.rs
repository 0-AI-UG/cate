//! The prompt for reviewing recorded edits (legacy `recordedReviewPrompt`).

use super::{Edit, EditStore, StoredFile, error, native};
use cate_model::PanelId;
use cate_protocol::{
    RpcError, RpcErrorCode as Code,
    agent_rpc::{EditCheckout, EditCoverage, MAX_PROMPT_BYTES},
};
use std::{collections::BTreeSet, fmt::Write as _};

const INTRODUCTION: &str = "Review only the recorded agent edits below. These are historical recorded edits, not the current working-tree diff. Other agents may have changed the checkout since capture. Do not attribute unrelated Git changes to this review. Report findings without editing files. ";
const INCOMPLETE: &str =
    "Unavailable patches (binary files) are incomplete evidence; do not invent missing context.";
/// Edits of earlier versions can be fragments.
const FRAGMENTS: &str = "Fragments and unavailable patches (binary files) are incomplete evidence; do not invent missing context.";
const CLOSING: &str = "Report actionable findings in your response with file paths, line references where reliable, severity, and a concise explanation.";
/// Legacy `MAX_REVIEW_CHARACTERS`: UTF-16 units of patch text, without the
/// headings.
const MAX_REVIEW_CHARACTERS: usize = 120_000;

impl EditStore {
    /// Every retained edit of `checkout`, of `source` and of a terminal in
    /// `among`, newest first; `None` takes all of them.
    pub(super) fn review_prompt(
        &self,
        checkout: Option<&EditCheckout>,
        source: Option<&PanelId>,
        among: Option<&BTreeSet<PanelId>>,
    ) -> Result<String, RpcError> {
        let fragments = self
            .within(checkout, source)
            .filter(|record| among.is_none_or(|among| among.contains(&record.source.panel)))
            .flat_map(|record| &record.files)
            .any(|file| file.coverage == EditCoverage::Fragment);
        let mut prompt = INTRODUCTION.to_owned();
        prompt.push_str(if fragments { FRAGMENTS } else { INCOMPLETE });
        let (mut edits, mut characters) = (0, 0);
        let among = |record: &&Edit| among.is_none_or(|among| among.contains(&record.source.panel));
        for record in self.within(checkout, source).filter(among) {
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
fn write_edit(prompt: &mut String, record: &Edit, file: &StoredFile) -> usize {
    let coverage = match file.coverage {
        EditCoverage::Patch => "patch",
        EditCoverage::Fragment => "fragment",
        EditCoverage::Unavailable => "unavailable",
    };
    let _ = write!(
        prompt,
        "Record {} · {}: {} ({coverage})",
        record.id,
        record.provider.as_str(),
        native(&file.changed.path).display(),
    );
    if let Some(commit) = &file.commit {
        let _ = write!(prompt, " · commit {}", commit.id);
    }
    prompt.push('\n');
    let patch = file.patch.as_deref().unwrap_or_default();
    prompt.push_str(patch);
    patch.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::{
        super::tests::{edit, source, store},
        *,
    };
    use cate_protocol::agent_rpc::EditCommit;

    #[test]
    fn the_review_prompt_holds_exactly_the_selected_edits() {
        let (first, second) = (source("one"), source("two"));
        let mut committed = edit(2, &second, "a", "b");
        committed.files[0].commit = Some(EditCommit {
            id: "c".repeat(40),
            message: None,
            date: None,
        });
        let history = store([edit(1, &first, "a", "b"), committed]);
        let all = history.review_prompt(None, None, None).unwrap();
        assert!(all.starts_with(&format!("{INTRODUCTION}{FRAGMENTS}\n")));
        assert!(all.ends_with(CLOSING));
        let newer = format!(
            "Record 2 · claude-code: file-2.rs (fragment) · commit {}\n@@ -1,1 +1,1 @@\n-a\n+b\n",
            "c".repeat(40)
        );
        let older = "Record 1 · claude-code: file-1.rs (fragment)\n@@ -1,1 +1,1 @@\n-a\n+b\n";
        assert!(
            all.find(&newer).unwrap() < all.find(older).unwrap(),
            "{all}"
        );
        assert!(all.contains("Record 1 · claude-code: other-1.rs (unavailable)\n"));

        let scoped = history
            .review_prompt(None, Some(&first.panel), None)
            .unwrap();
        assert!(scoped.contains(older) && !scoped.contains("file-2.rs"));
        let area = BTreeSet::from([first.panel.clone()]);
        assert_eq!(
            history.review_prompt(None, None, Some(&area)).unwrap(),
            scoped
        );
        assert_eq!(
            history
                .review_prompt(None, Some(&source("closed").panel), None)
                .unwrap_err()
                .message,
            "There are no recorded edits to review."
        );
    }

    #[test]
    fn the_review_prompt_speaks_of_fragments_only_where_there_are_some() {
        let mut whole = edit(1, &source("one"), "a", "b");
        for file in &mut whole.files {
            if file.coverage == EditCoverage::Fragment {
                file.coverage = EditCoverage::Patch;
            }
        }
        let prompt = store([whole]).review_prompt(None, None, None).unwrap();
        assert!(prompt.starts_with(&format!("{INTRODUCTION}{INCOMPLETE}\n")));
        assert!(!prompt.to_lowercase().contains("fragment"), "{prompt}");
    }

    /// Legacy "refuses an oversized reviewer prompt without starting a
    /// partial review".
    #[test]
    fn an_oversized_review_is_refused_whole() {
        let review = |text: String| {
            store([edit(1, &source("one"), "a", &text)]).review_prompt(None, None, None)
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
