import { promises as fs } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { RpcError } from '@kernel/rpc/contract'
import type { CapabilityImpl } from '@kernel/rpc/runtime'
import type { workspacesCapability } from '../contract'
import type { Workspaces } from './workspaces'

export function workspacesCapabilityImpl(workspaces: Workspaces): CapabilityImpl<typeof workspacesCapability> {
  return {
    add: ({ root }) => workspaces.add(root),
    rename: ({ id, name }) => workspaces.rename(id, name),
    remove: ({ id, stop }) => workspaces.remove(id, stop === true),
    close: ({ id }) => workspaces.close(id),
    whenLeft: ({ id }, ctx) => workspaces.whenLeft(ctx.connection.client?.device.publicKey ?? '', id),
    async listFolders({ path: asked }) {
      const dir = fromHome(asked)
      const entries = await fs.readdir(dir, { withFileTypes: true })
        .catch(() => { throw new RpcError('rejected', `${dir} is not a folder`) })
      const dirs = await Promise.all(entries.map(async (entry) => {
        const folder = entry.isDirectory()
          || (entry.isSymbolicLink() && await fs.stat(path.join(dir, entry.name)).then((s) => s.isDirectory(), () => false))
        return folder ? [entry.name] : []
      }))
      return { path: dir, dirs: dirs.flat().sort(hiddenLast) }
    },
    async createFolder({ path: asked }) {
      const dir = fromHome(asked)
      await fs.mkdir(dir, { recursive: true })
        .catch((err: Error) => { throw new RpcError('rejected', `could not create ${dir}: ${err.message}`) })
      return { path: dir }
    },
    watch: (_params, sink) => workspaces.watch((list) => sink.emit(list)),
  }
}

function fromHome(asked: string): string {
  return path.resolve(os.homedir(), asked.replace(/^~(?=$|[\\/])/, '.'))
}

function hiddenLast(a: string, b: string): number {
  return Number(a.startsWith('.')) - Number(b.startsWith('.')) || a.localeCompare(b)
}
