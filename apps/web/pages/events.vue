<script setup lang="ts">
/** 活动管理页：活动 CRUD/开关、名单审核与签到、统计、Excel 导出。 */
import { Button, Card, Input } from '@club-oa/ui'

import type { FormSchema } from '~/utils/form-schema'

interface EventItem {
  id: string
  slug: string
  title: string
  status: string
  startAt: string | null
  endAt: string | null
  capacity: number
  taskBoardId?: string | null
  taskProjectId?: string | null
}
interface RegistrationItem {
  id: string
  name: string | null
  email: string
  status: string
  checkedInAt: string | null
  createdAt: string
}

const auth = useAuthStore()
const events = ref<EventItem[]>([])
const selectedId = ref('')
const registrations = ref<RegistrationItem[]>([])
const stats = ref<Record<string, number> | null>(null)
const statusFilter = ref('')
const message = ref('')
const errorMessage = ref('')

const newEvent = reactive({ slug: '', title: '', startAt: '', endAt: '', capacity: 0, needReview: false, emailVerify: true })
const createOpen = ref(false)
const createError = ref('')
const origin = ref('')
const copied = ref(false)
const qrOpen = ref(false)
const qrDataUrl = ref('')
const formOpen = ref(false)
const changesOpen = ref(false)
const changes = ref<Array<{ id: string; action: string; createdAt: string }>>([])
const formSchema = ref<FormSchema>({ fields: [] })
const formSaving = ref(false)
const checklist = ref<{
  boardId: string | null
  projectId: string | null
  tasks: Array<{ id: string; title: string; status: string; dueAt: string | null }>
  progress: { total: number; done: number }
} | null>(null)
const checklistTemplate = ref('recruit')
const checklistLoading = ref(false)
const generating = ref(false)
const progressById = ref<Record<string, { total: number; done: number }>>({})

/** 报名公开链接。 */
const shareUrl = computed(() =>
  selected.value && origin.value ? `${origin.value}/e/${selected.value.slug}` : '',
)

/** 一键复制报名链接。 */
async function copyLink() {
  if (!shareUrl.value) return
  try {
    await navigator.clipboard.writeText(shareUrl.value)
    copied.value = true
    setTimeout(() => (copied.value = false), 1500)
  } catch {
    message.value = '复制失败，请手动复制'
  }
}

/** 打开操作记录。 */
async function openChanges() {
  if (!selectedId.value) return
  try {
    changes.value = await api(`events/${selectedId.value}/changes`)
  } catch {
    changes.value = []
  }
  changesOpen.value = true
}

/** 撤销一次变更。 */
async function undoChange(change: { id: string }) {
  await api(`changes/${change.id}/undo`, { method: 'POST' })
  await loadEvents()
  await openChanges()
}
async function openFormDesigner() {
  if (!selectedId.value) return
  errorMessage.value = ''
  try {
    const response = await api<unknown>(`events/${selectedId.value}/form`)
    formSchema.value = toFormSchema(response)
    formOpen.value = true
  } catch (error) {
    message.value = apiErrorMessage(error)
  }
}

/** 保存报名表单。 */
async function saveForm() {
  formSaving.value = true
  errorMessage.value = ''
  try {
    await api(`events/${selectedId.value}/form`, { method: 'PUT', body: { fields: formSchema.value.fields } })
    formOpen.value = false
  } catch (error) {
    errorMessage.value = apiErrorMessage(error)
  } finally {
    formSaving.value = false
  }
}

/** 生成报名二维码。 */
async function showQr() {
  if (!shareUrl.value) return
  const { default: QRCode } = await import('qrcode')
  qrDataUrl.value = await QRCode.toDataURL(shareUrl.value, { width: 320, margin: 1 })
  qrOpen.value = true
}

const selected = computed(() => events.value.find((item) => item.id === selectedId.value) ?? null)

/** 带鉴权的 API 请求。 */
function api<T>(path: string, options: Record<string, unknown> = {}) {
  return $fetch<T>(`/api/event/${path}`, {
    ...options,
    headers: { ...auth.authHeaders(), ...(options.headers as Record<string, string> | undefined) },
  })
}

/** 加载活动列表。 */
async function loadEvents() {
  events.value = await api<EventItem[]>('events')
  const first = events.value[0]
  if (first && !selectedId.value) selectedId.value = first.id
  if (selectedId.value) await loadDetail()
}

