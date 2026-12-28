mod activity;
mod hooks;
mod registry;
mod steps;
mod subagents;
mod tool_calls;

pub use activity::{
    AgentActivity, AgentApprovalMode, AgentStatus, AgentWork, MAX_FAILURE_CHARS,
    PERMISSION_DETAIL_CHARS,
};
pub use hooks::{
    AgentHookEvent, AgentHookKind, AgentHookSubagent, AgentHookTool, normalize_agent_hook,
};
pub use registry::{
    AgentHookMode, AgentProvider, AgentProviderDefinition, RecordedAgent, agents_off,
    with_agent_hook_mode,
};
pub use steps::{
    AgentStep, AgentStepState, MAX_FILE_ID_BYTES, MAX_STEP_DETAIL_CHARS, MAX_STEP_ID_BYTES,
    MAX_STEP_OUTPUT_CHARS, MAX_STEP_SUBJECT_CHARS, agent_step_of_hook, preview_type_of, tool_name,
    valid_file_id,
};
pub use subagents::{
    AgentBackgroundKind, AgentBackgroundWork, AgentSubagent, MAX_BACKGROUND_WORK,
    MAX_SUBAGENT_DOING_CHARS, MAX_SUBAGENT_TITLE_CHARS, MAX_SUBAGENTS,
};
pub use tool_calls::{AgentToolCall, agent_tool_call};
