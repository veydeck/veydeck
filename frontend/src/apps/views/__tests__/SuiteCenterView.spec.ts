import { nextTick, ref } from 'vue'
import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  SuiteCatalogItem,
  SuiteInstallTaskResponse,
  SuiteInstanceSummary,
} from '@/api/interface/suites'
import { useToastStore } from '@/stores/toast'
import en from '@/locales/en'
import zh from '@/locales/zh'
import SuiteCenterView from '@/apps/views/SuiteCenterView.vue'
import SuiteDetailDialog from '@/apps/views/suite-center/SuiteDetailDialog.vue'
import { suiteDocker } from '@/apps/views/suite-center/__tests__/suiteDocker'

const state = vi.hoisted(() => ({
  value: {} as Record<string, unknown>,
}))

vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({ openWindowWithPayload: vi.fn() }),
}))
vi.mock('@/api/modules/suites', () => ({
  suitesApi: { preflight: async () => ({ success: true }) },
}))
vi.mock('@/api/modules/docker', () => ({
  dockerApi: {
    forNode: () => ({
      suiteStorage: async () => ({
        success: true,
        data: { items: [], partial: false, dockerStatus: 'available' },
      }),
    }),
  },
}))
vi.mock('@/apps/views/suite-center/useSuiteCenter', () => ({
  useSuiteCenter: () => state.value,
  validateSuitePackage: vi.fn(() => ({ valid: true })),
}))

const suite = (suiteId: string, category = 'other'): SuiteCatalogItem => ({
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
  name: suiteId === 'scanner' ? '主机扫描器' : '协议实验室',
  summary: suiteId === 'scanner' ? '扫描节点漏洞' : '学习网络协议',
  icon: 'package',
  status: 'available',
  checksum: 'checksum',
  createdAt: '',
  updatedAt: '',
  instanceCount: suiteId === 'protocol' ? 1 : 0,
  category,
})

const installed: SuiteInstanceSummary = {
  packageId: 'package-protocol',
  instanceId: 'instance-protocol',
  suiteId: 'protocol',
  version: '1.0.0',
  nodeId: 'local',
  composeProjectName: 'protocol',
  status: 'enabled',
  createdAt: '',
  updatedAt: '',
}

const installingTask: SuiteInstallTaskResponse = {
  autoEnable: true,
  packageId: 'package-scanner',
  version: '1.0.0',
  checksum: 'checksum',
  taskId: 'task-scanner',
  instanceId: 'instance-scanner',
  suiteId: 'scanner',
  nodeId: 'local',
  progressPercent: 48,
  status: 'running',
  currentStep: 'pull_registry_image',
  isFinished: false,
  cancelRequested: false,
  createdAt: '',
  updatedAt: '',
}

function setupState() {
  state.value = {
    docker: suiteDocker(),
    activeOperations: ref({}),
    health: ref({}),
    upgrades: ref({}),
    refreshHealth: vi.fn(),
    checkingHealth: ref(false),
    libraryMode: ref(false),
    testChannel: ref(false),
    downloadFor: vi.fn(),
    onlineEnabled: ref(false),
    syncing: ref(false),
    refreshedAt: ref(null),
    hiddenPrereleaseSuites: ref(0),
    hiddenPrereleases: ref(0),
    savingChannel: ref(false),
    saveChannel: vi.fn().mockResolvedValue(true),
    cancelInstall: vi.fn(),
    catalog: ref([suite('scanner', 'tools'), suite('protocol')]),
    currentNodeId: ref('local'),
    currentNodeUnavailable: ref(false),
    deleteOccupants: ref([]),
    deleteSuite: vi.fn(),
    deletePackage: vi.fn(),
    importSuite: vi.fn().mockResolvedValue({ valid: false }),
    installSuite: vi.fn(),
    instances: ref([installed]),
    isOperating: vi.fn(() => false),
    phase: ref('ready'),
    pollingErrors: ref({}),
    refreshSuites: vi.fn(),
    refreshing: ref(false),
    retryInstallPolling: vi.fn(),
    runInstanceAction: vi.fn(),
    tasksById: ref({}),
  }
}

function mountView() {
  const pinia = createPinia()
  const i18n = createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })
  return mount(SuiteCenterView, { global: { plugins: [pinia, i18n] } })
}

