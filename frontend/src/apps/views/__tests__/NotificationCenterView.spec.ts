import { useToastStore } from '@/stores/toast'
import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import { notificationsApi } from '@/api/modules/notifications'
import { useNotificationCenterStore } from '@/stores/notification-center'
import type { NotificationDetail, NotificationSummary, NotificationPage } from '@/api/generated'
import NotificationCenterView from '@/apps/views/NotificationCenterView.vue'
import en from '@/locales/en'
import zh from '@/locales/zh'

const openWindowWithPayloadMock = vi.hoisted(() => vi.fn())

vi.mock('@/api/modules/notifications', () => ({
  notificationsApi: {
    query: vi.fn(),
    unreadSummary: vi.fn(),
    detail: vi.fn(),
    updateReadState: vi.fn(),
    readAll: vi.fn(),
    updateArchiveState: vi.fn(),
    updateBatchArchiveState: vi.fn(),
  },
}))

vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({
    openWindowWithPayload: openWindowWithPayloadMock,
  }),
}))

const response = (
  notificationId: string,
): { success: boolean; code: number; message: string; data: NotificationPage } => ({
  success: true,
  code: 200,
  message: '',
  data: {
    nextCursor: null,
    items: [
      {
        notificationId,
        createdAt: '2026-07-18T00:00:00Z',
        code: 'scriptRunFinished' as const,
        category: 'task' as const,
        attentionLevel: 'info' as const,
        outcome: 'success' as const,
        source: { module: 'scripts' as const, nodeName: 'Node A' },
        subject: { kind: 'script', id: 'script-1', displayName: notificationId },
        operationEventId: `event-${notificationId}`,
        parameters: {},
        capabilities: {
          canViewDetails: true,
          canMarkRead: true,
          canMarkUnread: false,
          canArchive: true,
          canRestore: false,
          canOpenTarget: false,
        },
      },
    ],
  },
})

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

function mountView() {
  return mount(NotificationCenterView, {
    global: {
      plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
    },
  })
}

