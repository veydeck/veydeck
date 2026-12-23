import { defineComponent } from 'vue'
import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { FirewallRuleListPage } from '@/api/generated'
import { useFirewallRules } from '@/composables/useFirewallRules'
import { useNodeStore } from '@/stores/node'

const api = vi.hoisted(() => ({
  forNode: vi.fn(),
  listRules: vi.fn(),
  fetchRuleDetail: vi.fn(),
}))

vi.mock('@/api/modules/firewall', () => ({ firewallApi: { forNode: api.forNode } }))

const response = <T>(data: T) => ({ success: true, code: 200, message: '', data })
const page = (nodeId: string, action: 'accept' | 'drop' = 'accept'): FirewallRuleListPage => ({
  node: { nodeId, nodeName: nodeId },
  snapshotId: '00000000-0000-4000-8000-000000000001',
  collectedAt: '2026-07-17T00:00:00.000Z',
  collection: { status: 'complete', coveragePercent: 100, sources: [], warnings: [] },
  entries: [
    {
      ruleId: 'a'.repeat(64),
      kind: 'rule',
      engine: 'nftables',
      family: 'inet',
      table: 'filter',
      chain: 'input',
      position: 1,
      action,
      protocol: 'tcp',
      sourceAddress: '10.0.0.0/8',
      sourcePorts: [],
      destinationPorts: ['22'],
      capabilities: { canViewDetail: true },
    },
  ],
  page: 1,
  pageSize: 100,
  availableTotal: 1,
  total: 1,
  capabilities: { canViewDetail: true },
})

const deferred = <T>() => {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise
  })
  return { promise, resolve }
}

const Harness = defineComponent({
  setup() {
    return useFirewallRules(useNodeStore().currentNodeId || 'local')
  },
  template: '<div />',
})

const mountHarness = () => {
  const pinia = createPinia()
  const i18n = createI18n({
    legacy: false,
    locale: 'zh',
    messages: {
      zh: {
        api: { errors: { FIREWALL_UNAVAILABLE: '当前无法读取节点防火墙规则。' } },
        app: {
          nodes: { master: '本机', targetNodeMissing: '节点不存在' },
          firewallManager: { messages: { loadFailed: '加载失败' } },
        },
      },
      en: {
        api: {
          errors: { FIREWALL_UNAVAILABLE: 'Firewall rules are currently unavailable.' },
        },
        app: {
          nodes: { master: 'Local', targetNodeMissing: 'Node missing' },
          firewallManager: { messages: { loadFailed: 'Load failed' } },
        },
      },
    },
  })
  const wrapper = mount(Harness, { global: { plugins: [pinia, i18n] } })
  return { wrapper, nodeStore: useNodeStore(pinia), i18n }
}

