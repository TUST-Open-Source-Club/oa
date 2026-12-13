/** 生成活动筹备清单：创建独立项目 + 看板 + 模板卡片，并回写活动。 */
import { buildChecklist } from '~/utils/event-templates'

const inFlight = new Map<string, ReturnType<typeof generateChecklist>>()

export default defineEventHandler(async (event) => {
  const authorization = getRequestHeader(event, 'authorization')
  if (!authorization) throw createError({ statusCode: 401, statusMessage: 'MISSING_TOKEN' })
  const id = getRouterParam(event, 'id') ?? ''
  if (!id) throw createError({ statusCode: 400, statusMessage: 'EVENT_ID_REQUIRED' })
  const body = (await readBody(event).catch(() => ({}))) as { templateKey?: string }

  const config = useRuntimeConfig(event)
  const eventUrl = `${config.eventServiceUrl}/api/v1/event/events/${id}`
  // 不同调用者独立鉴权，跨节点由活动服务原子绑定。
  const key = JSON.stringify([eventUrl, authorization])
  const pending = inFlight.get(key)
  if (pending) return pending

  const work = generateChecklist(
    eventUrl,
    config.taskServiceUrl,
    id,
    authorization,
    body.templateKey ?? 'recruit',
  ).finally(() => inFlight.delete(key))
  inFlight.set(key, work)
  return work
})

async function generateChecklist(
  eventUrl: string,
  taskBase: string,
  id: string,
  authorization: string,
  templateKey: string,
) {
  const headers = { authorization }
  type EventDetail = {
    title: string
    startAt: string | null
    taskProjectId: string | null
    taskBoardId: string | null
  }
  const readEvent = () => $fetch<EventDetail>(eventUrl, { headers })
  const existing = ({ taskProjectId, taskBoardId }: EventDetail) =>
    taskProjectId && taskBoardId
      ? { projectId: taskProjectId, boardId: taskBoardId, tasks: 0, existed: true }
      : null

  const detail = await readEvent()
  const bound = existing(detail)
  if (bound) return bound

  const project = (await $fetch(`${taskBase}/api/v1/task/projects`, {
    method: 'POST',
    headers,
    body: { name: detail.title, description: `活动筹备：${detail.title}` },
  })) as { id: string }

  const projectUrl = `${taskBase}/api/v1/task/projects/${project.id}`
  let binding = false
  let boardId: string | null = null
  let taskCount = 0
  try {
    const boards = (await $fetch(`${projectUrl}/boards`, {
      headers,
    })) as Array<{ id: string; name: string }>
    const board = boards[0]
    if (!board) throw createError({ statusCode: 502, statusMessage: 'TASK_BOARD_CREATE_FAILED' })
    boardId = board.id
    await $fetch(`${taskBase}/api/v1/task/boards/${board.id}`, {
      method: 'PATCH',
      headers,
      body: { name: detail.title },
    })

    const columns = (await $fetch(`${taskBase}/api/v1/task/boards/${board.id}/columns`, {
      headers,
    })) as Array<{ id: string; name: string }>
    const first = columns[0]
    if (!first) throw createError({ statusCode: 502, statusMessage: 'TASK_COLUMN_MISSING' })

    const items = buildChecklist(templateKey, detail.startAt, new Date())
    taskCount = items.length
    for (const item of items) {
      await $fetch(`${taskBase}/api/v1/task/columns/${first.id}/tasks`, {
        method: 'POST',
        headers,
        body: {
          title: item.title,
          descriptionMd: item.descriptionMd,
          dueAt: item.dueAt,
          priority: item.priority,
          eventId: id,
        },
      })
    }

    binding = true
    await $fetch(`${eventUrl}/checklist`, {
      method: 'PUT',
      headers,
      body: { projectId: project.id, boardId: board.id, templateKey },
    })

    return { projectId: project.id, boardId: board.id, tasks: items.length, existed: false }
  } catch (error) {
    const failure = error as { statusCode?: number; status?: number; response?: { status: number } }
    const status = failure?.response?.status ?? failure?.statusCode ?? failure?.status
    if (binding && status !== 409) {
      try {
        const current = await readEvent()
        if (boardId && current.taskProjectId === project.id && current.taskBoardId === boardId) {
          return { projectId: project.id, boardId, tasks: taskCount, existed: false }
        }
      } catch {
        // 读取失败则回退到清理流程并抛出原始错误
      }
    }
    try {
      await $fetch(projectUrl, { method: 'DELETE', headers })
    } catch {
      console.warn('Checklist project cleanup failed', project.id)
    }
    if (binding && status === 409) {
      const winner = existing(await readEvent())
      if (winner) return winner
    }
    throw error
  }
}
