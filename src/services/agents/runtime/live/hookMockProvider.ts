import { createServer } from 'node:http'
import { randomUUID } from 'node:crypto'
import type { AddressInfo } from 'node:net'
import { gunzipSync } from 'node:zlib'

/** Only the model transport is fake. The installed CLI owns the session,
 * terminal environment and hook execution; this server never posts a hook. */
type MockToolCall = { id: string; name: string; arguments: Record<string, unknown> }

export type MockHookReply =
  | { type: 'text'; /** Keeps the reply streaming: for good, or until it resolves. */ hold?: boolean | Promise<void>; text?: string; promptTokens?: number }
  | { type: 'tool'; name: string; arguments: Record<string, unknown> | string; id?: string; /** Codex groups some of its tools. */ namespace?: string; /** Calls made at once with it. */ also?: MockToolCall[]; /** Said before the call. */ text?: string }
  | { type: 'error'; status?: number; message?: string }

export async function createHookMockProvider(options: {
  reply?: (input: Record<string, unknown>, protocol: string) => MockHookReply
} = {}) {
  const requests: string[] = []
  const inferenceAuthorization: Array<string | undefined> = []
  const modelInputs: Array<{ protocol: string; input: Record<string, unknown> }> = []
  const inputText: string[] = []
  // Unpredictable and absent from the prompt: proves the CLI used this fixture,
  // rather than an accidentally inherited account or external model endpoint.
  const answer = `cate-${randomUUID().slice(0, 8)}`
  const server = createServer((req, res) => {
    const chunks: Buffer[] = []
    req.on('data', (chunk: Buffer) => { chunks.push(chunk) })
    req.on('end', () => { void (async () => {
      const bytes = req.headers['content-encoding'] === 'gzip' ? gunzipSync(Buffer.concat(chunks)) : Buffer.concat(chunks)
      const body = bytes.toString('utf8')
      const route = new URL(req.url ?? '/', 'http://localhost').pathname
      requests.push(`${req.method} ${route}`)
      let input: Record<string, unknown> = {}
      try { input = JSON.parse(body || '{}') } catch { res.writeHead(400); res.end(); return }
      const inference = /\/(messages|chat\/completions|responses)$/.test(route)
      if (inference) {
        inferenceAuthorization.push(req.headers.authorization ?? (typeof req.headers['x-api-key'] === 'string' ? `Bearer ${req.headers['x-api-key']}` : undefined))
        modelInputs.push({ protocol: route, input })
        inputText.push(body)
      }
      const reply = inference ? options.reply?.(input, route) ?? { type: 'text' } : { type: 'text' } as MockHookReply
      if (reply.type === 'error') {
        res.writeHead(reply.status ?? 400, { 'content-type': 'application/json' })
        res.end(JSON.stringify({ error: { type: 'invalid_request_error', message: reply.message ?? 'Cate lifecycle fixture: deliberate provider failure' } }))
        return
      }
      const call = reply.type === 'tool' ? { id: reply.id ?? 'call_cate_lifecycle', name: reply.name, arguments: reply.arguments, namespace: reply.namespace } : undefined
      const also = reply.type === 'tool' ? reply.also ?? [] : []
      const hold = reply.type === 'text' && reply.hold
      const before = reply.type === 'tool' ? reply.text : undefined
      const said = `msg_${randomUUID().slice(0, 8)}`
      const replyText = reply.type === 'text' ? reply.text ?? answer : answer
      const model = input.model ?? 'cate-mock'
      const promptTokens = reply.type === 'text' ? reply.promptTokens ?? 10 : 10
      const json = (value: unknown) => { res.writeHead(200, { 'content-type': 'application/json' }); res.end(JSON.stringify(value)) }
      const sse = (value: unknown, event?: string) => res.write(`${event ? `event: ${event}\n` : ''}data: ${JSON.stringify(value)}\n\n`)
      if (route.endsWith('/models')) {
        json({ object: 'list', data: [{ id: 'cate-mock', object: 'model', owned_by: 'cate', created: 1 }] })
      } else if (route.endsWith('/messages/count_tokens')) {
        json({ input_tokens: 10 })
      } else if (route.endsWith('/messages')) {
        const message = { id: before ? said : 'msg_cate', type: 'message', role: 'assistant', model,
          content: call ? [...(before ? [{ type: 'text', text: before }] : []), { type: 'tool_use', id: call.id, name: call.name, input: call.arguments }] : [{ type: 'text', text: replyText }], stop_reason: call ? 'tool_use' : 'end_turn', stop_sequence: null,
          usage: { input_tokens: promptTokens, output_tokens: 3 } }
        if (!input.stream) { json(message); return }
        res.writeHead(200, { 'content-type': 'text/event-stream' })
        sse({ type: 'message_start', message: { ...message, content: [], stop_reason: null } }, 'message_start')
        const first = before ? 1 : 0
        if (before) {
          sse({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } }, 'content_block_start')
          sse({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: before } }, 'content_block_delta')
          sse({ type: 'content_block_stop', index: 0 }, 'content_block_stop')
        }
        sse({ type: 'content_block_start', index: first, content_block: call ? { type: 'tool_use', id: call.id, name: call.name, input: {} } : { type: 'text', text: '' } }, 'content_block_start')
        sse({ type: 'content_block_delta', index: first, delta: call ? { type: 'input_json_delta', partial_json: JSON.stringify(call.arguments) } : { type: 'text_delta', text: replyText } }, 'content_block_delta')
        if (hold === true) return
        if (hold) await hold
        sse({ type: 'content_block_stop', index: first }, 'content_block_stop')
        also.forEach((tool, index) => {
          sse({ type: 'content_block_start', index: first + index + 1, content_block: { type: 'tool_use', id: tool.id, name: tool.name, input: {} } }, 'content_block_start')
          sse({ type: 'content_block_delta', index: first + index + 1, delta: { type: 'input_json_delta', partial_json: JSON.stringify(tool.arguments) } }, 'content_block_delta')
          sse({ type: 'content_block_stop', index: first + index + 1 }, 'content_block_stop')
        })
        sse({ type: 'message_delta', delta: { stop_reason: call ? 'tool_use' : 'end_turn', stop_sequence: null }, usage: { output_tokens: 3 } }, 'message_delta')
        sse({ type: 'message_stop' }, 'message_stop')
        res.end()
      } else if (route.endsWith('/chat/completions')) {
        const base = { id: 'chatcmpl-cate', created: 1, model }
        const toolCalls = call ? [call, ...also].map((tool) => ({ id: tool.id, type: 'function', function: { name: tool.name, arguments: JSON.stringify(tool.arguments) } })) : undefined
        const message = toolCalls ? { role: 'assistant', content: before ?? null, tool_calls: toolCalls } : { role: 'assistant', content: replyText }
        const reason = call ? 'tool_calls' : 'stop'
        if (!input.stream) {
          json({ ...base, object: 'chat.completion', choices: [{ index: 0, message, finish_reason: reason }],
            usage: { prompt_tokens: promptTokens, completion_tokens: 3, total_tokens: promptTokens + 3 } })
          return
        }
        res.writeHead(200, { 'content-type': 'text/event-stream' })
        const delta = toolCalls ? { role: 'assistant', ...(before ? { content: before } : {}), tool_calls: toolCalls.map((tool, index) => ({ index, ...tool })) } : message
        sse({ ...base, object: 'chat.completion.chunk', choices: [{ index: 0, delta, finish_reason: null }] })
        if (hold === true) return
        if (hold) await hold
        sse({ ...base, object: 'chat.completion.chunk', choices: [{ index: 0, delta: {}, finish_reason: reason }], usage: { prompt_tokens: promptTokens, completion_tokens: 3, total_tokens: promptTokens + 3 } })
        res.end('data: [DONE]\n\n')
      } else if (route.endsWith('/responses')) {
        const part = { type: 'output_text', text: replyText, annotations: [], logprobs: [] }
        const item = call
          ? { id: call.id, call_id: call.id, type: typeof call.arguments === 'string' ? 'custom_tool_call' : 'function_call', status: 'completed', name: call.name, ...(call.namespace ? { namespace: call.namespace } : {}),
            ...(typeof call.arguments === 'string' ? { input: call.arguments } : { arguments: JSON.stringify(call.arguments) }) }
          : { id: 'msg_cate', type: 'message', status: 'completed', role: 'assistant', content: [part] }
        const response = { id: 'resp_cate', object: 'response', created_at: 1, status: 'completed', model,
          output: [item], usage: { input_tokens: 10, output_tokens: 3, total_tokens: 13,
            input_tokens_details: { cached_tokens: 0 }, output_tokens_details: { reasoning_tokens: 0 } } }
        if (!input.stream) { json(response); return }
        res.writeHead(200, { 'content-type': 'text/event-stream' })
        let sequence = 0
        const send = (type: string, fields: object) => sse({ type, sequence_number: sequence++, ...fields }, type)
        send('response.created', { response: { ...response, status: 'in_progress', output: [] } })
        const words = before ? [{ id: said, type: 'message', status: 'completed', role: 'assistant', phase: 'commentary', content: [{ type: 'output_text', text: before, annotations: [], logprobs: [] }] }] : []
        const at = words.length
        for (const item of words) {
          send('response.output_item.added', { output_index: 0, item: { ...item, status: 'in_progress', content: [] } })
          send('response.output_text.delta', { item_id: item.id, output_index: 0, content_index: 0, delta: before })
          send('response.output_item.done', { output_index: 0, item })
        }
        send('response.output_item.added', { output_index: at, item: { ...item, status: 'in_progress', content: [] } })
        if (call) {
          const custom = typeof call.arguments === 'string'
          const data = custom ? call.arguments : JSON.stringify(call.arguments)
          send(custom ? 'response.custom_tool_call_input.delta' : 'response.function_call_arguments.delta', { item_id: item.id, output_index: at, delta: data })
          send(custom ? 'response.custom_tool_call_input.done' : 'response.function_call_arguments.done', { item_id: item.id, output_index: at, name: call.name, arguments: data, input: data })
          send('response.output_item.done', { output_index: at, item })
          const more = also.map((tool) => ({ id: tool.id, call_id: tool.id, type: 'function_call', status: 'completed', name: tool.name, arguments: JSON.stringify(tool.arguments) }))
          more.forEach((next, index) => {
            send('response.output_item.added', { output_index: at + index + 1, item: { ...next, status: 'in_progress', arguments: '' } })
            send('response.output_item.done', { output_index: at + index + 1, item: next })
          })
          send('response.completed', { response: { ...response, output: [...words, item, ...more] } })
          res.end()
          return
        }
        send('response.content_part.added', { item_id: item.id, output_index: 0, content_index: 0, part: { ...part, text: '' } })
        send('response.output_text.delta', { item_id: item.id, output_index: 0, content_index: 0, delta: replyText })
        if (hold === true) return
        if (hold) await hold
        send('response.output_text.done', { item_id: item.id, output_index: 0, content_index: 0, text: replyText })
        send('response.content_part.done', { item_id: item.id, output_index: 0, content_index: 0, part })
        send('response.output_item.done', { output_index: 0, item })
        send('response.completed', { response })
        res.end()
      } else {
        res.writeHead(404, { 'content-type': 'application/json' })
        res.end(JSON.stringify({ error: `Unexpected mock provider route: ${route}` }))
      }
    })() })
  })
  await new Promise<void>((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve) })
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    requests,
    modelInputs,
    inferenceAuthorization,
    inputText,
    answer,
    close: () => new Promise<void>((resolve, reject) => {
      server.closeAllConnections()
      server.close((error) => error ? reject(error) : resolve())
    }),
  }
}
