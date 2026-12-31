// One open workspace: builds the workspace, service and panel modules with
// their deps, wires them to each other and registers their capabilities and
// `cate` API handlers on an rpc server of its own. `entry.ts` owns the machine
// around it (socket, network, settings, power) and calls this each time a
// workspace opens.

import path from 'node:path'
import { RpcError } from '@kernel/rpc/contract'
import { RpcServer } from '@kernel/rpc/runtime'
import type { Logger } from '@kernel/log/contract'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { apiCapability } from '@kernel/api/contract'
import { ApiRouter, ApiTokenRegistry, acceptCallerHello, apiCapabilityImpl, registerKernelApi } from '@kernel/api/runtime'
import type { MachineSettingsStore } from '@kernel/settings/runtime'
import type { MachineSettings } from '@panels/settings'
import { isInside, machineDir, workspaceDataDir, workspacesDir } from '@runtime/data/node'
import { ensureDataDir, openSecretsFile, type DataPaths } from '@runtime/data/runtime'
import { createBusyRegistry, type ListedWorkspace, type OpenWorkspace } from '@runtime/workspaces/runtime'
import { workspaceCapability } from '@workspace/lifecycle/contract'
import { createTrustGate, workspaceCapabilityImpl } from '@workspace/lifecycle/runtime'
import { PANEL_TITLE_CHOSEN_FIELD, documentCapability, findNote, findSkill, presenceCapability, type PanelRecord } from '@workspace/document/contract'
import {
  createDocumentService,
  createPresence,
  documentCapabilityImpl,
  presenceCapabilityImpl,
  registerDocumentApi,
} from '@workspace/document/runtime'
import { fileCapability, searchCapability } from '@workspace/files/contract'
import { fileApi } from '@workspace/files/contract/api'
import {
  createFilesRuntime,
  ensureCateGitignore,
  fileCapabilityImpl,
  pathCompareKey,
  realpathAllowingMissing,
  searchCapabilityImpl,
} from '@workspace/files/runtime'
import { vcsCapability } from '@workspace/repository/contract'
import { createRepositoryRuntime, vcsCapabilityImpl, type GithubAccount } from '@workspace/repository/runtime'
import { skillsCapability } from '@workspace/skills/contract'
import { createSkillsRuntime, skillsCapabilityImpl } from '@workspace/skills/runtime'
import { createConnectedEditors, type SharedEditor } from '@workspace/relations/runtime'
import { RELATION_CONTEXT_MODE_FIELD, relationChangeProblem, type RelationRoleOf } from '@workspace/relations/contract'
import { processCapability } from '@services/terminal/contract'
import {
  createCateCliRuntime,
  createTerminalService,
  processCapabilityImpl,
  snapshotProcessTree,
} from '@services/terminal/runtime'
import { browserDataCapability } from '@services/browser/contract'
import { browserDataCapabilityImpl, createBrowserDataRuntime } from '@services/browser/runtime'
import { agentsCapability } from '@services/agents/contract'
import { agentApi } from '@services/agents/contract/api'
import { notificationsCapability, type NotificationEvent } from '@workspace/notifications/contract'
import { createNotifications, notificationsCapabilityImpl, registerNotificationApi } from '@workspace/notifications/runtime'
import { CATE_API } from '@panels/api'
import {
  type MachineAgents,
  createAgentsRuntime,
  withoutInheritedHookIdentity,
  type AgentStartPorts,
  type AgentsDocument,
} from '@services/agents/runtime'
import { sessionCapability, surfaceCapability } from '@panels/framework/contract'
import {
  createPanelFactory,
  createPanelRegistry,
  createSessionHost,
  createSurfaceBroker,
  sessionCapabilityImpl,
  type PanelSession,
} from '@panels/framework/runtime'
import { PANEL_RUNTIMES, type PanelPorts, type PanelRuntime, type PanelServices } from '@panels/runtime'
import { onQuarantine, removeStrayTemporaries } from '@kernel/state/node'
import { installLayout, RUNTIME_BUILD } from '../contract'

