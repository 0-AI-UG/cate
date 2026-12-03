use super::{ForegroundProgram, tab_title};
use cate_model::AgentProvider;

#[test]
fn a_retired_agent_restores_the_original_numbered_terminal_title() {
    for provider in AgentProvider::ALL {
        let definition = provider.definition();
        let foreground = ForegroundProgram {
            name: Some(definition.executable.into()),
        };
        // Exercise the named fallback and the transition when the
        // foreground catalog reports no program.
        assert_eq!(
            tab_title("Terminal", Some(&foreground)),
            definition.executable
        );
        assert_eq!(tab_title("Terminal 1", None), "Terminal 1");
    }
}
