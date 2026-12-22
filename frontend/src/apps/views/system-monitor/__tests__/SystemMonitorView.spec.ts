import { useToastStore } from '@/stores/toast'
/** 验证概览、详情共享实时订阅及同节点导航。 */
import { mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { it, expect, vi } from 'vitest'
import { nextTick } from 'vue'
import SystemMonitorView from '../SystemMonitorView.vue'
import zh from '@/locales/zh'
const mocks = vi.hoisted(() => ({ open: vi.fn(), connect: vi.fn(), guard: vi.fn() }))
vi.mock('@/api/modules/systemMonitoring', () => ({ openMonitorStream: mocks.connect }))
vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({
    openWindows: [],
    updateWindowRuntimeState: mocks.guard,
    openWindowWithPayload: mocks.open,
  }),
}))
vi.mock('@/stores/node', () => ({ useNodeStore: () => ({ currentNodeId: 'local', nodes: [] }) }))
vi.mock('../MonitorChartPanel.vue', () => ({
  default: {
    template:
      '<div data-ui="chart-panel"><slot/><slot name="body"><div data-slot="chart-canvas" /></slot></div>',
  },
}))

it('概览展示同一时刻的四张图表，切换资源不重连，诊断入口保留窗口节点', async () => {
  const socket = { close: vi.fn() } as unknown as WebSocket
  mocks.connect.mockReturnValue(socket)
  const wrapper = mount(SystemMonitorView, {
    props: { windowId: 'system-monitor', payload: { nodeId: 'node-a' } },
    global: {
      plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
    },
  })
  expect(wrapper.findAll('[data-ui="chart-panel"]')).toHaveLength(4)
  expect(mocks.guard).toHaveBeenCalledWith(
    'system-monitor',
    expect.objectContaining({ allowsNodeSwitch: false }),
  )
  const frame = {
    sampledAt: 1000,
    uptimeSeconds: 120,
    load: [1, 2, 3],
    cores: { cpu0: 21 },
    cpu: { cpuPercent: 21 },
    memory: { usagePercent: 46, swapTotalBytes: 0 },
    disks: [],
    interfaces: [],
  }
  socket.onmessage!(new MessageEvent('message', { data: JSON.stringify(frame) }))
  await nextTick()
  expect(wrapper.text()).toContain('21.0%')
  expect(wrapper.text()).toContain('46.0%')
  for (const key of ['cpu', 'memory', 'network']) {
    await wrapper.get('button[data-resource="' + key + '"]').trigger('click')
    expect(wrapper.findAll('[data-ui="chart-panel"]')).toHaveLength(1)
    if (key === 'memory') expect(wrapper.find('[data-ui="monitor-memory"]').exists()).toBe(false)
    await wrapper.get('[data-ui="monitor-inspect"]').trigger('click')
    expect(mocks.open).toHaveBeenLastCalledWith('process-manager', {
      nodeId: 'node-a',
      monitorTarget: key,
    })
  }
  expect(mocks.connect).toHaveBeenCalledTimes(1)
  wrapper.unmount()
  expect(socket.close).toHaveBeenCalledOnce()
})

it('CPU 默认展示总体利用率，逻辑核心沿用采样并在断流处分段', async () => {
  mocks.connect.mockClear()
  const socket = { close: vi.fn() } as unknown as WebSocket
  mocks.connect.mockReturnValue(socket)
  const wrapper = mount(SystemMonitorView, {
    global: {
      plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
    },
  })
  for (const sampledAt of [1000, 3000, 9000, 11000]) {
    const frame = {
      sampledAt,
      load: [1, 2, 3],
      cpuModel: 'Test CPU',
      cores: { cpu10: 20, cpu2: 30, cpu0: 10 },
      cpu: { cpuPercent: 20 },
      memory: {},
      disks: [],
      interfaces: [],
    }
    socket.onmessage!(new MessageEvent('message', { data: JSON.stringify(frame) }))
  }
  await wrapper.get('button[data-resource="cpu"]').trigger('click')
  expect(wrapper.get('.tools [data-ui="cpu-model"]').text()).toBe('Test CPU')
  expect(wrapper.get('[data-ui="cpu-overall"]').attributes('aria-pressed')).toBe('true')
  expect(wrapper.find('[data-ui="cpu-cores"]').exists()).toBe(false)
  const facts = wrapper.get('[data-ui="monitor-facts"]').text()
  await wrapper.get('[data-ui="cpu-logical"]').trigger('click')
  expect(wrapper.find('[data-slot="chart-canvas"]').exists()).toBe(false)
  expect(wrapper.get('[data-ui="monitor-facts"]').text()).toBe(facts)
  expect(wrapper.get('button[data-resource="cpu"]').text()).toContain('20.0%')
  const cores = wrapper.findAll('[data-ui="cpu-core"]')
  expect(cores.map((core) => core.attributes('data-core'))).toEqual(['cpu0', 'cpu2', 'cpu10'])
  expect(cores[0]!.get('path[stroke]').attributes('d').match(/M/g)).toHaveLength(2)
  expect(cores[0]!.get('path').attributes('d').match(/Z/g)).toHaveLength(2)
  await wrapper.get('[data-ui="cpu-overall"]').trigger('click')
  expect(wrapper.find('[data-slot="chart-canvas"]').exists()).toBe(true)
  expect(wrapper.find('[data-ui="cpu-cores"]').exists()).toBe(false)
  expect(mocks.connect).toHaveBeenCalledTimes(1)
  wrapper.unmount()
})

it('等待首帧或重连不显示空设备，持续断流只提醒一次，恢复后重新计时', async () => {
  vi.useFakeTimers()
  const sockets: WebSocket[] = []
  mocks.connect.mockImplementation(() => {
    const socket = { close: vi.fn() } as unknown as WebSocket
    sockets.push(socket)
    return socket
  })
  const pinia = createPinia()
  const wrapper = mount(SystemMonitorView, {
    global: { plugins: [pinia, createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
  })
  try {
    const warning = vi.spyOn(useToastStore(pinia), 'warning')
    await wrapper.get('button[data-resource="network"]').trigger('click')
    expect(wrapper.find('[data-ui=monitor-no-device]').exists()).toBe(false)
    sockets[0]!.onclose!(new CloseEvent('close'))
    await nextTick()
    await vi.advanceTimersByTimeAsync(4999)
    expect(warning).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(9000)
    expect(warning).toHaveBeenCalledTimes(1)
    sockets.at(-1)!.onmessage!(
      new MessageEvent('message', {
        data: JSON.stringify({
          sampledAt: 1000,
          cpu: {},
          memory: {},
          cores: {},
          interfaces: [],
          disks: [],
          load: [],
        }),
      }),
    )
    await nextTick()
    expect(wrapper.find('[data-ui=monitor-no-device]').exists()).toBe(true)
    sockets.at(-1)!.onclose!(new CloseEvent('close'))
    await nextTick()
    await vi.advanceTimersByTimeAsync(5000)
    expect(warning).toHaveBeenCalledTimes(2)
  } finally {
    wrapper.unmount()
    vi.useRealTimers()
  }
})
