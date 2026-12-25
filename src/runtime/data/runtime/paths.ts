import { promises as fs } from 'node:fs'
import path from 'node:path'
import { MACHINE_FILES, WORKSPACE_FILES } from '../contract'
import { machineDir } from '../node'

const within = <T extends Record<string, string>>(dir: string, files: T) => ({
  dir,
  ...(Object.fromEntries(Object.entries(files).map(([key, name]) => [key, path.join(dir, name)])) as { [K in keyof T]: string }),
})

/** Absolute paths of everything that belongs to the machine. */
export function machinePaths(cateHomeDir: string) {
  return within(machineDir(cateHomeDir), MACHINE_FILES)
}

export type MachinePaths = ReturnType<typeof machinePaths>

/** Absolute paths of everything in one workspace data directory. */
export function dataPaths(dataDir: string) {
  const files = within(dataDir, WORKSPACE_FILES)
  return {
    ...files,
    session: (panelId: string) => path.join(files.sessions, `${safeName(panelId)}.json`),
    buffer: (hash: string) => path.join(files.buffers, `${safeName(hash)}.bin`),
  }
}

export type DataPaths = ReturnType<typeof dataPaths>

function safeName(name: string): string {
  if (!/^[A-Za-z0-9._-]+$/.test(name) || name === '.' || name === '..') throw new Error(`invalid file name '${name}'`)
  return name
}

/** Creates the directory with mode 0700, tightening it if it already exists. */
async function ensurePrivateDir(dir: string): Promise<void> {
  await fs.mkdir(dir, { recursive: true, mode: 0o700 })
  await fs.chmod(dir, 0o700)
}

export async function ensureMachineDir(cateHomeDir: string): Promise<MachinePaths> {
  const paths = machinePaths(cateHomeDir)
  await ensurePrivateDir(paths.dir)
  return paths
}

export async function ensureDataDir(dataDir: string): Promise<DataPaths> {
  await ensurePrivateDir(dataDir)
  return dataPaths(dataDir)
}
