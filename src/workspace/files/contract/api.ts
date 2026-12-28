// `cate.file.*`: what the CLI needs of the workspace's files.

import { defineCateApi, str } from '@kernel/api/contract'

export const fileApi = defineCateApi('file', {
  /** Stores what a command's output is too big or binary to print in the
   *  `.cate/tmp` of the caller's checkout; answers with its path. */
  store: {
    access: 'control',
    handler: 'service',
    args: { name: str.nonEmpty(), data: str.help('The bytes as base64') },
    cli: { command: false },
  },
})
