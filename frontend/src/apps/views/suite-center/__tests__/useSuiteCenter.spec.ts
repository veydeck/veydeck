import { useToastStore } from '@/stores/toast'
import { defineComponent } from 'vue'
import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  SuiteCatalogItem,
  SuiteInstallTaskResponse,
  SuiteInstanceSummary,
  SuiteListResponse,
} from '@/api/interface/suites'
import { useNodeStore } from '@/stores/node'
import {
  resetSuiteCenterRuntimeForTests,
  useSuiteCenter,
  validateSuitePackage,
} from '@/apps/views/suite-center/useSuiteCenter'

const api = vi.hoisted(() => ({
  upgrade: vi.fn(),
  download: vi.fn(),
  upgrades: vi.fn(),
  fetchSuites: vi.fn(),
  fetchInstallTasks: vi.fn(),
  fetchInstallProgress: vi.fn(),
  installSuite: vi.fn(),
  cancelInstall: vi.fn(),
  importSuite: vi.fn(),
  enableInstance: vi.fn(),
  disableInstance: vi.fn(),
  uninstallInstance: vi.fn(),
  deleteSuite: vi.fn(),
  deletePackage: vi.fn(),
}))
const windowManager = vi.hoisted(() => ({
  openWindowWithPayload: vi.fn(),
  registerGlobalOperation: vi.fn(),
  updateGlobalOperation: vi.fn(),
  finishGlobalOperation: vi.fn(),
  refreshDesktopState: vi.fn().mockResolvedValue(undefined),
  closeWindowsBySuiteInstanceId: vi.fn(),
}))

const healthRequest = vi.hoisted(() => vi.fn())
const statusRequest = vi.hoisted(() => vi.fn())
const startService = vi.hoisted(() => vi.fn())
vi.mock('@/api/modules/docker', () => ({
  dockerApi: {
    forNode: (node: string) => ({
      suiteHealth: () => healthRequest(node),
      fetchStatus: () => statusRequest(node),
      startService: () => startService(node),
    }),
  },
}))
vi.mock('@/api/modules/suites', () => ({ suitesApi: api }))
vi.mock('@/stores/window-manager', () => ({ useWindowManagerStore: () => windowManager }))

const response = <T>(data: T) => ({ success: true, code: 200, message: '', data })
const failedResponse = { success: false, code: 503, message: 'temporary', data: null }

const suite = (suiteId: string, instanceCount = 0): SuiteCatalogItem => ({
  composeProjectName: 'veydeck-example',
  recommendedPackageId: `package-${suiteId}`,
  hasUpdate: false,
  versions: [
    {
      packageId: `package-${suiteId}`,
      installable: true,
      prerelease: false,
      nodeIds: [],
      sizeBytes: 20,
      version: '1.0.0',
      name: suiteId,
      summary: '',
      icon: 'package',
      checksum: 'checksum',
      createdAt: '',
      instanceCount: 0,
    },
  ],
  suiteId,
  version: '1.0.0',
  name: suiteId,
  summary: '',
  icon: 'package',
  status: 'available',
  checksum: 'checksum',
  createdAt: '',
  updatedAt: '',
  instanceCount,
})

const instance = (suiteId: string, nodeId = 'local'): SuiteInstanceSummary => ({
  packageId: `package-${suiteId}`,
  instanceId: `instance-${suiteId}`,
  suiteId,
  version: '1.0.0',
  nodeId,
  composeProjectName: suiteId,
  status: 'installed',
  createdAt: '',
  updatedAt: '',
})

const task = (taskId = 'task-1', finished = false): SuiteInstallTaskResponse => ({
  autoEnable: true,
  packageId: 'package-suite-1',
  version: '1.0.0',
  checksum: 'checksum',
  taskId,
  instanceId: 'instance-suite-1',
  suiteId: 'suite-1',
  nodeId: 'local',
  progressPercent: finished ? 100 : 20,
  status: finished ? 'success' : 'running',
  currentStep: finished ? 'completed' : 'prepare',
  isFinished: finished,
  cancelRequested: false,
  createdAt: '',
  updatedAt: '',
})

