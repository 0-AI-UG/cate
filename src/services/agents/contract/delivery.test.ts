import { createServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import { afterEach, expect, it } from 'vitest'
import { DELIVERY_JS } from './delivery'

type Deliver = (url: string, headers: object, body: string) => Promise<void>
const { deliver, briefly } = new Function(`${DELIVERY_JS}\nreturn { deliver, briefly }`)() as { deliver: Deliver; briefly: (delivery: Promise<void>) => Promise<void> }

let close = () => {}
afterEach(() => { close() })
/** Cate, which answers only once it hung up `busy` times. */
async function cate(busy: number) {
  const got: string[] = []
  const server = createServer((request, response) => {
    let text = ''
    request.on('data', (chunk) => { text += chunk })
    request.on('end', () => { if (busy-- > 0) request.socket.destroy(); else { got.push(text); response.end() } })
  })
  close = () => { server.close(); server.closeAllConnections() }
  await new Promise<void>((resolve) => { server.listen(0, '127.0.0.1', resolve) })
  return { got, url: `http://127.0.0.1:${(server.address() as AddressInfo).port}` }
}

it('tells Cate once it answers again, however often it hung up', async () => {
  const { got, url } = await cate(5)
  await deliver(url, {}, 'turn over')
  expect(got).toEqual(['turn over'])
}, 10_000)

it('gives up at once when Cate is gone', async () => {
  const { url } = await cate(0)
  close()
  await deliver(url, {}, 'turn over')
}, 2000)

it('holds the agent up only for a moment', async () => {
  await briefly(new Promise(() => {}))
}, 4000)