export interface WorkspaceDeps {
  cateHome: string
  /** The machine's socket: `CATE_SOCKET` for terminals. */
  endpoint: string
  version: string
  installDir: string
  /** The machine's settings, which every open workspace reads. */
  settings: MachineSettingsStore<MachineSettings>
  /** The machine's agent CLIs, which every workspace starts agents from. */
  agents: MachineAgents
  /** The machine's GitHub account, which skills are read with. */
  github: Pick<GithubAccount, 'token'>
  log: Logger
  /** A notification event, for devices that are away. */
  notifyAway: (event: NotificationEvent) => void
  /** Panel types; default `PANEL_RUNTIMES`. */
  panels?: readonly PanelRuntime[]
  /** Counts work toward `runtime.perf` counters. */
  countPerf?: (name: string) => void
}

export type Workspace = ReturnType<typeof composeWorkspace>

/** Builds a workspace over its data directory; `start` restores it. */
export async function openWorkspace(deps: WorkspaceDeps, listed: () => ListedWorkspace): Promise<Workspace> {
  const paths = await ensureDataDir(workspaceDataDir(listed().id, deps.cateHome))
  // Nobody else writes there: temporary files are what a forced exit left.
  await removeStrayTemporaries([paths.dir, paths.sessions, paths.buffers])
  return composeWorkspace(deps, listed, paths)
}

