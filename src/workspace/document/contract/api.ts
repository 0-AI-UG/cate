// `cate.panel.*` and `cate.canvas.*`: panels as document records. Served by
// workspace/document's runtime side. `cate.panel.focus` is gone: focus is
// client state.

import { bool, defineCateApi, num, obj, opt, panel, path, str } from '@kernel/api/contract'
import { PANEL_TYPES } from './schema'

export const panelApi = defineCateApi(
  'panel',
  {
    list: {
      access: 'read',
      handler: 'service',
      summary: 'List the open panels',
      format: 'panelList',
    },
    close: {
      access: 'control',
      handler: 'service',
      summary: 'Close a panel',
      args: {
        panelId: panel().pos().flag('panel').help('Panel id or unique prefix, from cate panel list'),
        discard: opt(bool, false).help('Discard unsaved changes instead of failing with dirty'),
      },
    },
    setTitle: {
      access: 'control',
      handler: 'service',
      summary: 'Rename a panel (defaults to the calling panel)',
      args: {
        title: str.nonEmpty().rest('title').help('The new title'),
        panelId: opt(panel()).flag('panel', 'id').help('Panel to rename (default: the calling panel)'),
      },
      cli: { command: ['panel', 'title'] },
    },
    'target.set': {
      access: 'read',
      handler: 'service',
      summary: 'Select the panel later commands target',
      args: { panelId: panel().pos().flag('panel').help('Panel id or unique prefix, from cate panel list') },
      format: 'panelTarget',
      cli: { command: ['panel', 'set'] },
    },
    'target.current': {
      access: 'read',
      handler: 'service',
      summary: 'Print the selected panel',
      format: 'panelTarget',
      cli: { command: ['panel', 'current'] },
    },
    'target.clear': {
      access: 'read',
      handler: 'service',
      summary: 'Clear the selected panel',
      cli: { command: ['panel', 'clear'] },
    },
  },
  { summary: 'List, create, select, rename and close panels' },
)

export const canvasApi = defineCateApi(
  'canvas',
  {
    createPanel: {
      access: 'control',
      handler: 'service',
      summary: 'Create a panel next to the calling panel',
      args: {
        type: str.nonEmpty().pos('type').help(`The panel type: ${PANEL_TYPES.join(', ')}`),
        url: opt(str).pos('url').help('Browser panels: the page to open'),
        filePath: opt(path).flag('file', 'path').help('Editor panels: the file to open'),
        position: opt(obj({ x: num, y: num })).hidden(),
      },
      format: 'createdPanel',
      cli: { command: ['panel', 'create'] },
    },
    'note.add': {
      access: 'control',
      handler: 'service',
      summary: "Add a note next to the calling panel; it reaches the agents people connect it to",
      args: { text: str.nonEmpty().rest('text').help('The note') },
    },
    'note.list': {
      access: 'read',
      handler: 'service',
      summary: "List the notes on the canvas",
      args: {},
      format: 'noteList',
    },
    'note.edit': {
      access: 'control',
      handler: 'service',
      summary: 'Replace the text of a note',
      args: {
        noteId: str.nonEmpty().pos('id').help('Note id or unique prefix, from cate canvas note list'),
        text: str.nonEmpty().rest('text').help('The new text'),
      },
    },
    'note.remove': {
      access: 'control',
      handler: 'service',
      summary: 'Remove a note',
      args: { noteId: str.nonEmpty().pos('id').help('Note id or unique prefix, from cate canvas note list') },
    },
    'skill.add': {
      access: 'control',
      handler: 'service',
      summary: 'Put a skill of the workspace next to the calling panel; it reaches the agents people connect it to',
      args: { name: str.nonEmpty().pos('name').help('A skill in .cate/skills') },
    },
    'skill.list': {
      access: 'read',
      handler: 'service',
      summary: 'List the skills on the canvas',
      args: {},
      format: 'canvasSkillList',
    },
    'skill.remove': {
      access: 'control',
      handler: 'service',
      summary: 'Take a skill, or a list of them, off the canvas; it stays installed',
      args: { skillId: str.nonEmpty().pos('id').help('Skill id or unique prefix, from cate canvas skill list') },
    },
    'area.list': {
      access: 'read',
      handler: 'service',
      summary: "List the canvas's areas; * marks the calling panel's",
      format: 'areaList',
    },
  },
  { summary: 'Create panels; read and write canvas notes, skills and areas' },
)
