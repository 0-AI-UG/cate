use super::super::{Source, pi};
use super::*;
use cate_model::{EpochId, PanelId};
use cate_protocol::terminal_rpc::SessionId;
use cate_test_support::TestRun;
use serde_json::json;
use std::{fs, io::Write, path::Path};

#[test]
fn unchanged_transcript_stamps_reuse_the_parsed_page_until_the_file_changes() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    let transcripts = root.join("conversations");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&transcripts).unwrap();
    let relative = "fixture.jsonl";
    let path = transcripts.join(relative);
    let session = "live-cache-session";
    let user_id = "125a7d46-4cc0-4d64-a0d8-e341d229ac29";
    let user = json!({"type":"user", "sessionId":session, "cwd":workspace,
        "uuid":user_id, "parentUuid":null,
        "message":{"role":"user","content":"Fix it"}});
    fs::write(&path, format!("{user}\n")).unwrap();
    let directory = ConfinedDirectory::open(&transcripts).unwrap();
    let plan = ReadPlan {
        target: api::TerminalResource {
            session: SessionId {
                epoch: EpochId::new("live-cache-epoch").unwrap(),
                panel: PanelId::new("live-cache-panel").unwrap(),
                generation: 1,
            },
            terminal: 1,
        },
        provider: AgentProvider::ClaudeCode,
        root: transcripts,
        checkout: workspace.clone(),
        workspace: workspace.clone(),
        parent: None,
        generation: 1,
        source: Source {
            relative: relative.into(),
            session: session.into(),
            pi_leaf: pi::Leaf::Latest,
        },
        cursor_key: [0; 32],
        archive_proof: None,
    };
    let read = |previous: Option<&ObservedContent>| {
        read_recent(
            &plan,
            &directory,
            &plan,
            false,
            previous,
            AgentStatus::Running,
        )
        .unwrap()
    };
    let original = read(None);
    let page = &original.file.as_ref().unwrap().page;
    assert_eq!(page.messages[0].text, "Fix it");
    for _ in 0..5 {
        let repeated = read(Some(&original));
        let cached = &repeated.file.as_ref().unwrap().page;
        assert!(
            Arc::ptr_eq(page, cached),
            "unchanged native metadata rebuilt the transcript page"
        );
    }
    let assistant = json!({"type":"assistant", "sessionId":session, "cwd":workspace,
        "uuid":"125a7d46-4cc0-4d64-a0d8-e341d229ac30", "parentUuid":user_id,
        "message":{"role":"assistant","content":[{"type":"text","text":"Done"}]}});
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{assistant}"
    )
    .unwrap();
    let changed = read(Some(&original));
    let updated = &changed.file.as_ref().unwrap().page;
    assert!(!Arc::ptr_eq(page, updated));
    assert_eq!(
        updated
            .messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["Fix it", "Done"]
    );
}
