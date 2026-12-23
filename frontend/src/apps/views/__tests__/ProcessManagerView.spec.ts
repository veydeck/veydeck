import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ProcessListPage } from '@/api/generated'
import ProcessManagerView from '../ProcessManagerView.vue'
import zh from '@/locales/zh'
import { VeySelect } from '@/components/ui'

const api = vi.hoisted(() => ({
  forNode: vi.fn(),
  listProcesses: vi.fn(),
  listNetworkConnections: vi.fn(),
  terminate: vi.fn(),
  createForceKillConfirmation: vi.fn(),
  forceKill: vi.fn(),
}))
const confirmation = vi.hoisted(() => ({ showConfirmation: vi.fn() }))
const notifications = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }))

vi.mock('@/api/modules/process', () => ({ processApi: { forNode: api.forNode } }))
vi.mock('@/stores/node', () => ({ useNodeStore: () => ({ currentNodeId: 'global-node' }) }))
vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({ updateWindowRuntimeState: vi.fn() }),
}))
vi.mock('@/stores/confirmation-modal', () => ({
  useConfirmationModalStore: () => confirmation,
}))
vi.mock('@/stores/toast', () => ({ useToastStore: () => notifications }))

const response = <T>(data: T) => ({ success: true, code: 200, message: '', data })
const processId = 'a'.repeat(64)
const page: ProcessListPage = {
  snapshotId: 'snapshot-view',
  entries: [
    {
      processId,
      pid: 42,
      name: 'worker',
      parentPid: 1,
      threadCount: 2,
      userName: 'root',
      state: 'running',
      cpuPercent: 1,
      memoryPercent: 2,
      connectionCount: 0,
      startedAt: '2026-07-16T00:00:00.000Z',
      management: { kind: 'custom' },
      capabilities: { canTerminate: true, canForceKill: true },
    },
  ],
  page: 1,
  pageSize: 100,
  availableTotal: 1,
  total: 1,
  counts: { running: 1 },
  sampledAt: '2026-07-16T00:00:00.000Z',
  coverage: {
    status: 'complete',
    scannedCount: 1,
    succeededCount: 1,
    failedCount: 0,
    warnings: [],
  },
}

