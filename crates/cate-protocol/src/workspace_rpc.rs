use crate::{
    MethodSpec, agent_rpc, api, browser_data_rpc, browser_history_rpc, browser_password_rpc,
    document_rpc, file_rpc, github_rpc, notification_rpc, presence_rpc, repository_rpc,
    runtime_rpc, screen_rpc, skill_rpc, terminal_rpc, trust_rpc, tunnel_rpc,
};

// Composition reuses declarations rather than restating names or policies.
const fn methods<const N: usize>() -> [MethodSpec; N] {
    let mut result = [api::VERSION_METHOD; N];
    let mut index = 0;
    while index < document_rpc::METHODS.len() {
        result[index] = document_rpc::METHODS[index];
        index += 1;
    }
    let mut presence = 0;
    while presence < presence_rpc::METHODS.len() {
        result[index] = presence_rpc::METHODS[presence];
        index += 1;
        presence += 1;
    }
    let mut file = 0;
    while file < file_rpc::METHODS.len() {
        result[index] = file_rpc::METHODS[file];
        index += 1;
        file += 1;
    }
    let mut trust = 0;
    while trust < trust_rpc::METHODS.len() {
        result[index] = trust_rpc::METHODS[trust];
        index += 1;
        trust += 1;
    }
    let mut screen = 0;
    while screen < screen_rpc::METHODS.len() {
        result[index] = screen_rpc::METHODS[screen];
        index += 1;
        screen += 1;
    }
    let mut terminal = 0;
    while terminal < terminal_rpc::METHODS.len() {
        result[index] = terminal_rpc::METHODS[terminal];
        index += 1;
        terminal += 1;
    }
    let mut runtime = 0;
    while runtime < runtime_rpc::METHODS.len() {
        result[index] = runtime_rpc::METHODS[runtime];
        runtime += 1;
        index += 1;
    }
    let mut browser = 0;
    while browser < browser_data_rpc::METHODS.len() {
        result[index] = browser_data_rpc::METHODS[browser];
        index += 1;
        browser += 1;
    }
    let mut history = 0;
    while history < browser_history_rpc::METHODS.len() {
        result[index] = browser_history_rpc::METHODS[history];
        index += 1;
        history += 1;
    }
    let mut password = 0;
    while password < browser_password_rpc::METHODS.len() {
        result[index] = browser_password_rpc::METHODS[password];
        index += 1;
        password += 1;
    }
    let mut agent = 0;
    while agent < agent_rpc::METHODS.len() {
        result[index] = agent_rpc::METHODS[agent];
        index += 1;
        agent += 1;
    }
    let mut skill = 0;
    while skill < skill_rpc::METHODS.len() {
        result[index] = skill_rpc::METHODS[skill];
        index += 1;
        skill += 1;
    }
    let mut repository = 0;
    while repository < repository_rpc::METHODS.len() {
        result[index] = repository_rpc::METHODS[repository];
        index += 1;
        repository += 1;
    }
    let mut github = 0;
    while github < github_rpc::METHODS.len() {
        result[index] = github_rpc::METHODS[github];
        index += 1;
        github += 1;
    }
    let mut notification = 0;
    while notification < notification_rpc::METHODS.len() {
        result[index] = notification_rpc::METHODS[notification];
        index += 1;
        notification += 1;
    }
    let mut tunnel = 0;
    while tunnel < tunnel_rpc::METHODS.len() {
        result[index] = tunnel_rpc::METHODS[tunnel];
        index += 1;
        tunnel += 1;
    }
    assert!(index == N);
    result
}
pub const METHODS: &[MethodSpec] = &methods::<
    {
        document_rpc::METHODS.len()
            + presence_rpc::METHODS.len()
            + file_rpc::METHODS.len()
            + trust_rpc::METHODS.len()
            + screen_rpc::METHODS.len()
            + terminal_rpc::METHODS.len()
            + runtime_rpc::METHODS.len()
            + browser_data_rpc::METHODS.len()
            + browser_history_rpc::METHODS.len()
            + browser_password_rpc::METHODS.len()
            + agent_rpc::METHODS.len()
            + skill_rpc::METHODS.len()
            + repository_rpc::METHODS.len()
            + github_rpc::METHODS.len()
            + notification_rpc::METHODS.len()
            + tunnel_rpc::METHODS.len()
    },
>();
