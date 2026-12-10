/** Whether any of `texts` contains the search `query`, ignoring case and
 *  surrounding spaces. An empty query matches everything. Every shell's list
 *  search (threads, workspaces) matches with this. */
export function matchesSearch(query: string, ...texts: string[]): boolean {
  const search = query.trim().toLocaleLowerCase()
  return !search || texts.some((text) => text.toLocaleLowerCase().includes(search))
}
