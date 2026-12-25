import type { ByteDuplex } from '@kernel/rpc/contract'

/** The two ends of one connection. */
export function duplexPair(): [ByteDuplex, ByteDuplex] {
  const data: Array<(bytes: Uint8Array) => void> = [() => {}, () => {}]
  const close: Array<(reason?: string) => void> = [() => {}, () => {}]
  let closed = false
  const end = (self: 0 | 1): ByteDuplex => ({
    write: (bytes) => { if (!closed) queueMicrotask(() => data[1 - self](bytes)) },
    onData: (listener) => { data[self] = listener },
    onClose: (listener) => { close[self] = listener },
    close: (reason) => {
      if (closed) return
      closed = true
      queueMicrotask(() => close.forEach((listener) => listener(reason)))
    },
  })
  return [end(0), end(1)]
}
