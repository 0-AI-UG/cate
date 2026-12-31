// `cate notify`: a message somebody sends the person on purpose.

import { defineCateApi, defineCliOptIn, opt, str } from '@kernel/api/contract'

/** `cate notify` needs this on top of the CLI switch; off unless the person
 *  turns it on. */
export const notifyCliOptIn = defineCliOptIn({
  key: 'cliNotifyEnabled',
  code: 'notify-disabled',
  label: 'Agents can send notifications',
  detail: 'Agents can send you a message with `cate notify`. It shows like Cate\'s other notifications.',
})

export const notificationApi = defineCateApi('notification', {
  send: {
    access: 'control',
    handler: 'service',
    optIn: notifyCliOptIn,
    summary: 'Send the person a notification',
    args: {
      text: str.nonEmpty().rest('text').help('What to tell'),
      title: opt(str.nonEmpty()).help('Default: the title of your panel'),
    },
    cli: { command: ['notify'] },
  },
})