function composeWorkspace(deps: WorkspaceDeps, listed: () => ListedWorkspace, paths: DataPaths) {
  const { id, root } = listed()
  const log = deps.log.child(id)
  const layout = installLayout(deps.installDir, process.platform)
  const baseEnv = () => withoutInheritedHookIdentity(process.env)
  const offs: (() => void)[] = []
  // The store outlives this workspace: whatever subscribes here ends with it.
  const settings: MachineSettingsStore<MachineSettings> = {
    ...deps.settings,
    subscribe(listener) {
      const off = deps.settings.subscribe(listener)
      offs.push(off)
      return off
    },
  }
  const lifecycle = createLifecycleBus()
  const rpc = new RpcServer({
    version: deps.version,
    build: RUNTIME_BUILD,
    lifecycle,
    // Refuses unknown caller tokens.
    acceptHello: (hello) => acceptCallerHello(router, hello),
  })
  const busy = createBusyRegistry()
  const secrets = openSecretsFile(paths.secrets)

  // ---- Workspace --------------------------------------------------------------

  const trust = createTrustGate({ file: paths.trust })
  const files = createFilesRuntime({
    root,
    dataPaths: paths,
    cateDirs: [machineDir(deps.cateHome), workspacesDir(deps.cateHome)],
    trust,
    log: log.child('files'),
  })
  const document = createDocumentService({ file: paths.document, log: log.child('document') })
  const presence = createPresence({ lifecycle })
  const prepareCateDir = (cateDir: string) => ensureCateGitignore(path.dirname(cateDir))

  const checkoutKeys = async (): Promise<Map<string, string>> => {
    const all = [root, ...files.paths.checkouts()]
    const keys = await Promise.all(all.map(async (dir) => pathCompareKey(await realpathAllowingMissing(dir))))
    return new Map(keys.map((key, i) => [key, all[i]]))
  }
  /** The root or one of its worktree checkouts, canonicalized. */
  const resolveCheckout = async (cwd: string | undefined): Promise<string> => {
    if (!cwd) return root
    const real = await files.paths.strict(cwd)
    const checkout = (await checkoutKeys()).get(pathCompareKey(real))
    if (!checkout) throw new RpcError('rejected', `${cwd} is not a checkout of this workspace`)
    return checkout
  }

  /** `files.readable`, with the copy in the checkout `panelId` is in. */
  const readableFor = (file: Parameters<typeof files.readable>[0], panelId?: string): Promise<string> => {
    const { panels, worktrees } = document.get()
    const worktreeId = panelId ? panels[panelId]?.worktreeId : undefined
    return files.readable(file, worktreeId ? worktrees[worktreeId]?.path : undefined)
  }

  // Skills sync into new checkouts, so the repository reaches skills late.
  let syncCheckout: ((checkout: string) => Promise<unknown>) | undefined
  const repository = createRepositoryRuntime({
    root,
    env: baseEnv,
    trust,
    paths: {
      resolveDir: (dir) => files.paths.strict(dir),
      addCheckout: (p) => files.paths.addCheckout(p),
      removeCheckout: (p) => files.paths.removeCheckout(p),
    },
    document: {
      apply: async (op) => { document.apply(op) },
      get: () => document.get(),
    },
    checkRemoval: async (removing, discard) => { await host?.checkRemovalNow(removing, discard) },
    log: log.child('repository'),
    watch: (dir, onChange) => files.watch(dir, (changedPath) => onChange(changedPath)),
    prepareCateDir,
    onWorktreeCreated: async (meta) => { await syncCheckout?.(meta.path) },
  })

  const skills = createSkillsRuntime({
    root,
    dataPaths: paths,
    trust,
    document,
    cliEnabled: () => settings.get('cliEnabled'),
    bundledSkillsDir: layout.skills,
    githubToken: () => deps.github.token(),
    listCheckouts: () => files.paths.checkouts(),
    ensureCateGitignore: prepareCateDir,
    log: log.child('skills'),
  })
  syncCheckout = (checkout) => skills.syncCheckout(checkout)
  settings.subscribe((_values, patch) => {
    if ('cliEnabled' in patch) void skills.sync()
  })

  // Sessions and panel types come later; both are looked up when needed.
  let sessionOf: (panelId: string) => PanelSession | undefined = () => undefined
  let relationRole: RelationRoleOf = () => undefined
  let placeholderType: (type: string) => boolean = () => false
  let hostsAgent: (type: string) => boolean = () => false
  const connectedEditors = createConnectedEditors({
    document: { get: () => document.get(), subscribe: (listener) => document.subscribe(() => listener()) },
    editor: (panelId) => sharedEditor(sessionOf(panelId)),
    relationRole: (type) => relationRole(type),
  })
  // Placeholders can receive a connection before becoming the picked panel type.
  document.guardChanges((change, doc) => relationChangeProblem(change, doc, relationRole, placeholderType))

  // ---- The `cate` API ---------------------------------------------------------

  const tokens = new ApiTokenRegistry(id)
  // Sessions come later; the router only calls them once serving.
  let host: ReturnType<typeof createSessionHost> | undefined
  const router = new ApiRouter({
    namespaces: CATE_API,
    document: {
      panel: (id) => apiPanel(document.get().panels[id]),
      panels: () => Object.values(document.get().panels).map((record) => apiPanel(record)!),
    },
    presence,
    sessions: {
      handleApi: (panelId, method, args, ctx) => {
        if (!host) throw new RpcError('gone', `panel ${panelId} is gone`)
        return host.handleApi(panelId, method, args, ctx)
      },
    },
    settings: { get: (key) => settings.get(key as never) },
    tokens,
  })
  // A removed panel's CLI tokens die with it.
  offs.push(document.subscribe(({ before, doc }) => {
    for (const id of Object.keys(before.panels)) if (!doc.panels[id]) tokens.revokePanel(id)
  }))

  // ---- Services ---------------------------------------------------------------

  const terminal = createTerminalService({
    root,
    logDir: paths.terminalLogs,
    trust,
    settings: {
      getAll: () => settings.getAll(),
      subscribe: (listener) => settings.subscribe((values) => listener(values)),
    },
    log: log.child('terminal'),
    env: baseEnv,
    resolveCwd: (cwd) => files.paths.cwd(cwd),
    // Background cadence while no connected client has the person's attention.
    attended: () => presence.clients().some((client) => client.attentive),
    ...(deps.countPerf ? { countPerf: deps.countPerf } : {}),
  })
  // A PTY's CLI token dies with its process, and every one when trust is
  // revoked (revoking ends the processes too).
  const terminalCli = createCateCliRuntime({
    launcherDir: paths.terminalCli,
    nodePath: process.execPath,
    cliPath: layout.cateCli,
    socketPath: deps.endpoint,
    mintToken: (panelId) => tokens.issue({ kind: 'cli', panelId }).token,
    revokeToken: (token) => tokens.revoke(token),
  })
  offs.push(terminal.registerEnvContributor(terminalCli.envForTerminal))
  offs.push(terminal.onExit(terminalCli.forgetTerminal))

  const browserData = createBrowserDataRuntime({
    dataPaths: paths,
    secrets,
    paths: { validate: (p) => files.paths.strict(p) },
  })

  // Notification events: agents and the runtime publish, clients and
  // push delivery follow.
  const notifications = createNotifications()
  // A state file that could not be read was reset; the person hears of it,
  // with where the old one went, even when no client was there yet. One of
  // another workspace is that one's to tell; one of the machine is told of by
  // the first open workspace only.
  offs.push(onQuarantine(({ file, backup }) => {
    if (isInside(workspacesDir(deps.cateHome), file) && !isInside(paths.dir, file)) return false
    notifications.keep({
      kind: 'runtime.warning',
      title: 'A Cate file could not be read',
      body: `${file} was reset to its defaults. The unreadable file was kept as ${backup}.`,
    })
    return true
  }))
  offs.push(notifications.subscribe(deps.notifyAway))

  // Terminal panels provide these once the session host exists.
  const ports: PanelPorts = {}
  const agentTerminals = lateAgentTerminals(() => ports.agentTerminals)

  const agentsRuntime = createAgentsRuntime({
    workspaceId: id,
    root,
    agentsDir: paths.agents,
    patchHistory: repository.patchHistory,
    pullRequestNumber: (cwd) => Object.values(document.get().worktrees).find((tree) => path.resolve(tree.path) === path.resolve(cwd))?.prNumber,
    trust,
    machine: deps.agents,
    settings: {
      agentHookInjection: () => settings.get('agentHookInjection'),
    },
    env: baseEnv,
    onAgentSettingsChange: (listener) => settings.subscribe((_values, patch) => {
      if ('agentHookInjection' in patch) listener()
    }),
    enableAgent: async (agentId) => {
      const { [agentId]: chosen, ...others } = settings.get('agentHookInjection')
      if (chosen !== 'off') return
      settings.set('agentHookInjection', others)
      await settings.flushDurable()
    },
    document: agentsDocument(document),
    resolveCheckout,
    snapshot: snapshotProcessTree,
    notify: (event) => notifications.publish(event),
    flushConnected: (panelId) => connectedEditors.flush(panelId),
    readableFile: readableFor,
    panelContent: async (panelId) => (await sessionOf(panelId)?.flowContent()) ?? null,
    skills,
    relationRole: (type) => relationRole(type),
    hostsAgent: (type) => hostsAgent(type),
    log: log.child('agents'),
    terminal,
    start: {
      terminals: agentTerminals,
      worktrees: {
        async create(name) {
          const meta = await repository.createWorktree({ branch: name })
          return { id: meta.id, path: meta.path }
        },
        async remove(worktreeId) {
          await repository.removeWorktree({ worktreeId, force: true, deleteBranch: true })
        },
      },
    },
  })

  const panelTitle = (panelId: string | null | undefined) => (panelId ? document.get().panels[panelId]?.title : undefined) || undefined
  offs.push(busy.contribute(
    'agents',
    () => agentsRuntime.busy().length > 0,
    () => agentsRuntime.busy().map((panelId) => ({ kind: 'agents' as const, panelId, label: panelTitle(panelId) ?? 'Agent' })),
  ))
  // A program in a terminal, unless it is an agent: the agent counts while
  // it runs a turn, not while it waits at its prompt.
  offs.push(busy.contribute(
    'commands',
    () => terminal.busy(new Set(agentsRuntime.hosting())),
    () => {
      const hosting = new Set(agentsRuntime.hosting())
      return terminal.list().flatMap((t) => t.alive && t.activity.type === 'running' && !(t.panelId && hosting.has(t.panelId))
        ? [{ kind: 'commands' as const, ...(t.panelId ? { panelId: t.panelId } : {}), label: t.activity.processName }]
        : [])
    },
  ))

  offs.push(registerKernelApi(router))
  offs.push(router.registerService(fileApi, {
    store: async ({ name, data }, { caller }) => ({ path: await readableFor({ name, bytes: Buffer.from(data, 'base64') }, caller.panelId) }),
  }))
  offs.push(router.registerService(agentApi, agentsRuntime.apiHandlers()))
  offs.push(registerNotificationApi(router, { notifications, panelTitle }))

  // ---- Panels -----------------------------------------------------------------

  const services: PanelServices = {
    root,
    settings,
    document,
    files,
    repository,
    connectedEditors,
    terminal,
    browserData,
    agents: agentsRuntime,
  }
  const modules = (deps.panels ?? PANEL_RUNTIMES).map((panel) => panel(services))
  const registry = createPanelRegistry(modules.map(({ definition, session }) => ({ definition, session })))
  relationRole = (type) => registry.get(type)?.definition.relation
  placeholderType = (type) => registry.get(type)?.definition.placeholder === true
  hostsAgent = (type) => registry.get(type)?.definition.hostsAgent === true
  const broker = createSurfaceBroker({ presence })
  host = createSessionHost({
    document,
    registry,
    surfaces: broker,
    sessionFile: (panelId) => paths.session(panelId),
    log: log.child('sessions'),
  })
  const sessions = host
  sessionOf = (panelId) => sessions.session(panelId)
  // A client's removal that would lose a panel's work is refused `dirty`.
  document.guardRemovals((removing, discard) => sessions.checkRemoval(removing, discard))
  const factory = createPanelFactory({ document, registry })
  for (const module of modules) {
    const provided = module.attach?.({ host, factory, router, surfaces: broker, rpc })
    if (provided?.agentTerminals) ports.agentTerminals = provided.agentTerminals
  }

  offs.push(registerDocumentApi(router, {
    document,
    presence,
    checkRemoval: (removing, discard) => sessions.checkRemovalNow(removing, discard),
    skillNames: () => skills.state().skills.map((skill) => skill.name),
    createPanel: (type, request) => factory.createPanel(type, { ...request }),
  }))

  // ---- Capabilities -----------------------------------------------------------

  rpc.register(workspaceCapability, workspaceCapabilityImpl({ trust, info: () => ({ workspaceId: id, root, name: listed().name }) }))
  rpc.register(documentCapability, documentCapabilityImpl(document, presence))
  rpc.register(presenceCapability, presenceCapabilityImpl(presence))
  rpc.register(fileCapability, fileCapabilityImpl(files))
  rpc.register(searchCapability, searchCapabilityImpl(files))
  rpc.register(vcsCapability, vcsCapabilityImpl(repository))
  rpc.register(skillsCapability, skillsCapabilityImpl(skills))
  rpc.register(processCapability, processCapabilityImpl(terminal))
  rpc.register(browserDataCapability, browserDataCapabilityImpl(browserData))
  rpc.register(agentsCapability, agentsRuntime.capability())
  rpc.register(notificationsCapability, notificationsCapabilityImpl(notifications))
  rpc.register(sessionCapability, sessionCapabilityImpl({ host, presence }))
  rpc.register(surfaceCapability, broker.capability())
  rpc.register(apiCapability, apiCapabilityImpl(router))

  // ---- Trusted work -----------------------------------------------------------

  // Work that runs repository config or `.cate/` content: at start once
  // trusted, and again when trust is granted.
  const reconcileWorktrees = async () => {
    if (!trust.isTrusted()) return
    await repository.reconcileWorktrees()
      .catch((err: Error) => log.warn('reconciling worktrees failed: %s', err.message))
  }
  const restoreSkills = async () => {
    await skills.restore().catch((err: Error) => log.warn('restoring skills failed: %s', err.message))
  }
  // Granting runs the trusted work; revoking ends every process the
  // workspace runs (terminals) and stops the git monitors.
  offs.push(trust.onChange((state) => {
    repository.trustChanged()
    if (state.trusted) {
      void reconcileWorktrees().then(restoreSkills)
      return
    }
    void skills.rescan()
    for (const term of terminal.list()) if (term.alive) terminal.kill(term.id)
    terminalCli.dispose()
  }))

  return {
    id,
    root,
    paths,
    rpc,
    busy,
    programs: () => terminal.busy(),
    clients: () => presence.clients(),
    trust,
    files,
    document,
    presence,
    router,
    tokens,
    terminal,
    agents: agentsRuntime,
    notifications,
    host,
    /** Page operations on clients' surfaces. */
    surfaces: broker,
    /** Restores unsaved buffers, worktree checkouts (sessions in a checkout
     *  need it in the path scope) and panel sessions; skills missing here are
     *  fetched after. */
    async start(): Promise<void> {
      await files.buffers.restore()
      await reconcileWorktrees()
      await sessions.restore()
      connectedEditors.reconcile()
      void restoreSkills()
    },
    /** Writes the state files, then ends sessions and modules, which write
     *  theirs. A step that fails does not keep the others from running, and
     *  none that hangs keeps terminals and agents from ending. */
    async close(): Promise<void> {
      const attempt = async (step: () => unknown): Promise<void> => {
        try { await step() } catch (err) { log.error('closing failed in part: %O', err) }
      }
      // Started in this order, without waiting for one another.
      await Promise.all([
        // First: a deadline must not cut off a change made just before.
        () => secrets.flushSync(),
        () => document.flush(),
        () => rpc.close(),
        ...offs.splice(0).reverse(),
        () => sessions.dispose(),
        () => broker.dispose(),
        () => connectedEditors.dispose(),
        () => agentsRuntime.dispose(),
        () => terminal.shutdown(),
      ].map(attempt))
      for (const step of [
        () => terminalCli.dispose(),
        () => repository.dispose(),
        () => presence.dispose(),
        () => skills.dispose(),
        () => files.dispose(),
        () => browserData.dispose(),
        () => document.dispose(),
        () => trust.flush(),
        () => trust.dispose(),
        () => secrets.dispose(),
      ]) await attempt(step)
    },
  } satisfies OpenWorkspace & Record<string, unknown>
}