describe('SuiteCenterView', () => {
  beforeEach(() => {
    localStorage.clear()
    setupState()
  })

  it.each([
    ['notInstalled', '未检测到 Docker 环境'],
    ['notRunning', 'Docker 服务未运行'],
    ['masked', 'Docker 服务已被系统屏蔽'],
    ['permissionDenied', '无权限访问 Docker 服务'],
    ['unknown', 'Docker 服务状态未知'],
  ] as const)('按 %s 提供处理引导，保留浏览和导入，禁用安装', async (status, title) => {
    const docker = suiteDocker(status)
    state.value.docker = docker
    const wrapper = mountView()
    const notice = wrapper.get('[data-ui=suite-docker-notice]')
    expect(notice.text()).toContain(title)
    expect(wrapper.get('[data-slot=scanner] [data-ui=suite-status]').text()).toBe('未安装')
    expect(wrapper.get('[data-slot=protocol] [data-ui=suite-status]').text()).toBe('运行状态未知')
    expect(notice.find('[data-ui=suite-open-docker]').exists()).toBe(status === 'notInstalled')
    expect(notice.find('[data-ui=suite-start-docker]').exists()).toBe(status === 'notRunning')
    await notice.get('[data-ui=suite-recheck-docker]').trigger('click')
    expect(docker.recheck).toHaveBeenCalledWith(true)
    expect(wrapper.get('[data-ui=suite-import]').attributes('disabled')).toBeUndefined()
    await wrapper.get('[data-ui=suite-card][data-slot=scanner] button').trigger('click')
    expect(wrapper.get('[data-ui=suite-install-action]').attributes('disabled')).toBeDefined()
    wrapper.unmount()
  })

  it('被系统屏蔽时本地套件管理不受影响', async () => {
    state.value.docker = suiteDocker('masked')
    const wrapper = mountView()
    await wrapper.get('[data-ui=suite-library]').trigger('click')
    expect(wrapper.find('[data-ui=suite-docker-notice]').exists()).toBe(false)
    expect(wrapper.get('[data-ui=suite-import]').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })

  it('被系统屏蔽时禁用实例操作和容器诊断', async () => {
    state.value.docker = suiteDocker('masked')
    const wrapper = mountView()
    await wrapper.get('[data-ui=suite-card][data-slot=protocol] button').trigger('click')
    const detail = wrapper.get('[data-slot=suite-detail-content]')
    const actions = detail.findAll('[data-ui=suite-instance-actions] button')
    expect(actions).toHaveLength(2)
    for (const action of actions) expect(action.attributes('disabled')).toBeDefined()
    await detail.get('[data-ui=suite-tab-diagnostics]').trigger('click')
    expect(detail.get('[data-ui=suite-docker-notice]').text()).toContain('系统禁止启动')
    expect(detail.find('[data-ui=suite-refresh-health]').exists()).toBe(false)
    wrapper.unmount()
  })

  it.each(['enabled', 'error'])('加载完成后定位通知对应的 %s 实例', async (status) => {
    const phase = ref('loading')
    state.value.phase = phase
    state.value.instances = ref([{ ...installed, status }])
    const wrapper = mountView()
    await wrapper.setProps({ payload: { subjectId: installed.instanceId, nodeId: 'local' } })
    expect(wrapper.find('[data-slot=suite-detail-content]').exists()).toBe(false)
    phase.value = 'ready'
    await flushPromises()
    expect(wrapper.getComponent(SuiteDetailDialog).props('suite')?.suiteId).toBe('protocol')
    expect(useToastStore().activeNotifications).toHaveLength(0)
    wrapper.unmount()
  })

  it.each([
    ['安装失败或已卸载', [], 'local', false],
    ['重新安装', [{ ...installed, instanceId: 'new-instance' }], 'local', false],
    ['不同节点', [installed], 'other', false],
    ['套件库', [installed], 'local', true],
  ] as const)('%s 时打开通知不弹警告或误选实例', async (_, instances, nodeId, library) => {
    state.value.instances = ref(instances)
    state.value.libraryMode = ref(library)
    const wrapper = mountView()
    await wrapper.setProps({ payload: { subjectId: installed.instanceId, nodeId } })
    await flushPromises()
    expect(wrapper.find('[data-slot=suite-detail-content]').exists()).toBe(false)
    expect(useToastStore().activeNotifications).toHaveLength(0)
    wrapper.unmount()
  })

  it('从通知打开套件中心时保留正在查看的其他详情', async () => {
    const wrapper = mountView()
    await wrapper.get('[data-ui=suite-card][data-slot=scanner] button').trigger('click')
    await wrapper.setProps({ payload: { subjectId: installed.instanceId, nodeId: 'local' } })
    await flushPromises()
    expect(wrapper.getComponent(SuiteDetailDialog).props('suite')?.suiteId).toBe('scanner')
    expect(useToastStore().activeNotifications).toHaveLength(0)
    wrapper.unmount()
  })

  it('一级导航使用图文，分类只显示名称和数量，刷新与导入各用一种形式', async () => {
    const wrapper = mountView()
    for (const key of ['suite-catalog', 'suite-library', 'suite-data']) {
      const item = wrapper.get('[data-ui=' + key + ']')
      expect(item.findAll('svg')).toHaveLength(1)
      expect(item.text()).toBeTruthy()
    }
    expect(wrapper.get('[data-ui=suite-category-list]').find('svg').exists()).toBe(false)
    expect(wrapper.get('[data-ui=suite-import]').find('svg').exists()).toBe(false)
    const refresh = wrapper.get('[data-ui=suite-refresh]')
    expect(refresh.attributes('aria-label')).toBe('刷新')
    expect(refresh.attributes('title')).toBe('刷新')
    expect(refresh.text()).toBe('')
    const syncing = state.value.syncing as ReturnType<typeof ref<boolean>>
    syncing.value = true
    await nextTick()
    expect(refresh.attributes('aria-busy')).toBe('true')
    expect(refresh.attributes('disabled')).toBeDefined()
    expect(refresh.findAll('svg')).toHaveLength(1)
    wrapper.unmount()
  })

  it('目录导航与工具栏分别提供分类、搜索和操作区', () => {
    const wrapper = mountView()
    const sidebar = wrapper.get('[data-slot=category-navigation]')
    const toolbar = wrapper.get('[data-ui=suite-toolbar]')
    expect(sidebar.element.tagName).toBe('ASIDE')
    expect(sidebar.find('[data-ui=suite-category-list]').exists()).toBe(true)
    expect(toolbar.find('[data-slot=search] [data-slot=suite-search]').exists()).toBe(true)
    expect(toolbar.find('[data-slot=actions] [data-ui=suite-import]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('分类按钮提供选中语义并筛选重复卡片', async () => {
    const wrapper = mountView()
    const toolsButton = wrapper
      .findAll('[data-ui="suite-category-list"] button')
      .find((button) => button.text().includes('工具'))
    expect(toolsButton?.attributes('aria-pressed')).toBe('false')

    await toolsButton?.trigger('click')
    expect(toolsButton?.attributes('aria-pressed')).toBe('true')
    expect(wrapper.find('[data-slot="scanner"]').exists()).toBe(true)
    expect(wrapper.find('[data-slot="protocol"]').exists()).toBe(false)
  })

  it('数据页保留分类，选择分类直接返回套件目录', async () => {
    const wrapper = mountView()
    expect(wrapper.find('[data-ui=suite-context]').exists()).toBe(false)
    expect(wrapper.get('aside [data-ui=suite-channel]').attributes('title')).toContain(
      '套件中心设置',
    )
    await wrapper.get('[data-ui=suite-data]').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-slot=suite-storage-note]').exists()).toBe(true)
    await wrapper.get('[data-ui=suite-category-list] [data-slot=tools]').trigger('click')
    expect(wrapper.find('[data-slot=scanner]').exists()).toBe(true)
    expect(wrapper.find('[data-slot=protocol]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('目录卡片只用指示灯提示更新，详情只显示名称和版本', async () => {
    const item = suite('protocol')
    item.hasUpdate = true
    item.versions[0]!.name = item.name
    state.value.catalog = ref([item])
    const wrapper = mountView()
    const card = wrapper.get('[data-ui=suite-card]')
    expect(card.text()).not.toContain('protocol')
    expect(card.text()).not.toContain('1.0.0')
    expect(card.get('[data-ui=suite-update]').attributes('title')).toBe('有新版本可用')
    await card.get('button').trigger('click')
    const detail = wrapper.get('[data-slot=suite-detail-content]')
    expect(detail.text()).not.toContain('protocol')
    expect(detail.text()).toContain('协议实验室')
    expect(detail.find('[data-ui=suite-tab-records]').exists()).toBe(false)
    expect(detail.find('[data-ui=suite-intent]').exists()).toBe(false)
    expect(detail.get('[data-ui=suite-version-summary]').text()).toContain('最新可安装 1.0.0')
    wrapper.unmount()
  })

  it('名称、套件 ID 和摘要均可用于搜索', async () => {
    const wrapper = mountView()
    const search = wrapper.find('[data-slot="suite-search"] input')
    await search.setValue('漏洞')
    expect(wrapper.find('[data-slot="scanner"]').exists()).toBe(true)
    expect(wrapper.find('[data-slot="protocol"]').exists()).toBe(false)

    await search.setValue('protocol')
    expect(wrapper.find('[data-slot="protocol"]').exists()).toBe(true)
  })

  it('明确区分加载失败和空目录状态', async () => {
    const wrapper = mountView()
    const phase = state.value.phase as ReturnType<typeof ref<string>>
    phase.value = 'error'
    await nextTick()
    expect(wrapper.find('[data-ui="suite-load-error"]').text()).toContain('重试')

    phase.value = 'empty'
    await nextTick()
    const emptyState = wrapper.find('[data-ui="suite-empty-catalog"]')
    expect(emptyState.classes()).toContain('suite-state')
    expect(emptyState.find('.vl-empty-description').exists()).toBe(true)
  })

  it('刷新时保留原有套件列表，仅禁用刷新按钮', async () => {
    const wrapper = mountView()
    const refreshing = state.value.refreshing as ReturnType<typeof ref<boolean>>

    const grid = wrapper.get('.suite-grid').element
    refreshing.value = true
    await nextTick()

    const results = wrapper.find('[data-slot="suite-results"]')
    expect(results.attributes('aria-busy')).toBe('true')
    expect(results.find('[data-ui="suite-results-loading"]').exists()).toBe(false)
    expect(results.get('.suite-grid').element).toBe(grid)
    expect(wrapper.find('[data-ui="suite-refresh"]').attributes('disabled')).toBeDefined()
  })

  it.each([
    [true, 'success', false],
    [false, 'success', true],
    [true, 'failed', true],
    [true, 'canceled', true],
  ] as const)(
    '自动启用 %s，任务结束为 %s 时详情可见性为 %s',
    async (autoEnable, status, visible) => {
      const tasks = ref<Record<string, SuiteInstallTaskResponse>>({})
      state.value.tasksById = tasks
      const wrapper = mountView()
      const card = wrapper.get('[data-slot="scanner"]')
      expect(card.get('[data-ui=suite-status]').classes()).toContain('vl-tag--light')
      expect(card.text()).not.toMatch(/安装|管理/)
      await card.get('button').trigger('click')
      tasks.value = { [installingTask.taskId]: { ...installingTask, autoEnable } }
      await nextTick()
      tasks.value = {
        [installingTask.taskId]: {
          ...installingTask,
          autoEnable,
          status,
          isFinished: true,
          currentStep: status === 'failed' ? 'enable_failed' : 'completed',
        },
      }
      await flushPromises()
      expect(wrapper.find('[data-slot=suite-detail-content]').exists()).toBe(visible)
      wrapper.unmount()
    },
  )

  it('已结束的历史任务不会关闭重新打开的详情', async () => {
    const wrapper = mountView()
    await wrapper.get('[data-slot=scanner] button').trigger('click')
    const tasks = state.value.tasksById as ReturnType<
      typeof ref<Record<string, SuiteInstallTaskResponse>>
    >
    tasks.value = {
      [installingTask.taskId]: {
        ...installingTask,
        isFinished: true,
        status: 'success',
        currentStep: 'completed',
      },
    }
    await flushPromises()
    expect(wrapper.find('[data-slot=suite-detail-content]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('安装任务仅在应用内详情窗口展示进度', async () => {
    state.value.tasksById = ref({ [installingTask.taskId]: installingTask })
    const wrapper = mountView()

    expect(wrapper.find('[data-slot="scanner"] [data-ui="suite-install-task"]').exists()).toBe(
      false,
    )

    await wrapper.find('[data-slot="scanner"] .suite-card__main').trigger('click')
    expect(wrapper.find('[data-ui="suite-install-task"]').exists()).toBe(true)
    expect(document.body.querySelector('[data-ui="suite-detail-dialog"]')).toBeNull()
  })

  it('在右侧内容区打开导入工作台并在返回后保留筛选状态', async () => {
    const wrapper = mountView()
    const toolsButton = wrapper
      .findAll('[data-ui="suite-category-list"] button')
      .find((button) => button.text().includes('工具'))!
    await toolsButton.trigger('click')
    await wrapper.find('[data-slot="suite-search"] input').setValue('scanner')

    await wrapper.find('[data-ui="suite-import"]').trigger('click')
    expect(wrapper.find('[data-ui="suite-category-list"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="suite-import-view"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="suite-toolbar"]').exists()).toBe(false)
    expect(wrapper.find('[data-slot="suite-results"]').exists()).toBe(false)
    expect(document.body.querySelector('[data-ui="suite-import-dialog"]')).toBeNull()

    expect(wrapper.find('[data-ui="suite-import-header-back"]').text()).toBe('返回')
    expect(wrapper.find('[data-ui=suite-import-header-back] svg').exists()).toBe(false)
    expect(wrapper.find('[data-ui="suite-import-back"]').exists()).toBe(false)
    await wrapper.find('[data-ui="suite-import-header-back"]').trigger('click')
    expect(wrapper.find('[data-ui="suite-toolbar"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="suite-import-view"]').exists()).toBe(false)
    expect(wrapper.find('[data-slot="suite-search"] input').attributes('value')).toBe('scanner')
    expect(toolsButton.attributes('aria-pressed')).toBe('true')
    wrapper.unmount()
  })

  it.each([
    '[data-ui=suite-library]',
    '[data-ui=suite-catalog]',
    '[data-ui=suite-data]',
    '[data-slot=tools]',
  ])('在本地套件选择文件后点击 %s 放弃导入', async (target) => {
    state.value.libraryMode = ref(true)
    const wrapper = mountView()
    await wrapper.get('[data-ui=suite-import]').trigger('click')
    const input = wrapper.get<HTMLInputElement>('#suite-package-file')
    Object.defineProperty(input.element, 'files', {
      value: [new File(['a'], 'a.vsp'), new File(['b'], 'b.vsp')],
    })
    await input.trigger('change')
    expect(wrapper.findAll('[data-ui=suite-import-row]')).toHaveLength(2)
    await wrapper.get(target).trigger('click')
    expect(wrapper.find('[data-ui=suite-import-view]').exists()).toBe(false)
    expect(state.value.importSuite).not.toHaveBeenCalled()
    await wrapper.get('[data-ui=suite-library]').trigger('click')
    await wrapper.get('[data-ui=suite-import]').trigger('click')
    expect(wrapper.findAll('[data-ui=suite-import-row]')).toHaveLength(0)
    wrapper.unmount()
  })

  it('仅在上传期间锁定菜单', async () => {
    let finish!: () => void
    const upload = state.value.importSuite as ReturnType<typeof vi.fn>
    upload.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = () => resolve({ valid: true })
      }),
    )
    const wrapper = mountView()
    await wrapper.get('[data-ui=suite-import]').trigger('click')
    const input = wrapper.get<HTMLInputElement>('#suite-package-file')
    Object.defineProperty(input.element, 'files', { value: [new File(['a'], 'a.vsp')] })
    await input.trigger('change')
    await wrapper.get('[data-ui=suite-confirm-import]').trigger('click')
    expect(wrapper.get('[data-ui=suite-library]').attributes('disabled')).toBeDefined()
    finish()
    await flushPromises()
    await wrapper.get('[data-ui=suite-library]').trigger('click')
    expect(wrapper.find('[data-ui=suite-import-view]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('导入失败保留文件，重试成功后展示汇总并刷新目录', async () => {
    const importSuite = state.value.importSuite as ReturnType<typeof vi.fn>
    importSuite.mockResolvedValueOnce({ valid: false }).mockResolvedValueOnce({ valid: true })
    const wrapper = mountView()
    await wrapper.find('[data-ui="suite-import"]').trigger('click')

    const file = new File(['suite'], 'security-tools.vsp')
    const input = wrapper.get<HTMLInputElement>('#suite-package-file')
    Object.defineProperty(input.element, 'files', { configurable: true, value: [file] })
    await input.trigger('change')
    await wrapper.find('[data-ui="suite-confirm-import"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-ui="suite-import-view"]').exists()).toBe(true)
    expect(wrapper.find('[data-slot="selected-package"]').text()).toBe('security-tools.vsp')

    await wrapper.find('[data-ui="suite-retry-import"]').trigger('click')
    await flushPromises()
    expect(importSuite).toHaveBeenCalledTimes(2)
    expect(importSuite).toHaveBeenLastCalledWith(file)
    expect(wrapper.text()).toContain('导入成功')
    expect(state.value.refreshSuites).toHaveBeenCalledTimes(2)
    await wrapper.get('[data-ui="suite-import-header-back"]').trigger('click')
    expect(wrapper.find('[data-ui="suite-import-view"]').exists()).toBe(false)
    expect(wrapper.find('[data-ui="suite-toolbar"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('通道设置需要二次确认，节点离线仍可浏览版本库', async () => {
    state.value.currentNodeUnavailable = ref(true)
    const wrapper = mountView()
    expect(wrapper.find('[data-ui="node-unavailable"]').exists()).toBe(true)
    expect(wrapper.findAll('[data-ui="suite-card"]')).toHaveLength(2)
    await wrapper.get('[data-ui="suite-channel"]').trigger('click')
    await wrapper.get('[data-ui="suite-change-channel"]').trigger('click')
    expect(state.value.saveChannel).not.toHaveBeenCalled()
    await wrapper.get('[data-ui="suite-change-channel"]').trigger('click')
    expect(state.value.saveChannel).toHaveBeenCalledWith(true)
    await flushPromises()
    await wrapper.get('[data-ui="suite-library"]').trigger('click')
    expect((state.value.libraryMode as ReturnType<typeof ref<boolean>>).value).toBe(true)
    wrapper.unmount()
  })

  it('空目录只展示去重后的测试套件数，打开设置不自动加入通道', async () => {
    state.value.catalog = ref([])
    state.value.phase = ref('empty')
    state.value.hiddenPrereleaseSuites = ref(6)
    state.value.hiddenPrereleases = ref(30)
    const wrapper = mountView()
    const notice = wrapper.get('[data-ui="hidden-prereleases"]')
    expect(notice.attributes('data-slot')).toBe('empty')
    expect(notice.text()).toContain('测试通道有 6 个套件可用')
    expect(notice.text()).not.toContain('30')
    expect(wrapper.findAll('[data-ui="hidden-prereleases"]')).toHaveLength(1)
    expect(wrapper.find('[data-ui="suite-empty-catalog"] .vl-empty-description').exists()).toBe(
      false,
    )
    expect(wrapper.find('[data-ui="suite-install-action"]').exists()).toBe(false)
    expect(notice.find('[data-ui=suite-notice-settings] svg').exists()).toBe(false)
    await notice.get('[data-ui="suite-notice-settings"]').trigger('click')
    expect(wrapper.get('[data-ui="suite-change-channel"]').text()).toContain('加入测试通道')
    expect(state.value.saveChannel).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('有可见套件时提示紧凑显示，筛选无结果和本地套件不展示通道引导', async () => {
    state.value.hiddenPrereleaseSuites = ref(3)
    const wrapper = mountView()
    const notice = wrapper.get('[data-ui="hidden-prereleases"]')
    expect(notice.attributes('data-slot')).toBe('compact')
    expect(notice.text()).toContain('测试通道有 3 个套件可用')
    expect(notice.text()).not.toContain('暂无可用套件')
    const input = wrapper.get('[data-slot="suite-search"] input')
    await input.setValue('missing-suite')
    expect(wrapper.find('[data-ui="suite-empty-filter"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="hidden-prereleases"]').exists()).toBe(false)
    await input.setValue('')
    await wrapper.get('[data-ui="suite-library"]').trigger('click')
    expect(wrapper.find('[data-ui="hidden-prereleases"]').exists()).toBe(false)
    wrapper.unmount()
  })
})
