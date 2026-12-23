import { defineStore } from 'pinia'
import { ref } from 'vue'
import { notificationsApi } from '@/api/modules/notifications'

const POLL_INTERVAL_MS = 30_000

/** Shell 与通知中心共享的个人未读摘要状态。 */
export const useNotificationCenterStore = defineStore('notification-center', () => {
  const unreadCount = ref(0)
  const latestCreatedAt = ref<string>()
  const version = ref('')
  // 已读通知的归档不会改变未读摘要，列表需单独监听服务端变化。
  const changeRevision = ref(0)
  let refreshQueued = false
  const loadedAt = ref<string>()
  const error = ref<string>()
  const polling = ref(false)

  let timer: number | undefined
  let controller: AbortController | undefined
  let changeStream: EventSource | undefined
  let requestSequence = 0
  let started = false

  /** 查询未读摘要；请求期间收到的事件与写入回执合并补查，普通轮询不排队。 */
  async function refreshUnreadSummary(afterChange = false): Promise<boolean> {
    if (polling.value) {
      refreshQueued ||= afterChange
      return false
    }
    polling.value = true
    const sequence = ++requestSequence
    const requestController = new AbortController()
    controller = requestController
    try {
      const response = await notificationsApi.unreadSummary(requestController.signal)
      if (sequence !== requestSequence) return false
      if (!response.success || !response.data) throw new Error(response.message)
      const changed = version.value !== '' && version.value !== response.data.version
      unreadCount.value = response.data.unreadCount
      latestCreatedAt.value = response.data.latestCreatedAt
      version.value = response.data.version
      loadedAt.value = new Date().toISOString()
      error.value = undefined
      return changed
    } catch (cause) {
      if (sequence === requestSequence && !requestController.signal.aborted) {
        error.value =
          (cause instanceof Error && cause.message) || 'Failed to load unread notifications'
      }
      return false
    } finally {
      if (sequence === requestSequence) {
        polling.value = false
        controller = undefined
        if (refreshQueued) {
          refreshQueued = false
          void refreshUnreadSummary()
        }
      }
    }
  }

  /** 建立仅承载变化提示的通知事件流；断线重连由 EventSource 原生机制负责。 */
  function startChangeStream() {
    if (typeof EventSource === 'undefined' || changeStream) return
    changeStream = new EventSource('/api/v1/notifications/events', { withCredentials: true })
    changeStream.onmessage = () => {
      changeRevision.value++
      void refreshUnreadSummary(true)
    }
  }

  /** 登录桌面后启动实时变化监听与可见性轮询兜底。 */
  function startPolling() {
    if (started) return
    started = true
    void refreshUnreadSummary()
    startChangeStream()
    timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void refreshUnreadSummary()
    }, POLL_INTERVAL_MS)
    document.addEventListener('visibilitychange', handleVisibilityChange)
  }

  function handleVisibilityChange() {
    if (document.visibilityState === 'visible') void refreshUnreadSummary()
  }

  /** 登出或 Shell 卸载时停止实时监听与轮询，并按需清除当前用户状态。 */
  function stopPolling(resetState = false) {
    started = false
    refreshQueued = false
    if (timer !== undefined) window.clearInterval(timer)
    timer = undefined
    document.removeEventListener('visibilitychange', handleVisibilityChange)
    requestSequence += 1
    controller?.abort()
    controller = undefined
    if (changeStream) {
      changeStream.onmessage = null
      changeStream.close()
      changeStream = undefined
    }
    polling.value = false
    if (resetState) {
      unreadCount.value = 0
      latestCreatedAt.value = undefined
      version.value = ''
      changeRevision.value = 0
      loadedAt.value = undefined
      error.value = undefined
    }
  }

  return {
    unreadCount,
    changeRevision,
    latestCreatedAt,
    version,
    loadedAt,
    error,
    polling,
    refreshUnreadSummary,
    startPolling,
    stopPolling,
  }
})