// ---- Adapters ----------------------------------------------------------------

function apiPanel(record: PanelRecord | undefined) {
  if (!record) return undefined
  const group = record.fields.placementGroupId
  return { id: record.id, type: record.type, ...(typeof group === 'string' ? { placementGroupId: group } : {}) }
}

function sharedEditor(session: unknown): SharedEditor | undefined {
  const candidate = session as Partial<SharedEditor> | undefined
  return candidate && typeof candidate.setShared === 'function' && typeof candidate.flushShared === 'function'
    ? candidate as SharedEditor
    : undefined
}

/** The document as the agents service reads and writes it. The relation
 *  context mode and the user's own title live in record fields. */
function agentsDocument(document: ReturnType<typeof createDocumentService>): AgentsDocument {
  const update = (panelId: string, patch: { title?: string; fields?: Record<string, string> }) => {
    try {
      document.apply({ kind: 'updatePanel', id: panelId, patch })
    } catch { /* the panel is gone */ }
  }
  return {
    panel: (panelId) => document.get().panels[panelId],
    panels: () => Object.values(document.get().panels),
    relations: () => Object.values(document.get().relations),
    note: (noteId) => findNote(document.get(), noteId),
    skill: (skillId) => findSkill(document.get(), skillId),
    worktreePath: (worktreeId) => document.get().worktrees[worktreeId]?.path,
    setRelationContextMode: (panelId, mode) => update(panelId, { fields: { [RELATION_CONTEXT_MODE_FIELD]: mode } }),
    setTitleFromAgent(panelId, title) {
      const record = document.get().panels[panelId]
      if (!record || record.fields[PANEL_TITLE_CHOSEN_FIELD] === true || record.title === title) return
      update(panelId, { title })
    },
    onChange: (listener) => document.subscribe(() => listener()),
  }
}

/** Agent terminals from the terminal type's port; without one, starting an
 *  agent in a terminal fails with `unsupported`. */
function lateAgentTerminals(port: () => AgentStartPorts['terminals'] | undefined): AgentStartPorts['terminals'] {
  const get = (): AgentStartPorts['terminals'] => {
    const terminals = port()
    if (!terminals) throw new RpcError('unsupported', 'this runtime has no terminal panels')
    return terminals
  }
  return {
    create: (params) => get().create(params),
    relaunch: (panelId, params) => get().relaunch(panelId, params),
    state: (panelId) => port()?.state(panelId) ?? null,
    areaWorktree: (target) => port()?.areaWorktree(target),
    refresh: async (panelId) => { await port()?.refresh(panelId) },
  }
}
