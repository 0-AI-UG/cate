import { useEffect, useState } from 'react'
import type { RuntimeClientInfo } from '@runtime/daemon/contract'
import { useMachine } from '../../kernel/rpc'

const NONE: readonly RuntimeClientInfo[] = []

/** Every client connected to a machine, live; none until it answered. */
export function useConnectedClients(machine: string): readonly RuntimeClientInfo[] {
  const api = useMachine(machine)
  // With who said it: another machine's clients never show as this one's.
  const [said, setSaid] = useState<{ api: typeof api; clients: RuntimeClientInfo[] } | null>(null)
  useEffect(() => {
    if (!api) return
    const watch = api.runtime.clients(undefined, { resume: true })
    watch.onEvent((clients) => setSaid({ api, clients }))
    // It ends with the connection: nobody is known to be there then.
    const ended = () => setSaid((now) => (now?.api === api ? null : now))
    watch.done.then(ended, ended)
    return () => watch.cancel()
  }, [api])
  return api !== null && said?.api === api ? said!.clients : NONE
}
