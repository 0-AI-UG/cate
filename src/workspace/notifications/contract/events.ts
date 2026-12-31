// Notification events: what the runtime tells every
// client of the workspace. Agents, the runtime itself and `cate notify`
// publish; each client decides whether to show one from its settings and focus.

/** An agent that needs the person, a runtime warning (which may name no
 *  panel), or a message somebody sent on purpose. */
export type NotificationEvent =
  | {
      kind: 'agent.needsInput' | 'agent.needsPermission'
      panelId: string
      title: string
      body: string
    }
  | {
      kind: 'agent.question'
      panelId: string
      title: string
      body: string
      /** The question's id, when a typed reply answers it (`agents.answer`). */
      askId?: string
    }
  | {
      kind: 'runtime.warning'
      panelId?: string
      title: string
      body: string
    }
  | {
      kind: 'message.sent'
      /** Its own: every message stands beside the others. */
      id: string
      /** Where it came from. */
      panelId?: string
      title: string
      body: string
    }

/** What an event is about. Every consumer asks here, none by the kind. */
export interface NotificationSubject {
  /** Names it among a workspace's events: a newer event of the same name
   *  replaces the older, on screen and on a device. Absent for a warning
   *  about no panel. */
  name?: string
  /** The panel that wants the person until its agent works again. */
  waitingPanelId?: string
}

/** What a panel itself asks for. */
export const panelSubject = (panelId: string) => ({ name: panelId, waitingPanelId: panelId })

export function notificationSubject(event: NotificationEvent): NotificationSubject {
  if (event.kind === 'message.sent') return { name: `msg.${event.id}` }
  return event.panelId ? panelSubject(event.panelId) : {}
}
