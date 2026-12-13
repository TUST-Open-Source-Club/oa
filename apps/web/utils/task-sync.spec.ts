import { expect, it } from 'vitest'
import { mergeTaskDelta } from './task-sync'

it('updates in place, appends new tasks and removes stale IDs', () => {
  const current = [{ id: 'a', n: 0 }, { id: 'b', n: 1 }, { id: 'c', n: 2 }]
  const incoming = [{ id: 'a', n: 3 }, { id: 'd', n: 4 }]
  expect(mergeTaskDelta(current, incoming, ['b'])).toEqual([incoming[0], current[2], incoming[1]])
  expect(mergeTaskDelta(current, [])).toEqual(current)
})
