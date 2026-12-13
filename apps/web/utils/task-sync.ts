export function mergeTaskDelta<T extends { id: string }>(
  current: T[],
  incoming: T[],
  removedIds: string[] = [],
): T[] {
  const tasks = new Map(current.map(task => [task.id, task]))
  for (const task of incoming) tasks.set(task.id, task)
  for (const id of removedIds) tasks.delete(id)
  return [...tasks.values()]
}
