/** 验证窗口与订阅一同创建和销毁。 */
import { effectScope, ref, nextTick } from 'vue'
import { vi, it, expect, afterEach } from 'vitest'
import { openMonitorStream } from '@/api/modules/systemMonitoring'
import { useSystemMonitor } from '../useSystemMonitor'
vi.mock('@/api/modules/systemMonitoring', () => ({ openMonitorStream: vi.fn() }))
const stream = vi.mocked(openMonitorStream)

/** 用手动驱动的消息模拟连接切换及迟到事件。 */
function setup() {
  vi.useFakeTimers()
  const sockets: WebSocket[] = []
  stream.mockImplementation(() => {
    const socket = { close: vi.fn() } as unknown as WebSocket
    sockets.push(socket)
    return socket
  })
  const paused = ref(false)
  const scope = effectScope()
  const monitor = scope.run(() => useSystemMonitor('node-a', paused))!
  const send = (time: number, index = 0) =>
    sockets[index]!.onmessage!(
      new MessageEvent('message', {
        data: JSON.stringify({
          sampledAt: time,
          cpu: {},
          memory: {},
          cores: {},
          interfaces: [],
          disks: [],
          load: [],
        }),
      }),
    )
  return { paused, scope, monitor, sockets, send }
}
afterEach(() => {
  vi.useRealTimers()
  vi.clearAllMocks()
})
it('只保留本次五分钟内的 150 帧，过期数据不会在长间隔后重新出现', () => {
  const { monitor, scope, send } = setup()
  expect(stream).toHaveBeenCalledWith('node-a')
  for (let i = 0; i < 180; i++) send(i * 2000)
  expect(monitor.samples.value).toHaveLength(150)
  expect(monitor.samples.value[0]?.frame.sampledAt).toBe(60000)
  send(700000)
  expect(monitor.samples.value).toHaveLength(1)
  scope.stop()
  expect(monitor.samples.value).toHaveLength(0)
})
it('暂停关闭连接，恢复插入断点且拒绝旧连接的迟到数据', async () => {
  const { monitor, scope, paused, sockets, send } = setup()
  send(1000)
  paused.value = true
  await nextTick()
  expect(sockets[0]?.close).toHaveBeenCalledOnce()
  vi.advanceTimersByTime(12000)
  expect(stream).toHaveBeenCalledTimes(1)
  paused.value = false
  await nextTick()
  send(3000, 1)
  send(4000)
  expect(monitor.current.value?.sampledAt).toBe(3000)
  expect(monitor.samples.value.at(-1)?.gap).toBe(true)
  scope.stop()
  expect(sockets[1]?.close).toHaveBeenCalledOnce()
})
it('无响应时退避重连，收到有效数据后恢复，销毁后不再重试', () => {
  const { monitor, scope, send, sockets } = setup()
  send(100)
  vi.advanceTimersByTime(8000)
  expect(monitor.status.value).toBe('reconnecting')
  vi.advanceTimersByTime(1000)
  send(9300, 1)
  expect(monitor.status.value).toBe('live')
  sockets[1]?.onclose?.(new CloseEvent('close'))
  scope.stop()
  vi.advanceTimersByTime(20000)
  expect(stream).toHaveBeenCalledTimes(2)
})

it('无效数据不会写入当前帧，重试期间最小化会取消计时器', async () => {
  const { sockets, scope, monitor, paused } = setup()
  sockets[0]!.onmessage!(new MessageEvent('message', { data: '{}' }))
  expect(monitor.current.value).toBeUndefined()
  expect(monitor.status.value).toBe('reconnecting')
  paused.value = true
  await nextTick()
  vi.advanceTimersByTime(20000)
  expect(stream).toHaveBeenCalledTimes(1)
  scope.stop()
})
