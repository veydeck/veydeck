/** 每个窗口单独管理观察时间、断点和连接生命周期。 */
import { computed, onScopeDispose, shallowRef, ref, watch, type Ref } from 'vue'
import type { MonitorSnapshot } from '@/api/generated'
import { openMonitorStream } from '@/api/modules/systemMonitoring'

export interface Observation {
  frame: MonitorSnapshot
  gap: boolean
}

/** 最小化与断线保留有限窗口，重新连接的第一个样本必须断线。 */
export function useSystemMonitor(nodeId: string, paused: Ref<boolean>) {
  const samples = shallowRef<Observation[]>([])
  const current = computed(() => samples.value.at(-1)?.frame)
  const status = ref<'connecting' | 'live' | 'reconnecting' | 'paused'>('connecting')
  let socket: WebSocket | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let failures = 0

  /** 先解除连接身份，关闭事件无法意外重新拉起已停用的窗口。 */
  function stop() {
    clearTimeout(timer)
    const previous = socket
    socket = undefined
    previous?.close()
  }

  /** 同一时刻只允许一个重试或帧超时计时器。 */
  function retry() {
    stop()
    status.value = 'reconnecting'
    timer = setTimeout(connect, Math.min(1000 * 2 ** failures++, 10000))
  }

  /** 以收到有效快照为连接成功条件，允许初次采样缺少速率。 */
  function connect() {
    status.value = failures ? 'reconnecting' : 'connecting'
    let stream: WebSocket
    try {
      stream = openMonitorStream(nodeId)
    } catch {
      retry()
      return
    }
    socket = stream
    let first = true
    timer = setTimeout(retry, 10000)
    stream.onclose = stream.onerror = () => {
      if (socket === stream) retry()
    }
    stream.onmessage = (event) => {
      if (socket !== stream) return
      let frame: MonitorSnapshot
      try {
        frame = JSON.parse(event.data)
        if (
          !Number.isSafeInteger(frame.sampledAt) ||
          frame.sampledAt < 0 ||
          frame.sampledAt > 8640000000000000 ||
          !frame.cpu ||
          !frame.memory ||
          !frame.cores ||
          !Array.isArray(frame.interfaces) ||
          !Array.isArray(frame.disks) ||
          !Array.isArray(frame.load)
        ) {
          retry()
          return
        }
      } catch {
        retry()
        return
      }
      clearTimeout(timer)
      timer = setTimeout(retry, 8000)
      failures = 0
      status.value = 'live'
      const last = current.value?.sampledAt
      const gap = first || last === undefined || frame.sampledAt - last > 5000
      const kept = samples.value.filter(
        ({ frame: old }) =>
          old.sampledAt > frame.sampledAt - 300000 && old.sampledAt < frame.sampledAt,
      )
      samples.value = [...kept.slice(-149), { frame, gap }]
      first = false
    }
  }
  watch(
    paused,
    (value) => {
      stop()
      if (value) status.value = 'paused'
      else connect()
    },
    { immediate: true },
  )
  onScopeDispose(() => {
    stop()
    samples.value = []
  })
  return { current, samples, status }
}
