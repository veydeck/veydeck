/** 桌面只交换成品 ID、进度和打开指令，入口与节点均取自宿主窗口。 */
import { ref, watch, type Ref } from 'vue'
import type { SuiteHostBridge } from '@veydeck/suite-sdk'
import { fsApi } from '@/api/modules/fs'
import { isTaskActive, useTaskCenterStore } from '@/stores/task-center'
import { useWindowManagerStore } from '@/stores/window-manager'

/** 为当前 iframe 建立独立会话，重建后丢弃旧请求与选中状态。 */
export function useCaptureBridge(
  payload: () => Record<string, unknown> | undefined,
  focused: Ref<boolean>,
  bridge: () => SuiteHostBridge | null,
) {
  const manager = useWindowManagerStore()
  const center = useTaskCenterStore()
  const artifacts = ref<string[]>([])
  const submitting = ref(new Set<string>())
  let enabled = false
  let sequence = 0
  let packetReady = false

  /** 仅向声明文件能力并已挂载列表监听的目标窗口发送选中请求。 */
  function selectPacket() {
    const pcapId = payload()?.pcapId
    if (packetReady && typeof pcapId === 'string')
      bridge()?.postMessage('host:packet:select', { pcapId })
  }
  watch(() => payload()?.selectionId, selectPacket)

  /** 同一批成品使用批量查询，切换安装或刷新时丢弃乱序响应。 */
  async function lookup() {
    const token = ++sequence
    const { nodeId, suiteInstanceId } = payload() ?? {}
    if (
      !enabled ||
      !artifacts.value.length ||
      typeof nodeId !== 'string' ||
      typeof suiteInstanceId !== 'string'
    )
      return
    try {
      const client = fsApi.forNode(nodeId)
      const found: string[] = []
      let status = 'ready'
      for (let i = 0; i < artifacts.value.length; i += 256) {
        const response = await client.lookupCaptures(
          suiteInstanceId,
          artifacts.value.slice(i, i + 256),
        )
        if (token !== sequence) return
        if (!response.success || !response.data) throw new Error(response.message)
        status = response.data.status
        if (status !== 'ready') break
        found.push(...response.data.artifacts)
      }
      bridge()?.postMessage('host:captures:state', { status, artifacts: found })
    } catch {
      if (token === sequence)
        bridge()?.postMessage('host:captures:state', { status: 'unavailable', artifacts: [] })
    }
  }
  watch(focused, (active) => {
    if (active) void lookup()
  })
  watch(
    () => manager.appCatalogOrder,
    () => {
      void lookup()
    },
  )

  /** 只推送当前来源仍在运行的任务，完成后重新查询目标库，避免拿历史任务当成品。 */
  watch(
    () => {
      const current: Record<string, number> = {}
      if (artifacts.value.length) {
        const ids = new Set(artifacts.value)
        for (const id of submitting.value) current[id] = 0
        for (const task of center.tasks) {
          if (
            task.artifactId &&
            ids.has(task.artifactId) &&
            task.nodeId === payload()?.nodeId &&
            task.sourceInstanceId === payload()?.suiteInstanceId &&
            isTaskActive(task)
          )
            current[task.artifactId] = task.progress ?? 0
        }
      }
      return current
    },
    (current, previous) => {
      if (!artifacts.value.length) return
      bridge()?.postMessage('host:captures:progress', current)
      if (Object.keys(previous).some((id) => !(id in current))) void lookup()
    },
  )

  /** 校验来源后仅接受本窗口声明过的成品；服务端再次核对成品和两个套件的安装身份。 */
  async function receive(type: string, body: unknown, event: MessageEvent) {
    const { nodeId, suiteInstanceId, appEntryId } = payload() ?? {}
    if (
      !enabled ||
      event.origin !== location.origin ||
      appEntryId !== 'main' ||
      typeof nodeId !== 'string' ||
      typeof suiteInstanceId !== 'string'
    )
      return
    if (type === 'suite:packet:ready') {
      packetReady = true
      selectPacket()
      return
    }
    if (!body || typeof body !== 'object') return
    if (type === 'suite:captures:lookup' && 'artifacts' in body && Array.isArray(body.artifacts)) {
      artifacts.value = [
        ...new Set(
          body.artifacts.filter((id): id is string => typeof id === 'string' && id.length === 36),
        ),
      ]
      await lookup()
    }
    if (type !== 'suite:captures:open' || !('artifactId' in body)) return
    const id = body.artifactId
    if (typeof id !== 'string' || !artifacts.value.includes(id) || submitting.value.has(id)) return
    const pending = submitting.value
    pending.add(id)
    try {
      await center.sendCapture(nodeId, suiteInstanceId, id)
    } finally {
      pending.delete(id)
    }
  }

  /** 重新加载或关闭时撤销旧会话。 */
  function reset(available = false) {
    sequence++
    enabled = available
    packetReady = false
    artifacts.value = []
    submitting.value = new Set()
  }
  return { receive, reset }
}
