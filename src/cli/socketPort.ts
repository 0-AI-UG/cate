// The CLI's connection to its workspace: a link over the machine's local
// socket (a named pipe on Windows) and in it the channel of the workspace its
// token names, identified by that token in `hello`.

import net from 'node:net'
import { IncompatibleVersionError, linkOver } from '@kernel/rpc/contract'
import { RpcClient, createCapabilityProxy } from '@kernel/rpc/client'
import { apiCapability, workspaceOfToken } from '@kernel/api/contract'
// The module itself, not the transports index: the CLI bundle must not pull
// in the network transports.
import { socketDuplex } from '@runtime/transports/node/local'
import { EnvError, type ApiCallPort } from './engine'

export function connectSocket(socketPath: string, token: string, version: string): ApiCallPort {
  const workspaceId = workspaceOfToken(token)
  if (!workspaceId) throw new EnvError('CATE_TOKEN is not a cate token')
  const socket = net.createConnection(socketPath)
  const client = new RpcClient({ version, identity: { caller: { token } } })
  const ready = client.attach(linkOver(socketDuplex(socket), 'stream').open(workspaceId))
  ready.catch(() => {})
  const api = createCapabilityProxy(client, apiCapability)
  return {
    async call(method, args, timeoutMs) {
      try {
        await ready
      } catch (err) {
        throw new EnvError(`cannot reach the workspace runtime at ${socketPath}: ${err instanceof Error ? err.message : String(err)}`)
      }
      if (client.state === 'incompatible') {
        throw new EnvError(new IncompatibleVersionError(version, client.remote?.version ?? 'unknown').message)
      }
      return api.call({ method, args }, { timeoutMs })
    },
    close() {
      client.close()
      socket.destroy()
    },
  }
}
