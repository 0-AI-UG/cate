// The agents service's error codes in words, for `errorMessage` (the client
// core declares them).

/** An agent prompt the agent did not start a turn for. */
export const PROMPT_NOT_TAKEN = 'The agent did not take it. It may still be in its terminal\'s input.'

export const AGENT_ERROR_WORDS: Readonly<Record<string, string>> = {
  'agent-busy': 'The agent is in the middle of a turn.',
  'agent-not-running': 'The agent is not running.',
  'agent-panel-not-found': 'The agent\'s panel was closed.',
  'agent-panel-unavailable': 'The agent\'s panel is not available.',
  'agent-prompt-not-taken': PROMPT_NOT_TAKEN,
  'prompt-required': 'Say what to work on first.',
}
