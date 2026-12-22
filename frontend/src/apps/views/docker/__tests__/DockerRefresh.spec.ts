import { defineComponent, nextTick, ref } from 'vue'
import { mount, flushPromises } from '@vue/test-utils'
import { createI18n } from 'vue-i18n'
import { describe, expect, it, vi } from 'vitest'
import zh from '@/locales/zh'
import { useContainerProcesses } from '../composables/useContainerProcesses'
import { useContainerLogs } from '../composables/useContainerLogs'

const api = vi.hoisted(() => ({
  fetchContainerLogs: vi.fn(),
  fetchContainerTop: vi.fn(),
  subscribeToContainerLogs: vi.fn(),
  unsubscribeFromContainerLogs: vi.fn(),
}))
vi.mock('@/api/modules/docker', () => ({ dockerApi: { forNode: () => api } }))
vi.mock('@/stores/websocket', () => ({ useWebSocketStore: () => api }))
vi.mock('@/stores/node', () => ({ useNodeStore: () => ({ currentNodeId: 'local' }) }))

describe('Docker 详情非阻塞刷新', () => {
  it('进程刷新失败保留快照，切换节点后清除', async () => {
    const nodeId = ref('one')
    const processes = useContainerProcesses({
      nodeId,
      selectedContainerId: ref('container'),
      activeTab: ref('basic'),
      t: (key) => key,
    })
    api.fetchContainerTop.mockResolvedValueOnce({
      success: true,
      data: { titles: ['PID', '%CPU', '%MEM', 'CMD'], processes: [['12', '5', '4', 'node']] },
    })
    await processes.loadProcessList()
    api.fetchContainerTop.mockResolvedValueOnce({ success: false, message: 'offline' })
    await processes.loadProcessList()
    expect(processes.processError.value).toBe('offline')
    expect(processes.sortedProcessRows.value[0]?.[3]).toBe('node')
    nodeId.value = 'two'
    await nextTick()
    expect(processes.sortedProcessRows.value).toHaveLength(0)
  })
  it('阅读日志时刷新不跳到底部，切回实时模式后忽略旧快照', async () => {
    const nodeId = ref('one')
    let logs!: ReturnType<typeof useContainerLogs>
    const wrapper = mount(
      defineComponent({
        setup() {
          logs = useContainerLogs({ containerId: ref('id'), nodeId, active: ref(true) })
          return () => null
        },
      }),
      { global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] } },
    )
    const el = document.createElement('div')
    Object.defineProperties(el, { scrollHeight: { value: 900 }, clientHeight: { value: 200 } })
    el.scrollTop = 140
    logs.autoScrollEl.value = el
    logs.logLines.value = ['old']
    api.fetchContainerLogs.mockResolvedValueOnce({ success: true, data: ['new'] })
    logs.switchMode('latest')
    await flushPromises()
    await new Promise(requestAnimationFrame)
    expect(logs.logLines.value).toEqual(['new'])
    expect(el.scrollTop).toBe(140)
    api.fetchContainerLogs.mockResolvedValueOnce({ success: true, data: ['late'] })
    const pending = logs.loadLatestLogs()
    logs.switchMode('realtime')
    await pending
    expect(logs.logLines.value).toEqual([])
    nodeId.value = 'two'
    await nextTick()
    expect(api.unsubscribeFromContainerLogs).toHaveBeenLastCalledWith('id', 'one')
    expect(api.subscribeToContainerLogs).toHaveBeenLastCalledWith('id', 'two')
    wrapper.unmount()
  })
})
