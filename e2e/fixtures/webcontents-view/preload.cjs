/* global require */
/* eslint @typescript-eslint/no-require-imports: "off" */
// Host preload for the WebContentsView canvas testbed (sandboxed: electron only).
const { contextBridge, ipcRenderer } = require('electron')
const ok = channel => typeof channel === 'string' && channel.startsWith('wcv:')
contextBridge.exposeInMainWorld('bedIpc', {
  send: (channel, data) => { if (ok(channel)) ipcRenderer.send(channel, data) },
  invoke: (channel, data) => ok(channel) ? ipcRenderer.invoke(channel, data) : Promise.reject(new Error('channel')),
  on: (channel, cb) => { if (ok(channel)) ipcRenderer.on(channel, (_e, data) => cb(data)) },
})