/** 加载名单与统计。 */
async function loadDetail() {
  const query = statusFilter.value ? `?status=${statusFilter.value}` : ''
  const [list, statistic] = await Promise.all([
    api<RegistrationItem[]>(`events/${selectedId.value}/registrations${query}`),
    api<Record<string, number>>(`events/${selectedId.value}/stats`),
  ])
  registrations.value = list
  stats.value = statistic
  await loadChecklist()
}

/** 加载筹备任务。 */
async function loadChecklist() {
  if (!selectedId.value) return
  checklistLoading.value = true
  try {
    checklist.value = await api(`events/${selectedId.value}/tasks`)
  } catch {
    checklist.value = null
  } finally {
    checklistLoading.value = false
  }
}

/** 生成筹备清单（幂等）。 */
async function generateChecklist() {
  if (!selectedId.value) return
  generating.value = true
  message.value = ''
  try {
    const result = await api<{ boardId: string; tasks: number; existed: boolean }>(
      `events/${selectedId.value}/checklist`,
      { method: 'POST', body: { templateKey: checklistTemplate.value } },
    )
    message.value = result.existed ? '筹备清单已存在' : `已生成 ${result.tasks} 张筹备卡片`
    await loadEvents()
  } catch (error) {
    message.value = apiErrorMessage(error, '生成筹备清单失败')
  } finally {
    generating.value = false
  }
}

/** 打开筹备任务（跳到任务页对应看板/卡片）。 */
function openChecklistTask(taskId: string) {
  const board = checklist.value?.boardId
  const project = checklist.value?.projectId
  const card = taskId ? `card=${taskId}&` : ''
  const projectQuery = project ? `project=${project}&` : ''
  navigateTo(`/tasks?${card}${projectQuery}${board ? `board=${board}` : ''}`)
}

/** 支持 /events?id=xxx 直达。 */
onMounted(() => {
  const wanted = String(useRoute().query.id ?? '')
  if (wanted) selectedId.value = wanted
})

/** 打开新建活动弹窗。 */
function openCreateModal() {
  createError.value = ''
  createOpen.value = true
}

/** 创建活动。 */
async function createEvent() {
  createError.value = ''
  if (newEvent.startAt && newEvent.endAt && new Date(newEvent.endAt) < new Date(newEvent.startAt)) {
    createError.value = '结束时间不能早于开始时间'
    return
  }
  try {
    await api('events', {
      method: 'POST',
      body: {
        ...newEvent,
        startAt: newEvent.startAt ? new Date(newEvent.startAt).toISOString() : null,
        endAt: newEvent.endAt ? new Date(newEvent.endAt).toISOString() : null,
      },
    })
    newEvent.startAt = ''
    newEvent.endAt = ''
    newEvent.slug = ''
    newEvent.title = ''
    createOpen.value = false
    await loadEvents()
  } catch (error) {
    createError.value = apiErrorMessage(error)
  }
}

/** 切换开放/关闭。 */
async function toggleStatus() {
  if (!selected.value) return
  const next = selected.value.status === 'open' ? 'closed' : 'open'
  await setStatus(next)
}

/** 结束活动（自动补建收尾任务）。 */
async function finishEvent() {
  await setStatus('finished')
}

async function setStatus(status: 'open' | 'closed' | 'finished') {
  if (!selectedId.value) return
  errorMessage.value = ''
  try {
    const result = await api<{ added: number }>(`events/${selectedId.value}/status`, {
      method: 'POST',
      body: { status },
    })
    await loadEvents()
    if (result.added > 0) message.value = `已自动补建 ${result.added} 张收尾任务`
  } catch (error) {
    errorMessage.value = apiErrorMessage(error)
  }
}

/** 审核操作。 */
async function review(id: string, action: string) {
  await api(`events/${selectedId.value}/registrations/${id}/review`, {
    method: 'POST',
    body: { action },
  })
  await loadDetail()
}

/** 签到。 */
async function checkin(id: string) {
  await api(`events/${selectedId.value}/registrations/${id}/checkin`, { method: 'POST' })
  await loadDetail()
}

/** 导出 Excel（带鉴权下载）。 */
async function exportXlsx() {
  const response = await fetch(`/api/event/events/${selectedId.value}/export.xlsx`, {
    headers: auth.authHeaders(),
  })
  if (!response.ok) {
    message.value = '导出失败'
    return
  }
  const blob = await response.blob()
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = '报名表.xlsx'
  link.click()
  URL.revokeObjectURL(url)
}