/** 取消接口与进度轮询可能先后返回同一份终态。 */
const canceledTask = (): SuiteInstallTaskResponse => ({
  ...task('task-1', true),
  status: 'canceled',
  currentStep: 'canceled',
  cancelRequested: true,
})

const deferred = <T>() => {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise
  })
  return { promise, resolve }
}

const Harness = defineComponent({
  setup: () => useSuiteCenter(),
  template: '<div />',
})

function mountHarness() {
  const pinia = createPinia()
  const i18n = createI18n({
    legacy: false,
    locale: 'zh',
    messages: {
      zh: {
        app: {
          nodes: { master: '主控' },
          suiteCenter: {
            checkError: '无法检测运行环境',
            dockerStartFailed: '无法启动 Docker',
            upgradePollFailed: '无法获取升级进度',
            installOperationTitle: '安装 {name}',
            messages: {
              loadFailed: '加载失败',
              pollFailed: '轮询失败',
              installSuccess: '安装成功',
              installFailed: '安装失败',
              cancelInstallSuccess: '取消成功',
            },
          },
        },
      },
    },
  })
  const wrapper = mount(Harness, { global: { plugins: [pinia, i18n] } })
  return { wrapper, nodeStore: useNodeStore(pinia) }
}

describe('useSuiteCenter', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    resetSuiteCenterRuntimeForTests()
    vi.clearAllMocks()
    healthRequest.mockResolvedValue(response([]))
    statusRequest.mockResolvedValue(response({ dockerAvailable: true, dockerStatus: 'available' }))
    localStorage.clear()
    api.fetchSuites.mockResolvedValue(
      response<SuiteListResponse>({
        testChannel: false,
        hiddenPrereleaseSuites: 0,
        hiddenPrereleases: 0,
        catalog: [],
        instances: [],
      }),
    )
    api.fetchInstallTasks.mockResolvedValue(response([]))
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it.each(['notInstalled', 'notRunning', 'masked', 'permissionDenied', 'unknown'])(
    'Docker 为 %s 时保留目录与包操作，阻止全部实例写入和容器探测',
    async (dockerStatus) => {
      statusRequest.mockResolvedValue(response({ dockerAvailable: false, dockerStatus }))
      const item = suite('suite-1')
      const installed = instance('suite-1')
      api.fetchSuites.mockResolvedValue(response({ catalog: [item], instances: [installed] }))
      api.importSuite.mockResolvedValue(response({ version: '1.0.0' }))
      const { wrapper } = mountHarness()
      await flushPromises()
      expect(wrapper.vm.docker.status).toBe(dockerStatus)
      expect(wrapper.vm.catalog).toHaveLength(1)
      expect(wrapper.vm.instances[0]?.status).toBe('installed')
      expect(await wrapper.vm.installSuite(item, item.recommendedPackageId!)).toBe(false)
      await wrapper.vm.upgradeSuite(item, installed)
      for (const action of ['enable', 'disable', 'uninstall'] as const) {
        expect(await wrapper.vm.runInstanceAction(item, installed, action)).toBe(false)
      }
      for (const request of [
        api.installSuite,
        api.upgrade,
        api.enableInstance,
        api.disableInstance,
        api.uninstallInstance,
        healthRequest,
        startService,
      ]) {
        expect(request).not.toHaveBeenCalled()
      }
      expect((await wrapper.vm.importSuite(new File(['suite'], 'suite.vsp'))).valid).toBe(true)
      if (dockerStatus !== 'notRunning') await wrapper.vm.docker.start()
      expect(startService).not.toHaveBeenCalled()
      wrapper.unmount()
    },
  )

  it('跨节点迟到的探测不会放行当前节点，安装引导定位到当前节点', async () => {
    const late = deferred<unknown>()
    statusRequest
      .mockReturnValueOnce(late.promise)
      .mockResolvedValueOnce(response({ dockerAvailable: false, dockerStatus: 'notInstalled' }))
    const { wrapper, nodeStore } = mountHarness()
    expect(wrapper.vm.docker.available).toBe(false)
    nodeStore.currentNodeId = 'node-2'
    await flushPromises()
    late.resolve(response({ dockerAvailable: true, dockerStatus: 'available' }))
    await flushPromises()
    expect(wrapper.vm.docker.status).toBe('notInstalled')
    wrapper.vm.docker.openDocker()
    expect(windowManager.openWindowWithPayload).toHaveBeenCalledWith('docker-manager', {
      nodeId: 'node-2',
    })
    wrapper.unmount()
  })

  it('启动只作用于用户选中的节点，复检成功后恢复实例健康检查', async () => {
    const { wrapper, nodeStore } = mountHarness()
    await flushPromises()
    statusRequest.mockResolvedValueOnce(
      response({ dockerAvailable: false, dockerStatus: 'notRunning' }),
    )
    api.fetchSuites.mockResolvedValue(
      response({ catalog: [suite('example')], instances: [instance('example', 'node-2')] }),
    )
    nodeStore.currentNodeId = 'node-2'
    await flushPromises()
    expect(healthRequest).not.toHaveBeenCalled()
    startService.mockResolvedValue(response(true))
    await Promise.all([wrapper.vm.docker.start(), wrapper.vm.docker.start()])
    await flushPromises()
    expect(startService).toHaveBeenCalledExactlyOnceWith('node-2')
    expect(statusRequest).toHaveBeenLastCalledWith('node-2')
    expect(wrapper.vm.docker.available).toBe(true)
    expect(healthRequest).toHaveBeenCalledExactlyOnceWith('node-2')
    wrapper.unmount()
  })

  it('状态读取失败后按故障去重，恢复、离线和窗口销毁都停止沿用旧结果', async () => {
    statusRequest.mockResolvedValue(failedResponse)
    const { wrapper, nodeStore } = mountHarness()
    const error = vi.spyOn(useToastStore(), 'error')
    await flushPromises()
    expect(wrapper.vm.docker.status).toBe('unknown')
    await vi.advanceTimersByTimeAsync(30_000)
    expect(statusRequest).toHaveBeenCalledTimes(2)
    expect(error).toHaveBeenCalledExactlyOnceWith('无法检测运行环境')
    error.mockRestore()
    statusRequest.mockResolvedValue(response({ dockerAvailable: true, dockerStatus: 'available' }))
    await wrapper.vm.docker.recheck(true)
    expect(wrapper.vm.docker.available).toBe(true)
    nodeStore.currentNodeUnavailable = true
    expect(wrapper.vm.docker.available).toBe(false)
    statusRequest.mockClear()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(statusRequest).not.toHaveBeenCalled()
    nodeStore.currentNodeUnavailable = false
    await flushPromises()
    expect(wrapper.vm.docker.available).toBe(true)
    wrapper.unmount()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(statusRequest).toHaveBeenCalledTimes(1)
  })

  it('有效空目录刷新失败时保留原画面，自动故障去重，手动重试独立反馈', async () => {
    const { wrapper } = mountHarness()
    await flushPromises()
    const notifications = useToastStore().activeNotifications
    expect(wrapper.vm.phase).toBe('empty')
    api.fetchSuites.mockResolvedValue(failedResponse)
    await wrapper.vm.refreshSuites()
    await wrapper.vm.refreshSuites()
    expect(notifications).toHaveLength(1)
    await wrapper.vm.syncOnline()
    expect(notifications).toHaveLength(2)
    expect(wrapper.vm.phase).toBe('empty')
    expect(wrapper.vm.syncing).toBe(false)
    wrapper.unmount()
  })

  it('已有目录在请求中保留，迟到的失败不能覆盖后续成功结果', async () => {
    startingSuite()
    const { wrapper } = mountHarness()
    await flushPromises()
    const pending = deferred<typeof failedResponse>()
    api.fetchSuites.mockImplementationOnce(() => pending.promise)
    const refresh = wrapper.vm.syncOnline()
    expect(wrapper.vm.phase).toBe('ready')
    expect(wrapper.vm.syncing).toBe(true)
    await wrapper.vm.refreshSuites()
    pending.resolve(failedResponse)
    await refresh
    expect(wrapper.vm.phase).toBe('ready')
    expect(useToastStore().activeNotifications).toHaveLength(0)
    wrapper.unmount()
  })

  /** 构造已启用、探针正在启动的实例，健康结果由各用例推进。 */
  function startingSuite() {
    api.fetchSuites.mockResolvedValue(
      response({ catalog: [suite('web')], instances: [{ ...instance('web'), status: 'enabled' }] }),
    )
    const snapshot = {
      instanceId: 'instance-web',
      project: 'web',
      expected: ['web'],
      containers: [
        { id: 'web', service: 'web', name: 'web', state: 'running', health: 'starting' },
      ],
    }
    healthRequest.mockResolvedValue(response([snapshot]))
    return snapshot
  }

  it('刷新结果未变也更新时间，失败后可重新读取', async () => {
    startingSuite()
    const { wrapper } = mountHarness()
    await flushPromises()
    const previous = wrapper.vm.healthUpdatedAt
    await vi.advanceTimersByTimeAsync(1200)
    const request = wrapper.vm.refreshHealth()
    expect(wrapper.vm.checkingHealth).toBe(true)
    await request
    expect(wrapper.vm.healthUpdatedAt).toBe(Number(previous) + 1200)
    healthRequest.mockResolvedValueOnce({ success: false, message: '连接超时' })
    await wrapper.vm.refreshHealth()
    expect(wrapper.vm.healthError).toBe('连接超时')
    expect(wrapper.vm.health['instance-web']).toBeDefined()
    expect(wrapper.vm.checkingHealth).toBe(false)
    await wrapper.vm.refreshHealth()
    expect(wrapper.vm.healthError).toBe('')
    wrapper.unmount()
  })

  it('只轮询启动中的健康快照，探针稳定后停止，不重复加载目录', async () => {
    const snapshot = startingSuite()
    const { wrapper } = mountHarness()
    await flushPromises()
    expect(healthRequest).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(2999)
    expect(healthRequest).toHaveBeenCalledTimes(1)
    healthRequest.mockResolvedValue(
      response([{ ...snapshot, containers: [{ ...snapshot.containers[0], health: 'healthy' }] }]),
    )
    await vi.advanceTimersByTimeAsync(1)
    expect(wrapper.vm.health['instance-web']?.containers[0]?.health).toBe('healthy')
    await vi.advanceTimersByTimeAsync(9000)
    expect(healthRequest).toHaveBeenCalledTimes(2)
    expect(api.fetchSuites).toHaveBeenCalledTimes(1)
    wrapper.unmount()
  })

  it.each(['unmount', 'node', 'library'])('启动轮询在 %s 后不再请求旧节点', async (action) => {
    startingSuite()
    const { wrapper, nodeStore } = mountHarness()
    await flushPromises()
    if (action === 'unmount') wrapper.unmount()
    if (action === 'node') {
      api.fetchSuites.mockResolvedValue(response({ catalog: [], instances: [] }))
      nodeStore.currentNodeId = 'node-2'
    }
    if (action === 'library') wrapper.vm.libraryMode = true
    await flushPromises()
    await vi.advanceTimersByTimeAsync(9000)
    expect(healthRequest).toHaveBeenCalledTimes(1)
    if (action !== 'unmount') wrapper.unmount()
  })

  it('切换节点后丢弃上一个节点的容器快照', async () => {
    const late = deferred<unknown>()
    healthRequest
      .mockReturnValueOnce(late.promise)
      .mockResolvedValueOnce(
        response([{ instanceId: 'instance-new', project: 'new', expected: [], containers: [] }]),
      )
    api.fetchSuites
      .mockResolvedValueOnce(response({ catalog: [suite('old')], instances: [instance('old')] }))
      .mockResolvedValueOnce(
        response({ catalog: [suite('new')], instances: [instance('new', 'node-2')] }),
      )
    const { wrapper, nodeStore } = mountHarness()
    await flushPromises()
    nodeStore.currentNodeId = 'node-2'
    await flushPromises()
    late.resolve(
      response([{ instanceId: 'instance-old', project: 'old', expected: [], containers: [] }]),
    )
    await flushPromises()
    expect(healthRequest).toHaveBeenLastCalledWith('node-2')
    expect(Object.keys(wrapper.vm.health)).toEqual(['instance-new'])
    wrapper.unmount()
  })

  it('节点快速切换时旧响应不能覆盖当前节点', async () => {
    const localRequest = deferred<ReturnType<typeof response<SuiteListResponse>>>()
    const nodeRequest = deferred<ReturnType<typeof response<SuiteListResponse>>>()
    api.fetchSuites
      .mockImplementationOnce(() => localRequest.promise)
      .mockImplementationOnce(() => nodeRequest.promise)
    const { wrapper, nodeStore } = mountHarness()
    nodeStore.currentNodeId = 'node-2'
    await flushPromises()

    nodeRequest.resolve(
      response({
        testChannel: false,
        hiddenPrereleaseSuites: 0,
        hiddenPrereleases: 0,
        catalog: [suite('node-suite')],
        instances: [],
      }),
    )
    await flushPromises()
    localRequest.resolve(
      response({
        testChannel: false,
        hiddenPrereleaseSuites: 0,
        hiddenPrereleases: 0,
        catalog: [suite('local-suite')],
        instances: [],
      }),
    )
    await flushPromises()

    expect(wrapper.vm.catalog[0]?.suiteId).toBe('node-suite')
    wrapper.unmount()
  })

  it('安装轮询等待当前请求结束后才安排下一次请求', async () => {
    api.fetchInstallTasks.mockResolvedValue(response([task()]))
    const progressRequest = deferred<ReturnType<typeof response<SuiteInstallTaskResponse>>>()
    api.fetchInstallProgress.mockImplementation(() => progressRequest.promise)
    const { wrapper } = mountHarness()
    await flushPromises()

    expect(windowManager.registerGlobalOperation).toHaveBeenCalledWith(
      expect.objectContaining({
        operationId: 'suite-install:task-1',
        blocksNodeSwitch: false,
        cancellable: true,
      }),
    )

    await vi.advanceTimersByTimeAsync(5000)
    expect(api.fetchInstallProgress).toHaveBeenCalledTimes(1)

    progressRequest.resolve(response(task()))
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1000)
    expect(api.fetchInstallProgress).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })

  it('关闭并重开窗口复用后台轮询且恢复完成状态', async () => {
    api.fetchInstallTasks.mockResolvedValue(response([task()]))
    const progressRequest = deferred<ReturnType<typeof response<SuiteInstallTaskResponse>>>()
    api.fetchInstallProgress.mockImplementation(() => progressRequest.promise)
    const first = mountHarness().wrapper
    await flushPromises()
    first.unmount()

    const second = mountHarness().wrapper
    await flushPromises()
    expect(api.fetchInstallProgress).toHaveBeenCalledTimes(1)

    const silentRefresh = deferred<ReturnType<typeof response<SuiteListResponse>>>()
    api.fetchSuites.mockImplementationOnce(() => silentRefresh.promise)
    progressRequest.resolve(response(task('task-1', true)))
    await flushPromises()
    expect(second.vm.tasksById['task-1'].isFinished).toBe(true)
    expect(second.vm.refreshing).toBe(false)

    silentRefresh.resolve(
      response({
        testChannel: false,
        hiddenPrereleaseSuites: 0,
        hiddenPrereleases: 0,
        catalog: [suite('suite-1')],
        instances: [instance('suite-1')],
      }),
    )
    await flushPromises()
    expect(windowManager.finishGlobalOperation).toHaveBeenCalledWith('suite-install:task-1')
    second.unmount()
  })

  it('取消安装后清除已排队的轮询，任务只收尾一次', async () => {
    api.fetchInstallTasks.mockResolvedValue(response([task()]))
    api.fetchInstallProgress
      .mockResolvedValueOnce(response(task()))
      .mockResolvedValue(response(canceledTask()))
    api.cancelInstall.mockResolvedValue(response(canceledTask()))
    const { wrapper } = mountHarness()
    await flushPromises()

    await wrapper.vm.cancelInstall('task-1')
    await vi.advanceTimersByTimeAsync(1500)
    expect(api.fetchInstallProgress).toHaveBeenCalledTimes(1)
    expect(useToastStore().activeNotifications).toMatchObject([{ message: '取消成功' }])
    expect(windowManager.finishGlobalOperation).toHaveBeenCalledTimes(1)
    expect(windowManager.refreshDesktopState).toHaveBeenCalledTimes(1)
    expect(api.fetchSuites).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })

  it.each(['取消请求', '进度轮询'])('%s先返回取消终态时只通知并刷新一次', async (first) => {
    const progress = deferred<ReturnType<typeof response<SuiteInstallTaskResponse>>>()
    const cancellation = deferred<ReturnType<typeof response<SuiteInstallTaskResponse>>>()
    api.fetchInstallTasks.mockResolvedValue(response([task()]))
    api.fetchInstallProgress.mockReturnValueOnce(progress.promise)
    api.cancelInstall.mockReturnValueOnce(cancellation.promise)
    const { wrapper } = mountHarness()
    await flushPromises()
    const pending = wrapper.vm.cancelInstall('task-1')
    const [earlier, later] =
      first === '取消请求' ? [cancellation, progress] : [progress, cancellation]
    earlier.resolve(response(canceledTask()))
    await flushPromises()
    expect(wrapper.vm.isOperating('suite-1')).toBe(false)
    later.resolve(response(canceledTask()))
    await pending
    await flushPromises()

    expect(useToastStore().activeNotifications).toMatchObject([{ message: '取消成功' }])
    expect(windowManager.finishGlobalOperation).toHaveBeenCalledTimes(1)
    expect(windowManager.refreshDesktopState).toHaveBeenCalledTimes(1)
    expect(api.fetchSuites).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })

  it.each([
    ['运行中', response(task())],
    ['失败', failedResponse],
  ] as const)('取消后忽略迟到的%s轮询结果，不恢复任务或重试', async (_, result) => {
    const progress = deferred<typeof result>()
    api.fetchInstallTasks.mockResolvedValue(response([task()]))
    api.fetchInstallProgress.mockReturnValueOnce(progress.promise)
    api.cancelInstall.mockResolvedValue(response(canceledTask()))
    const { wrapper } = mountHarness()
    await flushPromises()

    await wrapper.vm.cancelInstall('task-1')
    progress.resolve(result)
    await flushPromises()
    expect(wrapper.vm.tasksById['task-1'].status).toBe('canceled')
    expect(wrapper.vm.currentNodeTasks).toHaveLength(0)
    await vi.advanceTimersByTimeAsync(1500)
    expect(api.fetchInstallProgress).toHaveBeenCalledTimes(1)
    expect(useToastStore().activeNotifications).toMatchObject([{ message: '取消成功' }])
    wrapper.unmount()
  })

  it('轮询已确认取消时，迟到的取消请求错误不再提示失败', async () => {
    const cancellation = deferred<typeof failedResponse>()
    api.fetchInstallTasks.mockResolvedValue(response([task()]))
    api.fetchInstallProgress
      .mockResolvedValueOnce(response(task()))
      .mockResolvedValueOnce(response(canceledTask()))
    api.cancelInstall.mockReturnValueOnce(cancellation.promise)
    const { wrapper } = mountHarness()
    await flushPromises()
    const pending = wrapper.vm.cancelInstall('task-1')
    await vi.advanceTimersByTimeAsync(1000)
    cancellation.resolve(failedResponse)
    expect(await pending).toBe(true)
    expect(useToastStore().activeNotifications).toMatchObject([{ message: '取消成功' }])
    wrapper.unmount()
  })

  it('重开窗口只为跟踪中的任务处理终态，不重放历史通知', async () => {
    api.fetchInstallTasks.mockResolvedValueOnce(response([task()]))
    api.fetchInstallProgress.mockResolvedValueOnce(response(task()))
    const first = mountHarness().wrapper
    await flushPromises()
    first.unmount()

    api.fetchInstallTasks.mockResolvedValueOnce(response([canceledTask(), task('history', true)]))
    const second = mountHarness().wrapper
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1500)
    expect(second.vm.tasksById.history.isFinished).toBe(true)
    expect(second.vm.isOperating('suite-1')).toBe(false)
    expect(api.fetchInstallProgress).toHaveBeenCalledTimes(1)
    expect(useToastStore().activeNotifications).toMatchObject([{ message: '取消成功' }])
    expect(windowManager.finishGlobalOperation).toHaveBeenCalledTimes(1)
    second.unmount()
  })

  it('连续轮询失败只提示一次并保留重试入口', async () => {
    api.fetchInstallTasks.mockResolvedValue(response([task()]))
    api.fetchInstallProgress.mockResolvedValue(failedResponse)
    const { wrapper } = mountHarness()
    const notify = vi.spyOn(useToastStore(), 'error')
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1000)
    await flushPromises()
    await vi.advanceTimersByTimeAsync(2000)
    await flushPromises()

    expect(wrapper.vm.pollingErrors['task-1']).toBe('轮询失败')
    await vi.advanceTimersByTimeAsync(5000)
    expect(notify).toHaveBeenCalledTimes(1)
    wrapper.unmount()
  })

  it('升级轮询连续失败与目录刷新均保留进度，恢复后再次失败才重新提醒', async () => {
    api.fetchSuites.mockResolvedValue(
      response({
        catalog: [suite('web')],
        instances: [{ ...instance('web'), status: 'upgrading' }],
      }),
    )
    const running = response([{ status: 'running', finishedAt: null }])
    api.upgrades.mockResolvedValueOnce(running).mockResolvedValue(failedResponse)
    const { wrapper } = mountHarness()
    const report = vi.spyOn(useToastStore(), 'error')
    await flushPromises()
    await vi.advanceTimersByTimeAsync(5000)
    await wrapper.vm.refreshSuites()
    await flushPromises()
    expect(wrapper.vm.upgrades['instance-web']?.status).toBe('running')
    expect(report).toHaveBeenCalledTimes(1)
    api.upgrades.mockResolvedValueOnce(running)
    await vi.advanceTimersByTimeAsync(5000)
    expect(report).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })

  it('不同套件操作状态相互独立', async () => {
    const firstAction = deferred<ReturnType<typeof response<SuiteInstanceSummary>>>()
    api.enableInstance.mockImplementationOnce(() => firstAction.promise)
    api.disableInstance.mockResolvedValue(response(instance('suite-2')))
    const { wrapper } = mountHarness()
    await flushPromises()

    const first = wrapper.vm.runInstanceAction(suite('suite-1'), instance('suite-1'), 'enable')
    const second = wrapper.vm.runInstanceAction(suite('suite-2'), instance('suite-2'), 'disable')
    await flushPromises()
    expect(wrapper.vm.isOperating('suite-1')).toBe(true)
    expect(wrapper.vm.isOperating('suite-2')).toBe(false)

    firstAction.resolve(response(instance('suite-1')))
    await first
    await second
    expect(wrapper.vm.isOperating('suite-1')).toBe(false)
    wrapper.unmount()
  })

  it('卸载期间仅更新实例状态并静默同步目录', async () => {
    const installedSuite = suite('suite-1', 1)
    const installedInstance = instance('suite-1')
    api.fetchSuites
      .mockResolvedValueOnce(
        response<SuiteListResponse>({
          testChannel: false,
          hiddenPrereleaseSuites: 0,
          hiddenPrereleases: 0,
          catalog: [installedSuite],
          instances: [installedInstance],
        }),
      )
      .mockResolvedValueOnce(
        response<SuiteListResponse>({
          testChannel: false,
          hiddenPrereleaseSuites: 0,
          hiddenPrereleases: 0,
          catalog: [suite('suite-1')],
          instances: [],
        }),
      )
    const uninstallRequest = deferred<ReturnType<typeof response<null>>>()
    api.uninstallInstance.mockImplementationOnce(() => uninstallRequest.promise)
    const { wrapper } = mountHarness()
    await flushPromises()

    const uninstall = wrapper.vm.runInstanceAction(installedSuite, installedInstance, 'uninstall')
    await flushPromises()
    expect(wrapper.vm.instances[0]?.status).toBe('uninstalling')
    expect(wrapper.vm.refreshing).toBe(false)

    uninstallRequest.resolve(response(null))
    expect(await uninstall).toBe(true)
    expect(wrapper.vm.instances).toEqual([])
    expect(wrapper.vm.refreshing).toBe(false)
    wrapper.unmount()
  })

  it('实例操作失败后恢复原状态', async () => {
    const installedSuite = suite('suite-1', 1)
    const installedInstance = instance('suite-1')
    api.fetchSuites.mockResolvedValueOnce(
      response<SuiteListResponse>({
        testChannel: false,
        hiddenPrereleaseSuites: 0,
        hiddenPrereleases: 0,
        catalog: [installedSuite],
        instances: [installedInstance],
      }),
    )
    api.enableInstance.mockResolvedValueOnce(failedResponse)
    const { wrapper } = mountHarness()
    await flushPromises()

    expect(await wrapper.vm.runInstanceAction(installedSuite, installedInstance, 'enable')).toBe(
      false,
    )
    expect(wrapper.vm.instances[0]?.status).toBe('installed')
    wrapper.unmount()
  })

  it('由后端判断版本占用并保留阻塞节点信息', async () => {
    const blockers = [
      {
        packageId: 'package-used-suite',
        version: '1.0.0',
        nodeId: 'node-a',
        instanceId: 'instance-a',
        taskId: null,
      },
    ]
    api.deleteSuite.mockResolvedValueOnce({
      success: false,
      code: 409,
      errorCode: 'SUITE_RESOURCE_IN_USE',
      message: 'in use',
      data: blockers,
    })
    api.deletePackage.mockResolvedValue(response(null))
    const { wrapper } = mountHarness()
    await flushPromises()
    expect(await wrapper.vm.deleteSuite(suite('used-suite', 1))).toBe(false)
    expect(wrapper.vm.deleteOccupants).toEqual(blockers)
    expect(await wrapper.vm.deleteSuite(suite('used-suite', 1), 'unused-v2')).toBe(true)
    expect(api.deletePackage).toHaveBeenCalledWith('unused-v2')
    expect(wrapper.vm.deleteOccupants).toEqual([])
    wrapper.unmount()
  })

  it('安装必须提交属于目标套件的明确版本包', async () => {
    api.installSuite.mockResolvedValue(response(task()))
    api.fetchInstallProgress.mockResolvedValue(response(task()))
    const { wrapper } = mountHarness()
    await flushPromises()
    expect(await wrapper.vm.installSuite(suite('suite-1'), '')).toBe(false)
    expect(await wrapper.vm.installSuite(suite('suite-1'), 'foreign-package')).toBe(false)
    expect(api.installSuite).not.toHaveBeenCalled()
    expect(await wrapper.vm.installSuite(suite('suite-1'), 'package-suite-1', true)).toBe(true)
    expect(api.installSuite).toHaveBeenCalledWith('suite-1', 'local', 'package-suite-1', true, true)
    wrapper.unmount()
  })
})

describe('validateSuitePackage', () => {
  it('校验 .vsp 扩展名和 50 MiB 上限', () => {
    expect(validateSuitePackage(new File(['ok'], 'suite.vsp')).valid).toBe(true)
    expect(validateSuitePackage(new File(['bad'], 'suite.zip')).reason).toBe('extension')
    const oversized = new File(['x'], 'large.vsp')
    Object.defineProperty(oversized, 'size', { value: 50 * 1024 * 1024 + 1 })
    expect(validateSuitePackage(oversized).reason).toBe('size')
  })
})