describe('ProcessManagerView', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    api.forNode.mockReturnValue({
      listProcesses: api.listProcesses,
      listNetworkConnections: api.listNetworkConnections,
      terminate: api.terminate,
      createForceKillConfirmation: api.createForceKillConfirmation,
      forceKill: api.forceKill,
    })
    api.listProcesses.mockResolvedValue(response(page))
    api.listNetworkConnections.mockResolvedValue(
      response({
        entries: [],
        page: 1,
        pageSize: 100,
        availableTotal: 0,
        total: 0,
        byState: {},
        byProtocol: {},
        sampledAt: '2026-07-16T00:00:00.000Z',
        coverage: {
          status: 'complete',
          scannedCount: 0,
          succeededCount: 0,
          failedCount: 0,
          warnings: [],
        },
      }),
    )
    api.createForceKillConfirmation.mockResolvedValue(
      response({ confirmationToken: 'confirm-token', expiresAt: '2026-07-16T00:01:00.000Z' }),
    )
    api.forceKill.mockResolvedValue(
      response({
        idempotencyKey: '00000000-0000-4000-8000-000000000001',
        processId,
        pid: 42,
        processName: 'worker',
        signal: 'kill',
        status: 'delivered',
        deliveredAt: '2026-07-16T00:00:01.000Z',
      }),
    )
    confirmation.showConfirmation.mockResolvedValue(true)
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  /** 使用真实列表组件验证标签切换和轮询时的界面状态。 */
  const mountView = () =>
    mount(ProcessManagerView, {
      global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
    })

  it('切换到网络再返回时保留进程表的双向滚动位置', async () => {
    const wrapper = mountView()
    await flushPromises()
    const viewport = wrapper.get('[data-slot="process-scroll"]').element
    viewport.scrollTop = 880
    viewport.scrollLeft = 120
    await wrapper.get('[data-slot="network-tab"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-slot="process-tab"]').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-slot="process-scroll"]').element).toMatchObject({
      scrollTop: 880,
      scrollLeft: 120,
    })
    wrapper.unmount()
  })

  it('状态计数归零后保留筛选和对应的空状态', async () => {
    const wrapper = mountView()
    await flushPromises()
    api.listProcesses.mockResolvedValue(
      response({ ...page, entries: [], counts: {}, total: 0, availableTotal: 0 }),
    )
    const select = wrapper.getComponent(VeySelect)
    select.vm.$emit('update:modelValue', 'running')
    await flushPromises()
    expect(select.props('modelValue')).toBe('running')
    expect(select.props('options')).toContainEqual({ label: '运行', value: 'running' })
    expect(wrapper.get('[data-slot="process-state"]').text()).toContain(
      zh.app.processManager.process.filteredEmpty,
    )
    wrapper.unmount()
  })

  it.each(['process', 'network'])('%s 首次失败只弹通知，重试后恢复', async (tab) => {
    const load = tab === 'process' ? api.listProcesses : api.listNetworkConnections
    load.mockRejectedValueOnce(new Error('采样失败'))
    const wrapper = mountView()
    if (tab === 'network') await wrapper.get('[data-slot="network-tab"]').trigger('click')
    await flushPromises()
    expect(notifications.error).toHaveBeenCalledWith('采样失败')
    expect(wrapper.text()).not.toContain('采样失败')
    const retry = wrapper.get('[data-ui="' + tab + '-retry"]')
    expect(wrapper.get('[data-slot="' + tab + '-state"]').text()).toBe(zh.common.retry)
    await retry.trigger('click')
    await flushPromises()
    expect(load).toHaveBeenCalledTimes(2)
    expect(wrapper.find('[data-ui="' + tab + '-retry"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('轮询失败保留旧行，连续故障仅通知一次，恢复后重新通知', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const wrapper = mountView()
    await flushPromises()
    api.listProcesses.mockRejectedValue(new Error('采样失败'))
    await vi.advanceTimersByTimeAsync(6000)
    expect(notifications.error).toHaveBeenCalledTimes(1)
    expect(wrapper.get('[data-slot="process-row"]').text()).toContain('worker')
    expect(wrapper.text()).not.toContain('采样失败')
    api.listProcesses.mockResolvedValueOnce(response(page))
    await vi.advanceTimersByTimeAsync(6000)
    expect(notifications.error).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })

  it('进程表格虚拟渲染、触底加载且筛选后回到顶部', async () => {
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(400)
    const entries = Array.from({ length: 100 }, (_, index) => ({
      ...page.entries[0]!,
      processId: `process-${index}`,
      pid: index,
      name: `worker-${index}`,
    }))
    api.listProcesses.mockResolvedValueOnce(response({ ...page, entries, total: 101 }))
    api.listProcesses.mockResolvedValueOnce(
      response({
        ...page,
        page: 2,
        total: 101,
        entries: [{ ...page.entries[0]!, processId: 'last', name: 'last-worker' }],
      }),
    )
    const wrapper = mount(ProcessManagerView, {
      global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
    })
    await flushPromises()
    expect(wrapper.find('[data-slot="process-pagination"]').exists()).toBe(false)
    expect(wrapper.findAll('[data-slot="process-row"]').length).toBeLessThan(30)
    expect(wrapper.find('[data-process-id="process-99"]').exists()).toBe(false)
    const viewport = wrapper.get('[data-slot="process-scroll"]')
    viewport.element.scrollTop = 4000
    await viewport.trigger('scroll')
    await flushPromises()
    expect(api.listProcesses.mock.calls.at(-1)?.[0]).toMatchObject({ page: 2 })
    expect(wrapper.text()).toContain('last-worker')
    expect(wrapper.findAll('[data-slot="process-row"]').length).toBeLessThan(30)
    await wrapper.get('[data-ui="process-table"] button.sortable-header').trigger('click')
    await flushPromises()
    expect(viewport.element.scrollTop).toBe(0)
    expect(api.listProcesses.mock.calls.at(-1)?.[0]).toMatchObject({ page: 1, sortOrder: 'desc' })
    wrapper.unmount()
  })

  it('固定使用窗口节点且强制结束必须完成两次确认', async () => {
    const wrapper = mount(ProcessManagerView, {
      props: { payload: { nodeId: 'node-a' } },
      global: {
        plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      },
    })
    await flushPromises()
    expect(api.forNode).toHaveBeenCalledWith('node-a')
    expect(wrapper.get('[data-page="process-manager"]').exists()).toBe(true)

    expect(wrapper.findAll('button').some((button) => button.text() === '退出')).toBe(true)
    const killButton = wrapper.findAll('button').find((button) => button.text() === '结束')
    expect(killButton).toBeDefined()
    await killButton!.trigger('click')
    await flushPromises()

    expect(confirmation.showConfirmation).toHaveBeenCalledTimes(2)
    expect(killButton!.attributes('aria-label')).toContain('worker')
    for (const [message] of confirmation.showConfirmation.mock.calls) {
      expect(message).toContain('worker')
      expect(message).toContain('PID 42')
    }
    expect(api.createForceKillConfirmation).toHaveBeenCalledWith(processId)
    expect(api.forceKill).toHaveBeenCalledWith(
      processId,
      expect.objectContaining({ confirmationToken: 'confirm-token' }),
    )
    expect(notifications.success).toHaveBeenCalled()
    wrapper.unmount()
  })

  it('状态筛选只提供当前采样中真实存在的状态', async () => {
    api.listProcesses.mockResolvedValue(
      response({
        ...page,
        entries: [{ ...page.entries[0], state: 'sleeping' }],
        counts: { sleeping: 1 },
      }),
    )
    const wrapper = mount(ProcessManagerView, {
      props: { payload: { nodeId: 'node-a' } },
      global: {
        plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      },
    })
    await flushPromises()

    const statusSelect = wrapper
      .findAllComponents(VeySelect)
      .find((select) => select.props('name') === 'processStatus')
    expect(statusSelect?.props('options')).toEqual([
      { label: '全部状态', value: 'ALL' },
      { label: '睡眠', value: 'sleeping' },
    ])
    wrapper.unmount()
  })

  it('网络状态使用大写下划线格式展示且保留原始筛选值', async () => {
    api.listNetworkConnections.mockResolvedValue(
      response({
        entries: [
          {
            connectionId: 'tcp:1',
            protocol: 'tcp',
            localEndpoint: { address: '127.0.0.1', port: 8080 },
            remoteEndpoint: { address: '127.0.0.1', port: 8081 },
            state: 'synSent',
            owners: [],
          },
        ],
        page: 1,
        pageSize: 100,
        availableTotal: 1,
        total: 1,
        byState: { synSent: 1 },
        byProtocol: { tcp: 1 },
        sampledAt: '2026-07-16T00:00:00.000Z',
        coverage: {
          status: 'complete',
          scannedCount: 1,
          succeededCount: 1,
          failedCount: 0,
          warnings: [],
        },
      }),
    )
    const wrapper = mount(ProcessManagerView, {
      props: { payload: { nodeId: 'node-a' } },
      global: {
        plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      },
    })
    await wrapper.get('[data-slot="network-tab"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('SYN_SENT')
    const stateSelect = wrapper
      .findAllComponents(VeySelect)
      .find((select) => select.props('name') === 'networkState')
    expect(stateSelect?.props('options')).toEqual([
      { label: 'ALL', value: 'ALL' },
      { label: 'SYN_SENT', value: 'synSent' },
    ])
    wrapper.unmount()
  })

  it('网络连接完整但进程归属不完整时显示独立提示', async () => {
    api.listNetworkConnections.mockResolvedValue(
      response({
        entries: [],
        page: 1,
        pageSize: 100,
        availableTotal: 0,
        total: 0,
        byState: {},
        byProtocol: {},
        sampledAt: '2026-07-16T00:00:00.000Z',
        coverage: {
          status: 'complete',
          scannedCount: 1,
          succeededCount: 1,
          failedCount: 0,
          ownerCoveragePercent: 75,
          warnings: ['some network connections could not be attributed to a process'],
        },
      }),
    )
    const wrapper = mount(ProcessManagerView, {
      props: { payload: { nodeId: 'node-a' } },
      global: {
        plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      },
    })

    await wrapper.get('[data-slot="network-tab"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-ui="network-owner-partial-warning"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="network-partial-warning"]').exists()).toBe(false)
    expect(wrapper.text()).toContain('进程归属覆盖率为 75%')
    wrapper.unmount()
  })

  it('网络来源不完整时优先显示连接采集告警', async () => {
    api.listNetworkConnections.mockResolvedValue(
      response({
        entries: [],
        page: 1,
        pageSize: 100,
        availableTotal: 0,
        total: 0,
        byState: {},
        byProtocol: {},
        sampledAt: '2026-07-16T00:00:00.000Z',
        coverage: {
          status: 'partial',
          scannedCount: 1,
          succeededCount: 0,
          failedCount: 1,
          ownerCoveragePercent: 50,
          warnings: ['tcp connection source was unavailable'],
        },
      }),
    )
    const wrapper = mount(ProcessManagerView, {
      props: { payload: { nodeId: 'node-a' } },
      global: {
        plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      },
    })

    await wrapper.get('[data-slot="network-tab"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-ui="network-partial-warning"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="network-owner-partial-warning"]').exists()).toBe(false)
    expect(wrapper.text()).toContain('部分网络连接来源暂不可用')
    wrapper.unmount()
  })
  it('已打开窗口响应监控的 CPU、内存和网络导航，拒绝其他节点载荷', async () => {
    const wrapper = mount(ProcessManagerView, {
      props: { payload: { nodeId: 'node-a', monitorTarget: 'cpu' } },
      global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
    })
    await flushPromises()
    expect(api.listProcesses.mock.calls.at(-1)?.[0]).toMatchObject({
      sortBy: 'cpuPercent',
      sortOrder: 'desc',
    })
    await wrapper.setProps({ payload: { nodeId: 'node-a', monitorTarget: 'memory' } })
    await flushPromises()
    expect(api.listProcesses.mock.calls.at(-1)?.[0]).toMatchObject({
      sortBy: 'memoryPercent',
      sortOrder: 'desc',
    })
    await wrapper.setProps({ payload: { nodeId: 'node-b', monitorTarget: 'network' } })
    expect(api.listNetworkConnections).not.toHaveBeenCalled()
    await wrapper.setProps({ payload: { nodeId: 'node-a', monitorTarget: 'network' } })
    await flushPromises()
    expect(api.listNetworkConnections).toHaveBeenCalled()
    wrapper.unmount()
  })
})
