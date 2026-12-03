use super::{ForegroundProgram, tab_title};
use cate_model::AgentProvider;

#[test]
fn a_retired_agent_restores_the_original_numbered_terminal_title() {
    for provider in AgentProvider::ALL {
        let definition = provider.definition();
        let foreground = ForegroundProgram {
            name: Some(definition.executable.into()),
        };
        let fallback = "Terminal 1";
        assert_eq!(tab_title(fallback, None), fallback);
        assert_eq!(
            tab_title(fallback, Some(&foreground)),
            definition.display_name
        );
        assert_eq!(tab_title(fallback, None), fallback);
    }
}
