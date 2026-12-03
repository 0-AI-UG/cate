use cate_model::AgentProvider;
use std::collections::BTreeSet;

const NATIVE_TITLES: &str = include_str!("trusted_processes.rs");
const TITLE_GAPS: &str = include_str!("phase2_agent_hooks.rs");

#[test]
fn native_title_fixtures_cover_the_exact_provider_registry() {
    let fixtures = [
        (
            AgentProvider::ClaudeCode,
            NATIVE_TITLES,
            "claude_conversation_follows_active_branch_and_invalidates_cursors_on_clear",
        ),
        (
            AgentProvider::Codex,
            NATIVE_TITLES,
            "codex_conversation_titles_use_the_verified_rollout_and_native_index",
        ),
        (
            AgentProvider::Cursor,
            TITLE_GAPS,
            "the_cursor_submit_hook_publishes_the_native_chat_title",
        ),
        (
            AgentProvider::Grok,
            NATIVE_TITLES,
            "grok_conversation_groups_streamed_chunks_and_paginates_completed_messages",
        ),
        (
            AgentProvider::Kiro,
            NATIVE_TITLES,
            "kiro_applies_verified_panel_titles_without_a_conversation_client",
        ),
        (
            AgentProvider::OpenCode,
            NATIVE_TITLES,
            "opencode_conversation_reads_both_layouts_and_live_wal_updates",
        ),
        (
            AgentProvider::Pi,
            NATIVE_TITLES,
            "pi_conversation_obeys_authenticated_leaf_and_ignores_retired_turn_hooks",
        ),
    ];
    let registered: BTreeSet<_> = AgentProvider::ALL.into_iter().collect();
    let covered: BTreeSet<_> = fixtures.iter().map(|(provider, ..)| *provider).collect();
    assert_eq!(covered, registered);
    assert_eq!(fixtures.len(), registered.len());
    let bound_cases: BTreeSet<_> = fixtures.iter().map(|(_, _, test)| *test).collect();
    assert_eq!(bound_cases.len(), registered.len());

    for (provider, source, test) in fixtures {
        let declaration = format!("fn {test}(");
        let lines: Vec<_> = source.lines().map(str::trim).collect();
        let declared: Vec<_> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.starts_with(&declaration)
                    || line
                        .strip_prefix("async ")
                        .is_some_and(|line| line.starts_with(&declaration))
            })
            .map(|(line, _)| line)
            .collect();
        assert_eq!(
            declared.len(),
            1,
            "{provider:?}: expected one {test} declaration"
        );
        assert!(
            lines[..declared[0]]
                .iter()
                .rev()
                .take_while(|line| line.starts_with("#["))
                .any(|line| matches!(*line, "#[test]" | "#[tokio::test]")),
            "{provider:?}: {test} has no test attribute"
        );
    }
}