/** 状态中文。 */
function statusLabel(status: string) {
  return (
    {
      approved: '已通过',
      pending: '待审核',
      rejected: '已拒绝',
      waitlist: '候补',
      cancelled: '已取消',
    }[status] ?? status
  )
}

onMounted(() => {
  origin.value = window.location.origin
  void loadEvents()
})
</script>

<template>
  <div class="mx-auto w-full max-w-[1200px] space-y-4">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <p class="text-[12px] text-neutral-500">创建活动、审核报名与签到统计</p>
      <Button size="sm" @click="openCreateModal">
        <AppIcon name="plus" class="size-4" /> 新建活动
      </Button>
    </div>
    <p
      v-if="message || errorMessage"
      role="alert"
      class="rounded-[var(--radius-field)] border border-danger-500/30 bg-danger-50 px-3 py-2 text-[12px] text-danger-700 dark:bg-danger-500/10"
    >
      {{ errorMessage || message }}
    </p>


    <div class="grid gap-3 lg:grid-cols-[240px_1fr]">
      <Card class="space-y-1">
        <p class="px-2 pb-1 text-[10px] font-medium tracking-[0.12em] text-neutral-400 uppercase">活动</p>
        <button
          v-for="item in events"
          :key="item.id"
          class="block w-full rounded-[var(--radius-field)] px-2 py-1.5 text-left text-[13px] text-neutral-600 transition-colors hover:bg-[var(--surface-hover)] dark:text-neutral-300"
          :class="selectedId === item.id ? 'bg-[var(--surface-hover)] font-medium text-[var(--text-strong)]' : ''"
          @click="selectedId = item.id; loadDetail()"
        >
          {{ item.title }}
          <span class="ml-1 text-xs" :class="item.status === 'open' ? 'text-success-700' : 'text-neutral-400'">
            {{ item.status === 'open' ? '开放中' : item.status === 'draft' ? '草稿' : '已关闭' }}
          </span>
          <span
            v-if="progressById[item.id]?.total"
            class="ml-1 text-[11px] text-neutral-400"
          >
            筹备 {{ progressById[item.id]!.done }}/{{ progressById[item.id]!.total }}
          </span>
        </button>
        <p v-if="events.length === 0" class="py-3 text-center text-xs text-neutral-400">暂无活动</p>
      </Card>

      <Card v-if="selected" class="space-y-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 class="font-semibold">{{ selected.title }}</h2>
            <p class="text-xs text-neutral-400">
              报名页 /e/{{ selected.slug }} · 名额 {{ selected.capacity === 0 ? '不限' : selected.capacity }}
              <span v-if="selected.startAt"> · 开始 {{ new Date(selected.startAt).toLocaleString() }}</span>
              <span v-if="selected.endAt"> · 结束 {{ new Date(selected.endAt).toLocaleString() }}</span>
            </p>
          </div>
          <div class="flex items-center gap-2">
            <Button size="sm" variant="secondary" @click="openFormDesigner">表单设计</Button>
            <Button size="sm" variant="secondary" @click="openChanges">操作记录</Button>
            <Button size="sm" variant="secondary" @click="toggleStatus">
              {{ selected.status === 'open' ? '关闭报名' : '开放报名' }}
            </Button>
            <Button v-if="selected.status !== 'finished'" size="sm" variant="secondary" @click="finishEvent">
              结束活动
            </Button>
            <Button size="sm" variant="secondary" @click="exportXlsx">导出 Excel</Button>
          </div>
        </div>

        <div
          class="flex flex-wrap items-center gap-2 rounded-[var(--radius-field)] bg-neutral-50 px-3 py-2 dark:bg-neutral-800/50"
        >
          <span class="text-xs text-neutral-400">报名链接</span>
          <input
            readonly
            :value="shareUrl"
            class="min-w-0 flex-1 bg-transparent text-xs text-neutral-600 outline-none dark:text-neutral-300"
            @focus="($event.target as HTMLInputElement).select()"
          />
          <Button size="sm" variant="secondary" @click="copyLink">
            {{ copied ? '已复制' : '复制' }}
          </Button>
          <Button size="sm" variant="secondary" @click="showQr">二维码</Button>
          <a
            :href="shareUrl"
            target="_blank"
            class="rounded-[var(--radius-field)] px-2 py-1.5 text-xs text-primary-600 transition hover:bg-primary-50 dark:hover:bg-primary-900/30"
          >
            预览
          </a>
        </div>

        <div v-if="stats" class="flex flex-wrap gap-4 rounded bg-neutral-50 px-3 py-2 text-[13px] dark:bg-neutral-800/50">
          <span>总数 {{ stats.total }}</span>
          <span class="text-success-700">已通过 {{ stats.approved }}</span>
          <span class="text-warning-700">待审核 {{ stats.pending }}</span>
          <span>候补 {{ stats.waitlist }}</span>
          <span>已签到 {{ stats.checkedIn }}</span>
        </div>

        <div class="flex items-center gap-2 text-[13px]">
          <select v-model="statusFilter" class="rounded-[var(--radius-field)] border border-neutral-300 px-2 py-1.5" @change="loadDetail">
            <option value="">全部状态</option>
            <option value="approved">已通过</option>
            <option value="pending">待审核</option>
            <option value="waitlist">候补</option>
            <option value="rejected">已拒绝</option>
            <option value="cancelled">已取消</option>
          </select>
        </div>

        <div class="divide-y divide-neutral-100 text-[13px]">
          <div v-for="row in registrations" :key="row.id" class="flex flex-wrap items-center justify-between gap-2 py-2">
            <div class="min-w-0">
              <span class="font-medium">{{ row.name || '未填写' }}</span>
              <span class="ml-2 text-neutral-500">{{ row.email }}</span>
              <span class="ml-2 text-xs" :class="row.status === 'approved' ? 'text-success-700' : 'text-neutral-400'">
                {{ statusLabel(row.status) }}{{ row.checkedInAt ? ' · 已签到' : '' }}
              </span>
            </div>
            <div class="flex shrink-0 gap-1">
              <Button v-if="row.status === 'pending' || row.status === 'waitlist'" variant="ghost" size="sm" @click="review(row.id, 'approve')">通过</Button>
              <Button v-if="row.status === 'pending'" variant="ghost" size="sm" @click="review(row.id, 'reject')">拒绝</Button>
              <Button v-if="row.status === 'approved'" variant="ghost" size="sm" @click="review(row.id, 'cancel')">取消</Button>
              <Button v-if="row.status === 'approved' && !row.checkedInAt" variant="ghost" size="sm" @click="checkin(row.id)">签到</Button>
            </div>
          </div>
          <p v-if="registrations.length === 0" class="py-3 text-center text-xs text-neutral-400">暂无报名</p>
        </div>
      </Card>

      <Card v-if="selected" class="space-y-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 class="font-semibold">筹备任务</h2>
            <p class="text-xs text-neutral-400">
              <template v-if="checklist && checklist.progress.total">
                完成 {{ checklist.progress.done }} / {{ checklist.progress.total }}
              </template>
              <template v-else>按活动开始时间倒推截止日期，生成后可在任务看板继续编辑</template>
            </p>
          </div>
          <div class="flex items-center gap-2">
            <select
              v-model="checklistTemplate"
              class="rounded-[var(--radius-field)] border border-neutral-300 px-2 py-1.5 text-[12px] dark:border-neutral-700"
            >
              <option value="recruit">招新</option>
              <option value="lecture">讲座</option>
              <option value="contest">比赛</option>
            </select>
            <Button
              v-if="!checklist?.boardId"
              size="sm"
              :loading="generating"
              @click="generateChecklist"
            >
              生成筹备清单
            </Button>
            <Button v-else size="sm" variant="secondary" @click="openChecklistTask('')">
              打开任务看板
            </Button>
          </div>
        </div>

        <div v-if="checklist?.progress.total" class="h-1.5 w-full overflow-hidden rounded-full bg-neutral-100 dark:bg-neutral-800">
          <div
            class="h-full rounded-full bg-primary-500 transition-all"
            :style="{ width: `${Math.round((checklist.progress.done / checklist.progress.total) * 100)}%` }"
          />
        </div>

        <div v-if="checklist?.tasks.length" class="divide-y divide-neutral-100 text-[13px]">
          <div
            v-for="task in checklist.tasks"
            :key="task.id"
            class="flex cursor-pointer items-center justify-between gap-2 py-2 hover:bg-neutral-50 dark:hover:bg-neutral-800/40"
            @click="openChecklistTask(task.id)"
          >
            <span :class="task.status === 'done' ? 'text-neutral-400 line-through' : ''">
              {{ task.title }}
            </span>
            <span class="shrink-0 text-xs text-neutral-400">
              {{ task.dueAt ? new Date(task.dueAt).toLocaleDateString('zh-CN') : '无截止' }}
            </span>
          </div>
        </div>
        <p v-else-if="!checklistLoading" class="py-2 text-xs text-neutral-400">
          还没有筹备清单
        </p>
      </Card>

      <Card v-else class="text-[13px] text-neutral-400">选择或创建一个活动</Card>
    </div>

    <AppModal :open="createOpen" title="新建活动" @close="createOpen = false">
      <div class="space-y-3">
        <p
          v-if="createError"
          role="alert"
          class="rounded-[var(--radius-field)] border border-danger-500/30 bg-danger-50 px-3 py-2 text-[12px] text-danger-700 dark:bg-danger-500/10"
        >
          {{ createError }}
        </p>
        <label class="block text-[13px]">
          <span class="mb-1 block text-xs text-neutral-500">标题</span>
          <Input v-model="newEvent.title" placeholder="活动标题" />
        </label>
        <label class="block text-[13px]">
          <span class="mb-1 block text-xs text-neutral-500">slug（报名链接 /e/&lt;slug&gt;）</span>
          <Input v-model="newEvent.slug" placeholder="小写字母/数字/-" />
        </label>
        <label class="block text-[13px]">
          <span class="mb-1 block text-xs text-neutral-500">开始时间（可选）</span>
          <Input v-model="newEvent.startAt" type="datetime-local" />
        </label>
        <label class="block text-[13px]">
          <span class="mb-1 block text-xs text-neutral-500">结束时间（可选）</span>
          <Input v-model="newEvent.endAt" type="datetime-local" :min="newEvent.startAt" />
        </label>
        <label class="block text-[13px]">
          <span class="mb-1 block text-xs text-neutral-500">名额</span>
          <input
            v-model.number="newEvent.capacity"
            type="number"
            min="0"
            class="w-full rounded-[var(--radius-field)] border border-neutral-300 bg-transparent px-3 py-2 text-[13px] dark:border-neutral-700"
            placeholder="0 = 不限"
          />
        </label>
        <div class="flex gap-4 text-[13px]">
          <label class="flex items-center gap-1.5"><input v-model="newEvent.needReview" type="checkbox" /> 需审核</label>
          <label class="flex items-center gap-1.5"><input v-model="newEvent.emailVerify" type="checkbox" /> 邮箱验证</label>
        </div>
      </div>
      <template #footer>
        <Button variant="secondary" @click="createOpen = false">取消</Button>
        <Button :disabled="!newEvent.title.trim() || !newEvent.slug.trim()" @click="createEvent">创建</Button>
      </template>
    </AppModal>

    <AppModal :open="formOpen" title="报名表单设计" width="max-w-2xl" @close="formOpen = false">
      <FormBuilder v-model="formSchema" />
      <p class="mt-3 text-xs text-neutral-400">
        提示：key 为 name/email/phone 的字段会自动同步到报名记录的联系信息列。
      </p>
      <template #footer>
        <Button variant="secondary" @click="formOpen = false">取消</Button>
        <Button :loading="formSaving" @click="saveForm">保存表单</Button>
      </template>
    </AppModal>

    <AppModal :open="changesOpen" title="操作记录" @close="changesOpen = false">
      <div v-if="changes.length" class="space-y-1.5">
        <div
          v-for="change in changes"
          :key="change.id"
          class="flex items-center justify-between rounded-[var(--radius-field)] border border-[var(--border)] px-2.5 py-1.5 text-[13px] dark:border-neutral-700"
        >
          <span class="text-neutral-500">
            {{ change.action === 'update' ? '编辑' : change.action === 'form' ? '表单变更' : change.action === 'undo' ? '撤销' : change.action }}
            · {{ new Date(change.createdAt).toLocaleString('zh-CN') }}
          </span>
          <button class="text-primary-600 hover:underline" @click="undoChange(change)">撤销</button>
        </div>
      </div>
      <p v-else class="text-[13px] text-neutral-400">暂无操作记录</p>
    </AppModal>

    <AppModal :open="qrOpen" title="报名二维码" @close="qrOpen = false">
      <div class="flex flex-col items-center gap-3">
        <img
          v-if="qrDataUrl"
          :src="qrDataUrl"
          alt="报名二维码"
          class="size-64 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2 dark:border-neutral-700"
        />
        <p class="break-all text-center text-xs text-neutral-400">{{ shareUrl }}</p>
        <p class="text-xs text-neutral-400">扫码即可打开报名页，可保存图片后转发</p>
      </div>
    </AppModal>
  </div>
</template>
