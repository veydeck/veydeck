import { defineComponent } from 'vue'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ScheduledTaskListPage,
  ScheduledTaskOperation,
  ScheduledTaskRun,
  ScheduledTaskSummary,
} from '@/api/generated/scheduled-tasks'
import { taskApi } from '@/api/modules/task'
import { nodesApi } from '@/api/modules/nodes'
import { useTaskScheduler } from '@/composables/useTaskScheduler'
import en from '@/locales/en'
import zh from '@/locales/zh'

vi.mock('@/api/modules/task', () => ({
  taskApi: {
    list: vi.fn(),
    detail: vi.fn(),
    create: vi.fn(),
    update: vi.fn(),
    updateState: vi.fn(),
    remove: vi.fn(),
    startRun: vi.fn(),
    listRuns: vi.fn(),
    runDetail: vi.fn(),
    runOutput: vi.fn(),
    cancelRun: vi.fn(),
    migrate: vi.fn(),
    operation: vi.fn(),
    cancelOperation: vi.fn(),
    createBatch: vi.fn(),
    batch: vi.fn(),
  },
}))
vi.mock('@/api/modules/nodes', () => ({ nodesApi: { list: vi.fn() } }))

const api = vi.mocked(taskApi)
const nodeApi = vi.mocked(nodesApi)
const response = <T>(data: T) => ({ success: true, code: 200, message: '', data })
const deferred = <T>() => {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise
  })
  return { promise, resolve }
}
const summary = (taskId: string, nodeId = 'local'): ScheduledTaskSummary => ({
  taskId,
  name: `Task ${taskId}`,
  node: { nodeId, nodeName: nodeId },
  schedule: { cronExpr: '*/5 * * * *', timeZone: 'Asia/Shanghai', summary: '每 5 分钟' },
  desiredState: 'enabled',
  deployment: { status: 'ready', revision: 1 },
  nextRun: { status: 'scheduled', at: '2026-07-16T10:00:00Z' },
  ownership: { kind: 'custom' },
  capabilities: {
    canUpdate: true,
    canChangeState: true,
    canRun: true,
    canRemove: true,
    canMigrate: true,
  },
  createdAt: '2026-07-16T00:00:00Z',
  updatedAt: '2026-07-16T00:00:00Z',
})
const page = (items: ScheduledTaskSummary[]): ScheduledTaskListPage => ({
  items,
  page: 1,
  pageSize: 50,
  total: items.length,
  loadedAt: '2026-07-16T00:00:00Z',
})
const run = (): ScheduledTaskRun => ({
  runId: 'run-1',
  taskId: 'task-1',
  nodeId: 'local',
  triggerSource: 'manual',
  status: 'queued',
  queuedAt: '2026-07-16T00:00:00Z',
  output: { available: false, truncated: false, sizeBytes: 0 },
  capabilities: { canCancel: true },
})
const operation = (): ScheduledTaskOperation => ({
  operationId: 'operation-1',
  taskId: 'task-1',
  kind: 'update',
  status: 'queued',
  completedSteps: 0,
  totalSteps: 1,
  canCancel: true,
  createdAt: '2026-07-16T00:00:00Z',
  updatedAt: '2026-07-16T00:00:00Z',
})

const Harness = defineComponent({
  setup() {
    return useTaskScheduler()
  },
  template: '<div />',
})
const mountHarness = () =>
  mount(Harness, {
    global: {
      plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
    },
  })