describe('NotificationCenterView', () => {
  it('时间选择器使用组件库文案并随应用语言切换', async () => {
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValue(response('localized'))
    const wrapper = mountView()
    await flushPromises()
    const toggle = wrapper.findAll('button').find((button) => button.text() === '更多筛选')!
    await toggle.trigger('click')
    expect(wrapper.get('[data-slot="created-time-range"] .range-trigger').text()).toBe(
      '请选择时间范围',
    )
    wrapper.vm.$i18n.locale = 'en'
    await flushPromises()
    expect(wrapper.get('[data-slot="created-time-range"] .range-trigger').text()).toBe(
      'Select a date and time range',
    )
    wrapper.unmount()
  })

  it('只允许最新列表请求更新状态并提供稳定控件标识', async () => {
    const first = deferred<ReturnType<typeof response>>()
    const second = deferred<ReturnType<typeof response>>()
    vi.mocked(notificationsApi.query)
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise)
    const wrapper = mountView()
    const latest = (
      wrapper.vm as unknown as { loadNotifications: () => Promise<void> }
    ).loadNotifications()
    second.resolve(response('latest'))
    await latest
    first.resolve(response('stale'))
    await flushPromises()
    expect(wrapper.text()).toContain('latest')
    expect(wrapper.text()).not.toContain('stale')
    expect(wrapper.attributes('data-page')).toBe('notification-center')
    expect(wrapper.find('#notification-keyword').attributes('name')).toBe('notificationKeyword')
    expect(vi.mocked(notificationsApi.query).mock.calls[0]?.[1]?.aborted).toBe(true)
    wrapper.unmount()
  })

  it('刷新失败时保留已加载通知并展示非阻塞警告', async () => {
    vi.mocked(notificationsApi.query)
      .mockReset()
      .mockResolvedValueOnce(response('kept'))
      .mockResolvedValueOnce({ success: false, code: 500, message: 'refresh failed' })
    const wrapper = mountView()
    await flushPromises()
    await (wrapper.vm as unknown as { loadNotifications: () => Promise<void> }).loadNotifications()
    await flushPromises()
    expect(wrapper.text()).toContain('kept')
    expect(wrapper.find('[data-slot="refresh-warning"]').exists()).toBe(false)
    expect(useToastStore().activeNotifications.at(-1)?.message).toBe('refresh failed')
    wrapper.unmount()
  })

  it('使用表格已加载通知全选并通过选择栏清除选择', async () => {
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValue(response('selectable'))
    const wrapper = mountView()
    await flushPromises()
    expect(wrapper.text()).toContain('关注级别')
    expect(wrapper.text()).toContain('提示')
    expect(wrapper.text()).toContain('结果')
    expect(wrapper.text()).toContain('成功')
    expect(wrapper.text()).toContain('目标')
    expect(wrapper.get('[data-ui="notification-table"]').text()).toContain('selectable')
    expect(wrapper.get('[data-ui="notification-table"]').text()).not.toContain('Node A')

    await wrapper.get('[data-ui="table-select-all"] input').setValue(true)
    await flushPromises()
    expect(wrapper.get('[data-ui="selection-bar"] .vl-selection-count').text()).toBe('1')
    expect(wrapper.get('[data-ui="table-row-selection"] input').element.checked).toBe(true)
    expect(wrapper.findAll('tbody .vl-table-row.is-selected')).toHaveLength(1)

    await wrapper.get('[data-ui="clear-selection"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-ui="selection-bar"]').exists()).toBe(false)
    expect(wrapper.get('[data-ui="table-row-selection"] input').element.checked).toBe(false)
    expect(wrapper.findAll('tbody .vl-table-row.is-selected')).toHaveLength(0)
    wrapper.unmount()
  })

  it('滚动接近底部时追加通知并沿用已应用条件，保留选择', async () => {
    const first = response('first')
    first.data.nextCursor = 'cursor-1'
    vi.mocked(notificationsApi.query)
      .mockReset()
      .mockResolvedValueOnce(first)
      .mockResolvedValueOnce(response('second'))
    const wrapper = mountView()
    await flushPromises()
    await wrapper.get('[data-ui="table-select-all"] input').setValue(true)
    await wrapper.get('#notification-keyword').setValue('unsubmitted')
    const viewport = wrapper.get('.vl-table-wrapper')
    Object.defineProperties(viewport.element, {
      clientHeight: { value: 300, configurable: true },
      scrollHeight: { value: 600, configurable: true },
      scrollTop: { value: 250, configurable: true },
    })
    await viewport.trigger('scroll')
    await flushPromises()
    expect(vi.mocked(notificationsApi.query).mock.calls[1]?.[0]).toMatchObject({
      cursor: 'cursor-1',
    })
    expect(vi.mocked(notificationsApi.query).mock.calls[1]?.[0].keyword).toBeUndefined()
    expect(wrapper.text()).toContain('first')
    expect(wrapper.text()).toContain('second')
    expect(wrapper.get('[data-ui="selection-bar"] .vl-selection-count').text()).toBe('1')
    expect(wrapper.find('[data-slot="load-more"]').exists()).toBe(false)
    expect(wrapper.find('[data-slot="pagination"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('追加失败保留列表与游标，重试后搜索从头加载', async () => {
    const first = response('first')
    first.data.nextCursor = 'cursor-1'
    vi.mocked(notificationsApi.query)
      .mockReset()
      .mockResolvedValueOnce(first)
      .mockRejectedValueOnce(new Error('network'))
      .mockResolvedValueOnce(response('second'))
      .mockResolvedValueOnce(response('filtered'))
    const wrapper = mountView()
    await flushPromises()
    void (wrapper.vm as unknown as { loadMore: () => void }).loadMore()
    await flushPromises()
    expect(wrapper.text()).toContain('first')
    await wrapper.get('[data-ui="retry-load-more"]').trigger('click')
    await flushPromises()
    expect(vi.mocked(notificationsApi.query).mock.calls[2]?.[0].cursor).toBe('cursor-1')
    await wrapper.get('#notification-keyword').setValue('filter')
    await wrapper.get('[data-ui="search-notifications"]').trigger('click')
    await flushPromises()
    expect(vi.mocked(notificationsApi.query).mock.calls[3]?.[0]).toMatchObject({
      keyword: 'filter',
    })
    expect(vi.mocked(notificationsApi.query).mock.calls[3]?.[0].cursor).toBeUndefined()
    expect(wrapper.text()).not.toContain('second')
    expect(wrapper.text()).toContain('filtered')
    wrapper.unmount()
  })

  it('新搜索取消正在追加的请求并忽略旧批次结果', async () => {
    const first = response('first')
    first.data.nextCursor = 'cursor-1'
    const pending = deferred<ReturnType<typeof response>>()
    vi.mocked(notificationsApi.query)
      .mockReset()
      .mockResolvedValueOnce(first)
      .mockReturnValueOnce(pending.promise)
      .mockResolvedValueOnce(response('filtered'))
    const wrapper = mountView()
    await flushPromises()
    void (wrapper.vm as unknown as { loadMore: () => void }).loadMore()
    await wrapper.get('#notification-keyword').setValue('new-filter')
    await wrapper.get('[data-ui="search-notifications"]').trigger('click')
    await flushPromises()
    expect(vi.mocked(notificationsApi.query).mock.calls[1]?.[1]?.aborted).toBe(true)
    pending.resolve(response('stale-batch'))
    await flushPromises()
    expect(wrapper.text()).toContain('filtered')
    expect(wrapper.text()).not.toContain('stale-batch')
    wrapper.unmount()
  })

  it('通知变化仅提示刷新，点击后重新加载已应用条件', async () => {
    vi.mocked(notificationsApi.query)
      .mockReset()
      .mockResolvedValueOnce(response('first'))
      .mockResolvedValueOnce(response('updated'))
    const wrapper = mountView()
    await flushPromises()
    const store = useNotificationCenterStore()
    store.version = 'version-1'
    await flushPromises()
    store.version = 'version-2'
    await flushPromises()
    expect(vi.mocked(notificationsApi.query)).toHaveBeenCalledTimes(1)
    expect(wrapper.text()).toContain('first')
    await wrapper.get('[data-ui="notification-updates"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('updated')
    expect(wrapper.find('[data-ui="notification-updates"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('无业务结果时在列表和详情中显示占位符', async () => {
    const notification = {
      notificationId: 'node-offline',
      createdAt: '2026-08-09T08:31:58Z',
      code: 'nodeOffline',
      category: 'system',
      attentionLevel: 'warning',
      outcome: null,
      source: { module: 'nodes' },
      subject: { kind: 'node', id: 'node-1', displayName: 'Node 1' },
      operationEventId: 'event-node-offline',
      parameters: { reason: 'leaseExpired' },
      readAt: '2026-08-09T08:32:00Z',
      capabilities: {
        canViewDetails: true,
        canMarkRead: false,
        canMarkUnread: true,
        canArchive: true,
        canRestore: false,
        canOpenTarget: false,
      },
    } as unknown as NotificationSummary
    vi.mocked(notificationsApi.query)
      .mockReset()
      .mockResolvedValue({
        success: true,
        code: 200,
        message: '',
        data: { nextCursor: null, items: [notification] },
      })
    vi.mocked(notificationsApi.detail).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: {
        ...notification,
        outcome: undefined,
        traceId: 'trace-node-offline',
      } as NotificationDetail,
    })
    const wrapper = mountView()
    await flushPromises()

    expect(wrapper.get('[data-slot="outcome-empty"]').text()).toBe('—')
    expect(wrapper.get('[data-ui="notification-table"]').text()).not.toContain('成功')

    await (
      wrapper.vm as unknown as {
        openDetail: (item: NotificationSummary) => Promise<void>
      }
    ).openDetail(notification)
    const detailItems = (
      wrapper.vm as unknown as {
        detailItems: Array<{ label: string; value: string }>
      }
    ).detailItems

    expect(detailItems.find((item) => item.label === '结果')).toMatchObject({ value: '—' })
    wrapper.unmount()
  })

  it('通知详情重试成功后从抽屉顶部开始展示，不保留加载占位', async () => {
    const page = response('retry-detail')
    const item = page.data.items[0]!
    const pending = deferred<Awaited<ReturnType<typeof notificationsApi.detail>>>()
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValue(page)
    vi.mocked(notificationsApi.detail)
      .mockReset()
      .mockRejectedValueOnce(new Error('network'))
      .mockReturnValueOnce(pending.promise)
    const wrapper = mountView()
    await flushPromises()
    await wrapper.get('.content-button').trigger('click')
    await flushPromises()
    const drawer = document.querySelector('[data-ui="notification-detail-drawer"]')!
    const retry = drawer.querySelector<HTMLButtonElement>('[data-ui="retry-detail"]')!
    expect(drawer.querySelector('[data-slot="detail-loading"]')).toBeNull()
    retry.click()
    await flushPromises()
    expect(drawer.querySelector('[data-slot="detail-loading"]')).not.toBeNull()
    expect(drawer.contains(retry)).toBe(false)
    pending.resolve({
      success: true,
      code: 200,
      message: '',
      data: { ...item, traceId: 'trace-detail', readAt: item.createdAt },
    })
    await flushPromises()
    const detail = drawer.querySelector('[data-slot="notification-detail"]')!
    expect(detail.previousElementSibling).toBeNull()
    expect(drawer.querySelector('[data-slot="detail-loading"]')).toBeNull()
    wrapper.unmount()
  })

  it('通知详情中的任务 ID 和错误码各占抽屉整行', async () => {
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValue(response('with-task'))
    vi.mocked(notificationsApi.detail).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: {
        notificationId: 'with-task',
        createdAt: '2026-07-18T00:00:00Z',
        code: 'scriptRunFinished',
        category: 'task',
        attentionLevel: 'info',
        outcome: 'success',
        source: { module: 'scripts', nodeName: 'Node A' },
        subject: { kind: 'script', id: 'script-1', displayName: 'Script 1' },
        taskId: '019fa1b7-cab3-7083-9aea-581e8c05d6c4',
        operationEventId: '019fa1b7-d3ae-71a0-88f0-32e79c2e6044',
        parameters: {},
        readAt: '2026-07-18T00:01:00Z',
        action: null,
        capabilities: {
          canViewDetails: true,
          canMarkRead: false,
          canMarkUnread: true,
          canArchive: true,
          canRestore: false,
          canOpenTarget: false,
        },
        errorCode: 'SUITE_RETAINED_DATA_REQUIRES_ADOPTION',
        errorSummary: null,
        traceId: '019fa1b7-cab4-7910-8f64-7150af7c5dc6',
      },
    })
    const wrapper = mountView()
    await flushPromises()
    const item = response('with-task').data.items[0]

    await (
      wrapper.vm as unknown as {
        openDetail: (notification: typeof item) => Promise<void>
      }
    ).openDetail(item)

    const detailItems = (
      wrapper.vm as unknown as {
        detailItems: Array<{ label: string; value: string; span?: number }>
      }
    ).detailItems
    expect(detailItems.find((detailItem) => detailItem.label === '错误码')).toMatchObject({
      value: 'SUITE_RETAINED_DATA_REQUIRES_ADOPTION',
      span: 2,
    })
    expect(detailItems.find((detailItem) => detailItem.label === '任务 ID')).toMatchObject({
      value: '019fa1b7-cab3-7083-9aea-581e8c05d6c4',
      span: 2,
    })
    wrapper.unmount()
  })

  it('刷新失败保留原选择与更新提示，列表变化不依赖未读数变化', async () => {
    vi.mocked(notificationsApi.query)
      .mockReset()
      .mockResolvedValueOnce(response('kept'))
      .mockRejectedValueOnce(new Error('offline'))
    const wrapper = mountView()
    await flushPromises()
    await wrapper.get('[data-ui="table-select-all"] input').setValue(true)
    useNotificationCenterStore().changeRevision++
    await flushPromises()
    await wrapper.get('[data-ui="notification-updates"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('kept')
    expect(wrapper.findAll('tbody .is-selected')).toHaveLength(1)
    expect(wrapper.find('[data-ui="notification-updates"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('批量归档固定提交对象，每批最多一百条，失败项保持选中', async () => {
    const first = response('1')
    first.data.items = Array.from({ length: 101 }, (_, i) => response(String(i + 1)).data.items[0]!)
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValueOnce(first)
    const pending = deferred<{ success: boolean; code: number; message: string }>()
    const batch = vi
      .mocked(notificationsApi.updateBatchArchiveState)
      .mockReset()
      .mockReturnValueOnce(pending.promise)
      .mockRejectedValueOnce(new Error('offline'))
    vi.mocked(notificationsApi.unreadSummary).mockResolvedValueOnce({
      success: true,
      code: 200,
      message: '',
      data: { unreadCount: 1, version: 'v1' },
    })
    const wrapper = mountView()
    await flushPromises()
    await wrapper.get('[data-ui="table-select-all"] input').setValue(true)
    await wrapper.get('[data-ui="batch-archive"]').trigger('click')
    expect(wrapper.get('[data-ui="clear-selection"]').attributes('disabled')).toBeDefined()
    expect(batch.mock.calls[0]?.[0].notificationIds).toHaveLength(100)
    pending.resolve({ success: true, code: 200, message: '' })
    await flushPromises()
    expect(batch.mock.calls[1]?.[0]).toEqual({ notificationIds: ['101'], archived: true })
    expect(wrapper.findAll('tbody tr')).toHaveLength(1)
    expect(wrapper.get('tbody .is-selected').text()).toContain('101')
    wrapper.unmount()
  })

  it('全部已读需要明确确认范围，归档视图不可提交', async () => {
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValue(response('row'))
    const readAll = vi.mocked(notificationsApi.readAll).mockReset()
    const wrapper = mountView()
    await flushPromises()
    useNotificationCenterStore().unreadCount = 83
    await flushPromises()
    await wrapper.get('[data-ui="mark-all-read"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('83')
    await wrapper.get('[data-ui="application-confirmation-cancel"]').trigger('click')
    await flushPromises()
    const vm = wrapper.vm as unknown as { changeScope: (scope: string) => void }
    vm.changeScope('archived')
    await flushPromises()
    expect(wrapper.get('[data-ui="mark-all-read"]').attributes('disabled')).toBeDefined()
    expect(readAll).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('登录锁定通知打开对应操作日志事件', async () => {
    const page = response('login')
    const item = page.data.items[0]!
    item.code = 'loginLockout'
    item.action = {
      appId: 'operation-log',
      labelKey: 'app.notificationCenter.openTarget',
      payload: {},
    }
    item.capabilities.canOpenTarget = true
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValue(page)
    const wrapper = mountView()
    await flushPromises()
    const vm = wrapper.vm as unknown as { openTarget: (item: NotificationSummary) => void }
    vm.openTarget(item)
    expect(openWindowWithPayloadMock).toHaveBeenCalledWith('operation-log', {
      eventId: 'event-login',
    })
    wrapper.unmount()
  })

  it('文件任务通知只按总条目数展示范围', async () => {
    const result = response('file-task')
    result.data.items[0] = {
      ...result.data.items[0],
      code: 'fileTaskFinished',
      source: { module: 'files', nodeName: 'Local Node' },
      subject: undefined,
      parameters: {
        operation: 'remove',
        totalItemCount: 2,
        completedItemCount: 2,
        failedItemCount: 0,
      },
    }
    vi.mocked(notificationsApi.query).mockReset().mockResolvedValue(result)
    const wrapper = mountView()
    await flushPromises()

    expect(wrapper.get('[data-ui="notification-table"]').text()).toContain('2 个条目')
    expect(wrapper.get('[data-ui="notification-table"]').text()).not.toContain('/root/cc')
    expect(wrapper.get('[data-ui="notification-table"]').text()).not.toContain('/root/bb')
    wrapper.unmount()
  })
})
