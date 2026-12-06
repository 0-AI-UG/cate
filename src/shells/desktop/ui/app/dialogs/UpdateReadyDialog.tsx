// The "update ready" dialog, shown once the desktop updater has downloaded
// an update. "Restart now" quits and installs; "Install when I quit" leaves
// it staged. A dismissed version stays quiet until a newer one arrives or the
// person checks for updates again.

import { useCallback, useEffect, useState } from 'react'
import { Clock, RotateCw as ArrowClockwise } from 'lucide-react'
import { ListRow, Modal, Spinner, useListNavigation } from '../../kernel/interaction'
import { useDesktopPort, type DesktopPort, type UpdateStatus } from '../desktop'

export function UpdateReadyDialog(): JSX.Element | null {
  const port = useDesktopPort()
  return port ? <UpdateReadyDialogWith port={port} /> : null
}

function UpdateReadyDialogWith({ port }: { port: DesktopPort }): JSX.Element | null {
  const [version, setVersion] = useState<string | null>(null)
  const [dismissed, setDismissed] = useState(false)
  const [restarting, setRestarting] = useState(false)

  useEffect(() => {
    const apply = (status: UpdateStatus): void => {
      if (status.state === 'downloaded') {
        setVersion(status.version)
        setDismissed(status.dismissed === true)
      } else if (status.state === 'error') {
        setVersion(null)
        setRestarting(false)
      }
    }
    let active = true
    let receivedEvent = false
    const unsubscribe = port.onUpdateStatus((status) => {
      receivedEvent = true
      apply(status)
    })
    // The download may have finished before this window mounted, pull current.
    port.updateStatus().then((status) => {
      if (active && !receivedEvent) apply(status)
    }).catch(() => {})
    return () => { active = false; unsubscribe() }
  }, [port])

  const open = version !== null && !dismissed

  const later = useCallback(() => {
    if (version) void port.dismissUpdate(version).catch(() => {})
  }, [port, version])

  const restart = useCallback(async () => {
    setRestarting(true)
    try {
      const ok = await port.quitAndInstallUpdate()
      // false → nothing staged or self-update not possible here; keep the modal
      // so the user can fall back to "Install when I quit".
      if (!ok) setRestarting(false)
    } catch {
      setRestarting(false)
    }
  }, [port])

  /** 0: Restart now; 1: Install when I quit. */
  const nav = useListNavigation({
    count: 2,
    isEnabled: () => !restarting,
    onPick: (index) => { if (index === 0) void restart(); else later() },
  })

  if (!open) return null

  return (
    <Modal
      title="Cate update ready"
      subtitle={<>Version <span className="font-mono">{version}</span> is downloaded</>}
      icon={<ArrowClockwise size={16} />}
      width={380}
      showClose={false}
      dismissable={!restarting}
      onClose={later}
      escapeLabel="Later"
      hints={nav.hints}
      bodyClassName="min-h-0 overflow-auto px-1.5 pb-1.5 pt-0.5"
    >
      <div
        role="listbox"
        aria-label="Update"
        tabIndex={0}
        autoFocus
        className="flex flex-col gap-px outline-none"
        onKeyDown={nav.onKeyDown}
      >
        <ListRow
          icon={restarting ? <Spinner size={14} /> : <ArrowClockwise size={14} />}
          label={restarting ? 'Restarting…' : 'Restart now'}
          detail={restarting ? undefined : 'workspaces keep running'}
          {...nav.rowProps(0)}
          active={nav.active === 0}
        />
        <ListRow
          icon={<Clock size={14} />}
          label="Install when I quit"
          {...nav.rowProps(1)}
        />
      </div>
    </Modal>
  )
}
