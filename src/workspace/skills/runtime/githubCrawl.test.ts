import { expect, it } from 'vitest'
import { listSkillsInRepo } from './githubCrawl'

const HIDDEN = 'GitHub has no o/r, or no such branch in it, or '
it.each([
  [404, undefined, `${HIDDEN}it is private. Sign in to GitHub in Settings to use private repositories.`],
  [404, 'token', `${HIDDEN}your GitHub account cannot see it.`],
  [403, undefined, 'GitHub answers no more requests for now. Try again later.'],
  [429, undefined, 'GitHub answers no more requests for now. Try again later.'],
])('says why GitHub refused a repository (%i, signed in with %s)', async (status, token, message) => {
  const fetch = async () => new Response('', { status })
  await expect(listSkillsInRepo({ id: 's', repo: 'o/r' }, { fetch, token })).rejects.toThrow(message)
})

it.each([401, 403])('reads a public repository also when GitHub refuses the sign-in (%i)', async (status) => {
  const fetch = async (url: string, init?: RequestInit) => {
    if (new Headers(init?.headers).has('authorization')) return new Response('', { status })
    if (url.startsWith('https://raw.')) return new Response('---\nname: demo\ndescription: A demo\n---\n')
    return Response.json(url.includes('/git/trees/') ? { tree: [{ path: 'demo/SKILL.md', type: 'blob' }] } : { default_branch: 'main', stargazers_count: 0, pushed_at: '' })
  }
  const skills = await listSkillsInRepo({ id: 's', repo: 'o/r' }, { fetch, token: 'expired' })
  expect(skills.map((skill) => skill.name)).toEqual(['demo'])
})