describe('useFirewallRules', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    localStorage.clear()
    api.forNode.mockReturnValue({
      listRules: api.listRules,
      fetchRuleDetail: api.fetchRuleDetail,
    })
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('全局节点变化不改变窗口绑定的列表和详情客户端', async () => {
    api.listRules.mockResolvedValue(response(page('local')))
    const { wrapper, nodeStore } = mountHarness()
    await flushPromises()
    nodeStore.currentNodeId = 'node-2'
    await flushPromises()
    expect(api.listRules).toHaveBeenCalledTimes(1)
    await wrapper.vm.refresh()
    const rule = wrapper.vm.rules[0]!
    api.fetchRuleDetail.mockResolvedValueOnce(response({ summary: rule }))
    await wrapper.vm.loadDetail(rule)
    expect(api.forNode).toHaveBeenCalledTimes(1)
    expect(api.forNode).toHaveBeenCalledWith('local')
    expect(wrapper.vm.detail?.summary.ruleId).toBe(rule.ruleId)
    wrapper.unmount()
  })

  it('翻页失败保留原页，刷新沿用当前页和表格实例', async () => {
    const second = { ...page('local'), page: 2, total: 300, availableTotal: 300 }
    api.listRules
      .mockResolvedValueOnce(response(second))
      .mockRejectedValueOnce(new Error('失败'))
      .mockResolvedValueOnce(response(second))
    const { wrapper } = mountHarness()
    await flushPromises()
    const revision = wrapper.vm.tableRevision
    wrapper.vm.goToPage(3)
    await flushPromises()
    expect(wrapper.vm.currentPage).toBe(2)
    expect(wrapper.vm.phase).toBe('stale')
    await wrapper.vm.refresh()
    expect(api.listRules.mock.calls.at(-1)?.[0]).toMatchObject({ page: 2, snapshotId: undefined })
    expect(wrapper.vm.tableRevision).toBe(revision)
    wrapper.unmount()
  })

  it('规则减少时使用新快照重新读取最后一页', async () => {
    const initial = { ...page('local'), page: 3, total: 240, availableTotal: 240 }
    const smaller = { ...initial, total: 120, availableTotal: 120, snapshotId: 'new' }
    api.listRules
      .mockResolvedValueOnce(response(initial))
      .mockResolvedValueOnce(response({ ...smaller, entries: [] }))
      .mockResolvedValueOnce(response({ ...smaller, page: 2 }))
    const { wrapper } = mountHarness()
    await flushPromises()
    await wrapper.vm.refresh()
    expect(api.listRules.mock.calls.at(-1)?.[0]).toMatchObject({ page: 2, snapshotId: 'new' })
    expect(wrapper.vm.currentPage).toBe(2)
    expect(wrapper.vm.rules).toHaveLength(1)
    wrapper.unmount()
  })

  it('搜索防抖期间刷新只请求一次，旧响应不能覆盖新快照', async () => {
    const pending = deferred<ReturnType<typeof response<FirewallRuleListPage>>>()
    api.listRules
      .mockResolvedValueOnce(response(page('local')))
      .mockImplementationOnce(() => pending.promise)
      .mockResolvedValueOnce(response(page('local', 'drop')))
    const { wrapper } = mountHarness()
    await flushPromises()
    wrapper.vm.goToPage(2)
    wrapper.vm.keyword = 'ssh'
    await wrapper.vm.refresh()
    pending.resolve(response(page('local')))
    await vi.advanceTimersByTimeAsync(500)
    expect(api.listRules).toHaveBeenCalledTimes(3)
    expect(api.listRules.mock.calls.at(-1)?.[0]).toMatchObject({
      query: 'ssh',
      page: 1,
      snapshotId: undefined,
    })
    expect(wrapper.vm.rules[0]?.action).toBe('drop')
    wrapper.unmount()
  })

  it('筛选变化立即关闭详情，忽略迟到的详情响应', async () => {
    api.listRules.mockResolvedValueOnce(response(page('local')))
    const { wrapper } = mountHarness()
    await flushPromises()
    const rule = wrapper.vm.rules[0]!
    api.fetchRuleDetail.mockResolvedValueOnce(response({ summary: rule }))
    const request = wrapper.vm.loadDetail(rule)
    wrapper.vm.keyword = 'other'
    await request
    expect(wrapper.vm.selectedRule).toBeNull()
    expect(wrapper.vm.detail).toBeNull()
    expect(wrapper.vm.detailLoading).toBe(false)
    wrapper.unmount()
  })

  it('同节点刷新失败保留旧规则并进入 stale', async () => {
    api.listRules.mockResolvedValueOnce(response(page('local'))).mockResolvedValueOnce({
      success: false,
      code: 503,
      message: 'temporary failure',
      errorCode: 'FIREWALL_UNAVAILABLE',
      data: null,
    })
    const { wrapper, i18n } = mountHarness()
    await flushPromises()
    await wrapper.vm.refresh()

    expect(wrapper.vm.page?.entries).toHaveLength(1)
    expect(wrapper.vm.phase).toBe('stale')
    expect(wrapper.vm.warning).toBe('当前无法读取节点防火墙规则。')

    i18n.global.locale.value = 'en'
    await flushPromises()
    expect(wrapper.vm.warning).toBe('Firewall rules are currently unavailable.')
    wrapper.unmount()
  })

  it('快照过期时自动去掉 snapshotId 重建一次', async () => {
    api.listRules
      .mockResolvedValueOnce(response(page('local')))
      .mockResolvedValueOnce({
        success: false,
        code: 410,
        message: 'expired',
        errorCode: 'FIREWALL_SNAPSHOT_EXPIRED',
        data: null,
      })
      .mockResolvedValueOnce(response(page('local', 'drop')))
    const { wrapper } = mountHarness()
    await flushPromises()

    wrapper.vm.goToPage(2)
    await flushPromises()
    expect(api.listRules).toHaveBeenNthCalledWith(
      2,
      expect.objectContaining({ snapshotId: expect.any(String), page: 2 }),
      expect.any(AbortSignal),
    )
    expect(api.listRules).toHaveBeenNthCalledWith(
      3,
      expect.objectContaining({ snapshotId: undefined, page: 2 }),
      expect.any(AbortSignal),
    )
    expect(wrapper.vm.page?.entries[0]?.action).toBe('drop')
    wrapper.unmount()
  })

  it('详情快照失效后重新采集列表，不重复请求失效的规则', async () => {
    api.listRules.mockResolvedValue(response(page('local')))
    api.fetchRuleDetail.mockResolvedValueOnce({
      success: false,
      errorCode: 'FIREWALL_SNAPSHOT_EXPIRED',
      message: 'expired',
    })
    const { wrapper } = mountHarness()
    await flushPromises()
    await wrapper.vm.loadDetail(wrapper.vm.rules[0]!)
    expect(wrapper.vm.detailNeedsRefresh).toBe(true)
    await wrapper.vm.retryDetail()
    expect(wrapper.vm.selectedRule).toBeNull()
    expect(api.fetchRuleDetail).toHaveBeenCalledTimes(1)
    expect(api.listRules.mock.calls.at(-1)?.[0].snapshotId).toBeUndefined()
    wrapper.unmount()
  })

  it('筛选失败保留已应用条件和用户输入，重试成功后再切换', async () => {
    api.listRules
      .mockResolvedValueOnce(response(page('local')))
      .mockRejectedValueOnce(new Error('失败'))
      .mockResolvedValueOnce(response(page('local')))
    const { wrapper } = mountHarness()
    await flushPromises()
    wrapper.vm.keyword = 'input'
    await vi.advanceTimersByTimeAsync(250)
    expect(wrapper.vm.keyword).toBe('input')
    expect(wrapper.vm.hasAppliedFilters).toBe(false)
    expect(wrapper.vm.filtersPending).toBe(true)
    await wrapper.vm.refresh()
    expect(wrapper.vm.hasAppliedFilters).toBe(true)
    expect(wrapper.vm.filtersPending).toBe(false)
    wrapper.unmount()
  })

  it('重复手动刷新只提交一个新快照请求', async () => {
    api.listRules.mockResolvedValueOnce(response(page('local')))
    const refreshRequest = deferred<ReturnType<typeof response<FirewallRuleListPage>>>()
    api.listRules.mockImplementationOnce(() => refreshRequest.promise)
    const { wrapper } = mountHarness()
    await flushPromises()

    void wrapper.vm.refresh()
    void wrapper.vm.refresh()
    expect(api.listRules).toHaveBeenCalledTimes(2)
    refreshRequest.resolve(response(page('local', 'drop')))
    await flushPromises()
    expect(wrapper.vm.manualRefreshing).toBe(false)
    wrapper.unmount()
  })
})
