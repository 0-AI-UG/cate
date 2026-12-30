use super::*;
use cate_test_support::TestRun;

fn hooks(run: &TestRun) -> AgentHooks {
    let hooks = AgentHooks::new(run.root()).unwrap();
    hooks.write_files().unwrap();
    *hooks.url() = Some("http://127.0.0.1:9".into());
    hooks
}

fn value(environment: &Environment, name: &str) -> String {
    let value = environment.get(OsStr::new(name));
    value.map_or(String::new(), |value| value.to_str().unwrap().into())
}

#[test]
fn a_terminals_environment_brings_every_agent_to_cates_code() {
    let run = TestRun::new().unwrap();
    let hooks = hooks(&run);
    let mut environment = Environment::from([
        ("PATH".into(), "/usr/bin".into()),
        (
            "OPENCODE_CONFIG_CONTENT".into(),
            r#"{"theme": "mine", "plugin": ["file:///old/cate-hook-opencode/cate-hook.js", "own"]}"#
                .into(),
        ),
        (
            "CLAUDE_CODE_PLUGIN_DIRS".into(),
            "/mine:/old/cate-hook-claude".into(),
        ),
        ("CATE_HOOK_TOKEN".into(), "another terminal's".into()),
    ]);
    let cli = Path::new("/bin/cate");
    let reach = hooks.plant(7, Some(cli), |_| true, &mut environment);
    let directory = run.root().join(DIRECTORY);
    assert_eq!(reach.agents, BTreeSet::from(AgentProvider::ALL));
    let launchers = ["cate-hook-codex", "cate-hook-pi"].map(|folder| directory.join(folder));
    assert_eq!(reach.launchers, launchers);
    for launcher in ["cate-hook-codex/codex", "cate-hook-pi/pi"] {
        let mode = fs::metadata(directory.join(launcher))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o755);
    }
    assert!(hooks.accepts(7, &value(&environment, TOKEN)));
    assert!(!hooks.accepts(8, &value(&environment, TOKEN)));
    assert_eq!(value(&environment, TERMINAL), "7");
    assert_eq!(value(&environment, CLI), "/bin/cate");
    let claude = directory.join("cate-hook-claude");
    assert_eq!(
        value(&environment, "CLAUDE_CODE_PLUGIN_DIRS"),
        format!("/mine:{}", claude.display())
    );
    let config: serde_json::Value =
        serde_json::from_str(&value(&environment, OPENCODE_CONFIG)).unwrap();
    assert_eq!(config["theme"], "mine");
    assert_eq!(config["plugin"][0], "own");
    let plugin = file_url(&directory.join(OPENCODE_PLUGIN));
    assert_eq!(config["plugin"][1], plugin);
    assert_eq!(config["plugin"].as_array().unwrap().len(), 2);

    // A child of an app started in such a terminal gets none of it.
    put_first(&reach.launchers, &mut environment);
    without_inherited(&mut environment);
    assert_eq!(value(&environment, "PATH"), "/usr/bin");
    assert_eq!(value(&environment, "CLAUDE_CODE_PLUGIN_DIRS"), "/mine");
    assert_eq!(value(&environment, TOKEN), "");
    let config: serde_json::Value =
        serde_json::from_str(&value(&environment, OPENCODE_CONFIG)).unwrap();
    assert_eq!(config["plugin"], serde_json::json!(["own"]));
}

#[test]
fn only_agents_that_are_on_and_can_be_reached_are() {
    let run = TestRun::new().unwrap();
    let hooks = hooks(&run);
    let mut environment =
        Environment::from([("OPENCODE_CONFIG_CONTENT".into(), "{ // mine".into())]);
    let on = |provider| provider != AgentProvider::Pi;
    let reach = hooks.plant(7, None, on, &mut environment);
    // Codex's launcher needs the CLI; a configuration that does not parse
    // stays as the person wrote it.
    assert_eq!(reach.agents, BTreeSet::from([AgentProvider::ClaudeCode]));
    assert!(reach.launchers.is_empty());
    assert_eq!(value(&environment, OPENCODE_CONFIG), "{ // mine");
    *hooks.url() = None;
    let reach = hooks.plant(7, None, |_| true, &mut environment);
    assert!(reach.agents.is_empty());
    assert_eq!(value(&environment, ENDPOINT), "");
}

#[test]
fn a_file_that_did_not_change_is_not_written_again() {
    let run = TestRun::new().unwrap();
    let hooks = hooks(&run);
    let file = run.root().join(DIRECTORY).join(OPENCODE_PLUGIN);
    let written = fs::metadata(&file).unwrap().modified().unwrap();
    hooks.write_files().unwrap();
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), written);
    fs::write(&file, "an older version").unwrap();
    hooks.write_files().unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        code(AgentProvider::OpenCode).files[0].1
    );
}