describe('useTaskScheduler', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    sessionStorage.clear()
    nodeApi.list.mockResolvedValue(response([]))
    api.list.mockResolvedValue(response(page([])))
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.clearAllMocks()
  })

  it('节点快速切换时旧响应不能覆盖新状态', async () => {
    const oldRequest = deferred<ReturnType<typeof response<ScheduledTaskListPage>>>()
    const newRequest = deferred<ReturnType<typeof response<ScheduledTaskListPage>>>()
    api.list
      .mockImplementationOnce(() => oldRequest.promise)
      .mockImplementationOnce(() => newRequest.promise)
    const wrapper = mountHarness()
    wrapper.vm.filters.nodeId = 'node-2'
    await flushPromises()

    oldRequest.resolve(response(page([summary('old', 'local')])))
    newRequest.resolve(response(page([summary('new', 'node-2')])))
    await flushPromises()

    expect(wrapper.vm.tasks.map((item) => item.taskId)).toEqual(['new'])
    wrapper.unmount()
  })

  it('刷新失败保留旧数据并显示非阻塞警告', async () => {
    api.list.mockResolvedValueOnce(response(page([summary('task-1')])))
    const wrapper = mountHarness()
    await flushPromises()
    api.list.mockRejectedValueOnce(new Error('temporary failure'))
    await wrapper.vm.refreshTasks()

    expect(wrapper.vm.tasks).toHaveLength(1)
    expect(wrapper.vm.listState.warning).toBe('temporary failure')
    expect(wrapper.vm.listState.error).toBe('')
    wrapper.unmount()
  })

  it('重复提交只创建一次运行', async () => {
    const pending = deferred<ReturnType<typeof response<ScheduledTaskRun>>>()
    api.startRun.mockImplementation(() => pending.promise)
    const wrapper = mountHarness()
    await flushPromises()

    const first = wrapper.vm.startRun('task-1')
    const second = wrapper.vm.startRun('task-1')
    expect(api.startRun).toHaveBeenCalledTimes(1)
    pending.resolve(response(run()))
    await Promise.all([first, second])
    wrapper.unmount()
  })

  it('轮询请求完成前不会安排重叠请求', async () => {
    const pending = deferred<ReturnType<typeof response<ScheduledTaskOperation>>>()
    api.operation.mockImplementation(() => pending.promise)
    const wrapper = mountHarness()
    await flushPromises()
    wrapper.vm.trackOperation(operation())

    await vi.advanceTimersByTimeAsync(4_000)
    expect(api.operation).toHaveBeenCalledTimes(1)
    pending.resolve(response({ ...operation(), status: 'succeeded' }))
    await flushPromises()
    wrapper.unmount()
  })

  it('切换目标和关闭详情时废弃旧请求与输出', async () => {
    const wrapper = mountHarness()
    const detail = {
      ...summary('a'),
      execution: {
        kind: 'shell' as const,
        command: 'example',
        timeoutSeconds: 30,
        preventOverlap: true,
      },
    }
    api.detail.mockResolvedValueOnce(response(detail))
    await wrapper.vm.loadDetail('a')
    expect(wrapper.vm.detail?.taskId).toBe('a')
    api.detail.mockRejectedValueOnce(new Error('failed'))
    await wrapper.vm.loadDetail('b')
    expect(wrapper.vm.detail).toBeNull()
    api.detail.mockResolvedValueOnce(response(detail))
    const pending = wrapper.vm.loadDetail('a')
    wrapper.vm.clearDetail()
    await pending
    expect(wrapper.vm.detail).toBeNull()
    wrapper.unmount()
  })

  it('翻页失败保留页码，筛选从首页重新加载', async () => {
    const wrapper = mountHarness()
    await flushPromises()
    api.list.mockResolvedValueOnce(response({ ...page([summary('b')]), page: 2, total: 51 }))
    await wrapper.vm.loadPage(2)
    api.list.mockRejectedValueOnce(new Error('failed'))
    await wrapper.vm.loadPage(1)
    expect(wrapper.vm.currentPage).toBe(2)
    expect(wrapper.vm.tasks[0]?.taskId).toBe('b')
    wrapper.vm.filters.keyword = 'abc'
    await flushPromises()
    await vi.advanceTimersByTimeAsync(300)
    expect(api.list.mock.calls.at(-1)?.[0]).toMatchObject({ page: 1, keyword: 'abc' })
    expect(wrapper.vm.currentPage).toBe(1)
    wrapper.unmount()
  })

  it('输出按字节偏移续载，失败和重试均不丢失已读内容', async () => {
    const wrapper = mountHarness()
    const chunk = {
      runId: 'r',
      content: '前',
      offsetBytes: 0,
      nextOffsetBytes: 3,
      sizeBytes: 6,
      truncated: false,
    }
    api.runOutput
      .mockResolvedValueOnce(response(chunk))
      .mockRejectedValueOnce(new Error('failed'))
      .mockResolvedValueOnce(
        response({ ...chunk, offsetBytes: 3, content: '后', nextOffsetBytes: undefined }),
      )
    await wrapper.vm.loadOutput('a', 'r')
    await wrapper.vm.loadOutput('a', 'r', 3)
    expect(wrapper.vm.output?.content).toBe('前')
    await wrapper.vm.loadOutput('a', 'r', 3)
    expect(wrapper.vm.output?.content).toBe('前后')
    wrapper.vm.clearDetail()
    expect(wrapper.vm.output).toBeNull()
    wrapper.unmount()
  })

  it('恢复跟踪失败后继续轮询，其他已完成项可以独立移除', async () => {
    const key = 'veydeck.scheduledTasks.activeTracking'
    sessionStorage.setItem(key, JSON.stringify({ operations: ['a', 'b'] }))
    api.operation
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce(response({ ...operation(), operationId: 'b', status: 'succeeded' }))
      .mockResolvedValueOnce(response({ ...operation(), operationId: 'a', status: 'succeeded' }))
    const wrapper = mountHarness()
    await flushPromises()
    expect(wrapper.vm.trackingFailed).toBe(true)
    expect(JSON.parse(sessionStorage.getItem(key)!).operations).toEqual(['a'])
    await vi.advanceTimersByTimeAsync(2100)
    expect(wrapper.vm.trackingFailed).toBe(false)
    expect(JSON.parse(sessionStorage.getItem(key)!).operations).toEqual([])
    wrapper.unmount()
  })
})
