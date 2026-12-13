import { afterEach, beforeEach, expect, it, vi } from 'vitest'

vi.mock('~/utils/event-templates', () => ({
  buildChecklist: () => [{ title: 'First' }, { title: 'Second' }],
}))

const eventUrl = '/api/v1/event/events/e'
const projects = '/api/v1/task/projects'
const winner = { taskProjectId: 'winner', taskBoardId: 'board' }
const existed = { projectId: 'winner', boardId: 'board', existed: true, tasks: 0 }
const created = { projectId: 'p', boardId: 'b', existed: false, tasks: 2 }
const fetch = vi.fn()
let generate: (event?: { auth?: string }) => Promise<unknown>

beforeEach(async () => {
  vi.stubGlobal('defineEventHandler', (handler: unknown) => handler)
  vi.stubGlobal('createError', (error: unknown) => error)
  vi.stubGlobal('getRequestHeader', (event?: { auth?: string }) => event?.auth ?? 'auth')
  vi.stubGlobal('getRouterParam', () => 'e')
  vi.stubGlobal('readBody', async () => ({}))
  vi.stubGlobal('useRuntimeConfig', () => ({ eventServiceUrl: '', taskServiceUrl: '' }))
  vi.stubGlobal('$fetch', fetch.mockReset())
  generate = (await import('../server/api/event/events/[id]/checklist.post')).default as unknown as typeof generate
})
afterEach(() => { vi.unstubAllGlobals() })

function start() {
  return fetch.mockResolvedValueOnce({ title: 'Event' })
    .mockResolvedValueOnce({ id: 'p' })
    .mockResolvedValueOnce([{ id: 'b' }])
    .mockResolvedValueOnce({})
    .mockResolvedValueOnce([{ id: 'c' }])
}

function populate() {
  return start().mockResolvedValueOnce({ id: '1' }).mockResolvedValueOnce({ id: '2' })
}

it('coalesces simultaneous requests into one full checklist', async () => {
  populate().mockResolvedValueOnce({})
  expect(await Promise.all([generate(), generate()])).toEqual([created, created])
  expect(fetch).toHaveBeenCalledTimes(8)
  const cards = fetch.mock.calls.filter(([url]) => url.endsWith('/columns/c/tasks'))
  expect(cards.map(([, options]) => options.body.title)).toEqual(['First', 'Second'])
  expect(fetch).toHaveBeenLastCalledWith(eventUrl + '/checklist', expect.objectContaining({
    method: 'PUT', body: { projectId: 'p', boardId: 'b', templateKey: 'recruit' },
  }))
})

it('returns an existing binding without writes', async () => {
  fetch.mockResolvedValueOnce(winner)
  expect(await generate()).toEqual(existed)
  expect(fetch).toHaveBeenCalledTimes(1)
})

it('deletes only the losing project before reading the winner', async () => {
  populate().mockRejectedValueOnce({ response: { status: 409 } })
    .mockResolvedValueOnce(null).mockResolvedValueOnce(winner)
  expect(await generate()).toEqual(existed)
  expect(fetch).toHaveBeenNthCalledWith(9, projects + '/p', expect.objectContaining({ method: 'DELETE' }))
  expect(fetch).toHaveBeenLastCalledWith(eventUrl, expect.objectContaining({ headers: { authorization: 'auth' } }))
})

it('cleans up a partial checklist and allows a complete retry', async () => {
  const error = new Error('second card failed')
  start().mockResolvedValueOnce({ id: '1' }).mockRejectedValueOnce(error).mockResolvedValueOnce(null)
  await expect(generate()).rejects.toBe(error)
  expect(fetch).toHaveBeenLastCalledWith(projects + '/p', expect.objectContaining({ method: 'DELETE' }))
  populate().mockResolvedValueOnce({})
  expect(await generate()).toEqual(created)
  expect(fetch.mock.calls.filter(([, opts]) => opts.method === 'DELETE')).toHaveLength(1)
})

it('preserves the binding failure even when cleanup fails', async () => {
  const error = { statusCode: 503 }
  populate()
    .mockRejectedValueOnce(error)
    .mockResolvedValueOnce({ title: 'Event' })
    .mockRejectedValueOnce(new Error('cleanup failed'))
  await expect(generate()).rejects.toBe(error)
  expect(fetch).toHaveBeenLastCalledWith(projects + '/p', expect.objectContaining({ method: 'DELETE' }))
})

it('does not interpret a board conflict as a binding race', async () => {
  const error = { statusCode: 409 }
  fetch.mockResolvedValueOnce({ title: 'Event' }).mockResolvedValueOnce({ id: 'p' })
    .mockRejectedValueOnce(error).mockResolvedValueOnce(null)
  await expect(generate()).rejects.toBe(error)
  expect(fetch).toHaveBeenLastCalledWith(projects + '/p', expect.objectContaining({ method: 'DELETE' }))
})

it('isolates in-flight requests across different authorization tokens', async () => {
  let releaseAdminRead!: (value: unknown) => void
  const adminRead = new Promise((resolve) => { releaseAdminRead = resolve })
  const unauthorized = { statusCode: 403 }

  fetch.mockImplementation((url: string, options?: { method?: string; headers?: { authorization?: string } }) => {
    if (options?.headers?.authorization === 'Bearer guest') {
      return Promise.reject(unauthorized)
    }
    if (url === eventUrl && !options?.method) return adminRead
    if (url === projects && options?.method === 'POST') return Promise.resolve({ id: 'p' })
    if (url === `${projects}/p/boards`) return Promise.resolve([{ id: 'b' }])
    if (url.endsWith('/boards/b') && options?.method === 'PATCH') return Promise.resolve({})
    if (url.endsWith('/boards/b/columns')) return Promise.resolve([{ id: 'c' }])
    if (url.endsWith('/columns/c/tasks') && options?.method === 'POST') return Promise.resolve({ id: 't' })
    if (url === `${eventUrl}/checklist` && options?.method === 'PUT') return Promise.resolve({})
    return Promise.reject(new Error(`unexpected fetch: ${url}`))
  })

  const adminWork = generate({ auth: 'Bearer admin' })
  const guestWork = generate({ auth: 'Bearer guest' })

  await expect(guestWork).rejects.toBe(unauthorized)
  releaseAdminRead({ title: 'Event' })
  expect(await adminWork).toEqual(created)
})

it('returns success without deleting when PUT /checklist fails after binding succeeded', async () => {
  populate()
    .mockRejectedValueOnce({ statusCode: 502 })
    .mockResolvedValueOnce({ title: 'Event', taskProjectId: 'p', taskBoardId: 'b' })
  expect(await generate()).toEqual(created)
  expect(fetch.mock.calls.filter(([, opts]) => opts?.method === 'DELETE')).toHaveLength(0)
})
