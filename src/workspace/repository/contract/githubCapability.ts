// The `github` capability: the GitHub account the machine's `gh` is signed in
// to. One per computer, whatever workspace is open.

import { defineCapability, method } from '@kernel/rpc/contract'
import type { GitHubConnection, GitHubLoginState, PullRequestsResult } from './github'

export const githubCapability = defineCapability('github', {
  methods: {
    connection: method<void, GitHubConnection>(),
    /** `start` begins a device-code login for this connection, `cancel` stops
     *  it, `state` reads it. */
    login: method<{ operation: 'start' | 'cancel' | 'state' }, GitHubLoginState>({ mutates: true }),
    /** The account's open PRs and review requests (cached 60 s). */
    pullRequests: method<{ refresh?: boolean }, PullRequestsResult>({ timeoutMs: 120_000 }),
  },
})

declare module '@kernel/rpc/contract' {
  interface MachineCapabilityRegistry {
    github: typeof githubCapability
  }
}
