// Browser partitions and their loopback web proxies. One partition per
// workspace of a machine (`workspacePartition`, shared by its browser panels). Connections allowed to reach this machine's network use
// Chromium's native networking; others use the workspace proxy, including
// loopback. The proxy reaches loopback
// ports through a renderer that holds the workspace connection: main asks it
// for a pipe per connection (`dialLoopback` there is the transport's choice).

import type { Session } from 'electron'
import type { ByteDuplex } from '@kernel/rpc/contract'
import { createLogger } from '@kernel/log/contract'
import { isWorkspaceId } from '@runtime/data/contract'
import { workspacePartition } from '@services/browser/contract'
import { createProxyCredentials, startLoopbackProxy, type LoopbackProxy, type ProxyCredentials } from './loopbackProxy'
import { authenticatedBrowserProxy, browserProxyConfig } from './browserProxy'

const log = createLogger('web')

export interface LoopbackDialer {
  readonly id: number
  isDestroyed(): boolean
  /** Asks this renderer for a pipe to `port` on the partition's machine. */
  dial(partition: string, port: number): Promise<ByteDuplex>
}

export interface WebPartitionsDeps {
  session(partition: string): Pick<Session, 'setProxy' | 'closeAllConnections'>
  /** The client's `browserProxyUrl`. */
  upstream(): string | undefined
  /** Seam for tests. */
  startProxy?: typeof startLoopbackProxy
}

export interface WebPartitions {
  readonly credentials: ProxyCredentials
  /** Prepares the workspace's partition and registers `dialer` for its
   *  loopback requests; the partition name. `reachesClientNetwork`: the
   *  dialer's connection is on this machine's network. */
  partitionFor(workspace: { machineId: string; workspaceId: string; reachesClientNetwork: boolean }, dialer: LoopbackDialer): Promise<string>
  release(partition: string, dialerId: number): void
  /** Drops every registration of a renderer that went away. */
  releaseDialer(dialerId: number): void
  /** True for a workspace partition whose network policy is in place. */
  isPrepared(partition: string): boolean
  /** Reapply changed client proxy settings to every prepared partition. */
  refresh(): Promise<void>
  /** Answers Chromium's proxy auth challenge for our proxies. */
  credentialsFor(host: string, port: number): ProxyCredentials | null
  close(): Promise<void>
}

export function createWebPartitions(deps: WebPartitionsDeps): WebPartitions {
  const credentials = createProxyCredentials()
  const startProxy = deps.startProxy ?? startLoopbackProxy
  const proxies = new Map<string, Promise<LoopbackProxy>>()
  const ports = new Set<number>()
  const prepared = new Set<string>()
  const dialers = new Map<string, LoopbackDialer[]>()
  // False once any connection to the workspace said it does not reach this
  // machine's network: the private ranges stay refused for its partition.
  const reaches = new Map<string, boolean>()
  const configuring = new Map<string, Promise<void>>()
  const configured = new Map<string, string>()

  const dialLoopback = async (partition: string, port: number): Promise<ByteDuplex> => {
    const live = (dialers.get(partition) ?? []).filter((d) => !d.isDestroyed())
    dialers.set(partition, live)
    if (live.length === 0) throw new Error(`no window is connected to ${partition}`)
    let lastError: unknown
    for (const dialer of live) {
      try { return await dialer.dial(partition, port) } catch (error) { lastError = error }
    }
    throw lastError
  }

  const ensureProxy = (partition: string): Promise<LoopbackProxy> => {
    let proxy = proxies.get(partition)
    if (!proxy) {
      proxy = (async () => {
        const started = await startProxy({
          credentials,
          upstream: deps.upstream,
          reachesClientNetwork: () => reaches.get(partition) === true,
          dialLoopback: (port) => dialLoopback(partition, port),
        })
        ports.add(started.port)
        return started
      })()
      proxies.set(partition, proxy)
      proxy.catch(() => proxies.delete(partition))
    }
    return proxy
  }

  const prepare = (partition: string): Promise<void> => {
    // Serialize settings changes and stricter connection policies. A later
    // caller must never inherit an in-flight, less restrictive configuration.
    const task = (configuring.get(partition) ?? Promise.resolve()).catch(() => {}).then(async () => {
      const session = deps.session(partition)
      for (;;) {
        const native = reaches.get(partition) === true
        const upstream = deps.upstream()
        const key = JSON.stringify([native, upstream ?? ''])
        if (configured.get(partition) === key && prepared.has(partition)) return
        prepared.delete(partition)
        const proxy = native ? null : await ensureProxy(partition)
        await session.setProxy(proxy ? {
          mode: 'fixed_servers',
          proxyRules: `http://127.0.0.1:${proxy.port}`,
          proxyBypassRules: '<-loopback>',
        } : browserProxyConfig(upstream))
        // Do not reuse direct sockets after a policy downgrade, or sockets to
        // a previous upstream proxy after a settings change.
        if (configured.has(partition)) await session.closeAllConnections()
        configured.set(partition, key)
        // Policy or settings may have changed during setProxy. Finish applying
        // them before allowing even the first caller to mount a webview.
        if (native !== (reaches.get(partition) === true) || upstream !== deps.upstream()) continue
        prepared.add(partition)
        log.info('partition %s uses %s networking', partition, proxy ? 'protected workspace proxy' : 'Chromium')
        return
      }
    })
    configuring.set(partition, task)
    return task
  }

  return {
    credentials,
    async partitionFor({ machineId, workspaceId, reachesClientNetwork }, dialer) {
      if (!isWorkspaceId(machineId) || !isWorkspaceId(workspaceId)) throw new Error('invalid workspace')
      const partition = workspacePartition(machineId, workspaceId)
      reaches.set(partition, (reaches.get(partition) ?? true) && reachesClientNetwork)
      const list = dialers.get(partition) ?? []
      if (!list.some((d) => d.id === dialer.id)) list.push(dialer)
      dialers.set(partition, list)
      await prepare(partition)
      return partition
    },
    release(partition, dialerId) {
      const list = dialers.get(partition)
      if (list) dialers.set(partition, list.filter((d) => d.id !== dialerId))
    },
    releaseDialer(dialerId) {
      for (const [partition, list] of dialers) dialers.set(partition, list.filter((d) => d.id !== dialerId))
    },
    isPrepared: (partition) => prepared.has(partition),
    refresh: async () => { await Promise.all([...reaches.keys()].map(prepare)) },
    credentialsFor(host, port) {
      if (host === '127.0.0.1' && ports.has(port)) return credentials
      const upstream = authenticatedBrowserProxy(deps.upstream())
      return upstream?.host === host && upstream.port === port ? upstream.credentials : null
    },
    async close() {
      await Promise.allSettled(configuring.values())
      const all = [...proxies.values()]
      proxies.clear()
      await Promise.allSettled(all.map(async (p) => (await p).close()))
      // A failed update installer can leave this client running. Refresh must
      // then recreate its proxies instead of reusing their closed ports.
      prepared.clear()
      ports.clear()
    },
  }
}
