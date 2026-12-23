import { expect, it } from 'vitest'
import { listSkillsInRepo } from './githubCrawl'

it.each([
  [404, 'GitHub has no o/r, or no such branch in it, or it is private.'],
  [403, 'GitHub answers no more requests for now. Try again later.'],
  [429, 'GitHub answers no more requests for now. Try again later.'],
])('says why GitHub refused a repository (%i), without asking for a sign-in it would not use', async (status, message) => {
  const fetch = async () => new Response('', { status })
  await expect(listSkillsInRepo({ id: 's', repo: 'o/r' }, { fetch })).rejects.toThrow(message)
})
