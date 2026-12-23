/**
 * @file useDiskManager.ts
 * @description 磁盘清单、按需详情与串行 operation 跟踪状态。
 */

import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  disksApi,
  type CreateDiskOperationRequest,
  type DiskDetail,
  type DiskInventory,
  type DiskOperation,
} from '@/api/modules/disks'

const POLL_MS = 2_000
const terminal = new Set(['succeeded', 'partial', 'failed', 'canceled'])

export interface DiskRequestState {
  initialLoading: boolean
  refreshing: boolean
  error: string
  warning: string
  loadedAt: Date | null
}

const emptyState = (): DiskRequestState => ({
  initialLoading: false,
  refreshing: false,
  error: '',
  warning: '',
  loadedAt: null,
})

/** 创建绑定窗口打开时节点快照的磁盘领域状态。 */
export function useDiskManager(nodeId: string) {
  const { t } = useI18n()
  const inventory = ref<DiskInventory | null>(null)
  const detail = ref<DiskDetail | null>(null)
  const operation = ref<DiskOperation | null>(null)
  const inventoryState = ref<DiskRequestState>(emptyState())
  const detailState = ref<DiskRequestState>(emptyState())
  const operationState = ref<DiskRequestState>(emptyState())
  const submitting = ref(false)
  const cancelling = ref(false)

  let mounted = false
  let inventorySequence = 0
  let detailSequence = 0
  let inventoryController: AbortController | null = null
  let detailController: AbortController | null = null
  let pollController: AbortController | null = null
  let pollTimer: number | null = null
  let polling = false
  const storageKey = `veydeck.diskManager.activeOperation.${nodeId}`

  // 恢复任务和终态后的设备重采样期间也不接受新的变更。
  const trackedId = ref(sessionStorage.getItem(storageKey))
  const activeOperation = computed(() => Boolean(trackedId.value))
  const selectedDiskId = ref<string | null>(null)
  const errorText = (error: unknown, fallback: string) =>
    error instanceof Error && error.message ? error.message : fallback
  const isAbort = (error: unknown) =>
    error instanceof Error && (error.name === 'AbortError' || error.name === 'CanceledError')
  const unwrap = <T>(
    response: { success: boolean; data?: T; message: string },
    fallback: string,
  ) => {
    if (!response.success || response.data === undefined)
      throw new Error(response.message || fallback)
    return response.data
  }

  /** 首次加载或后台刷新；刷新失败保留旧清单。 */
  const refresh = async () => {
    inventoryController?.abort()
    const controller = new AbortController()
    inventoryController = controller
    const sequence = ++inventorySequence
    const snapshot = nodeId
    const hasData = inventory.value !== null
    inventoryState.value = {
      ...inventoryState.value,
      initialLoading: !hasData,
      refreshing: hasData,
      error: '',
      warning: inventoryState.value.warning,
    }
    try {
      const value = unwrap(
        await disksApi.inventory(snapshot, controller.signal),
        t('app.diskManager.messages.loadFailed'),
      )
      if (
        !mounted ||
        controller.signal.aborted ||
        sequence !== inventorySequence ||
        snapshot !== nodeId
      )
        return
      inventory.value = value
      inventoryState.value = { ...emptyState(), loadedAt: new Date(value.collectedAt) }
    } catch (error) {
      if (isAbort(error) || !mounted || sequence !== inventorySequence) return
      const message = errorText(error, t('app.diskManager.messages.loadFailed'))
      inventoryState.value = {
        ...inventoryState.value,
        initialLoading: false,
        refreshing: false,
        error: hasData ? '' : message,
        warning: hasData ? message : '',
      }
    }
  }

  /** 关闭抽屉时废弃在途详情，避免操作完成后刷新已关闭的设备。 */
  const closeDetail = () => {
    detailController?.abort()
    detailSequence++
    selectedDiskId.value = null
    detail.value = null
    detailState.value = emptyState()
  }

  /** 切换设备先清空旧分区，同一设备后台重采样期间保留只读内容。 */
  const loadDetail = async (diskId: string) => {
    detailController?.abort()
    const controller = new AbortController()
    detailController = controller
    const sequence = ++detailSequence
    selectedDiskId.value = diskId
    if (detail.value?.diskId !== diskId) detail.value = null
    detailState.value = {
      ...emptyState(),
      initialLoading: !detail.value,
      refreshing: !!detail.value,
    }
    try {
      const value = unwrap(
        await disksApi.detail(nodeId, diskId, controller.signal),
        t('app.diskManager.messages.detailFailed'),
      )
      if (!mounted || sequence !== detailSequence || controller.signal.aborted) return null
      if (value.diskId !== diskId) throw new Error(t('app.diskManager.messages.detailFailed'))
      detail.value = value
      detailState.value = { ...emptyState(), loadedAt: new Date() }
      return value
    } catch (error) {
      if (isAbort(error) || !mounted || sequence !== detailSequence) return null
      detail.value = null
      detailState.value = {
        ...emptyState(),
        error: errorText(error, t('app.diskManager.messages.detailFailed')),
      }
      return null
    }
  }

  /** 幂等提交操作，重复点击不产生第二个请求。 */
  const submit = async (request: CreateDiskOperationRequest) => {
    if (submitting.value || activeOperation.value) return null
    submitting.value = true
    operationState.value = { ...emptyState(), refreshing: true }
    try {
      const key = crypto.randomUUID()
      const value = unwrap(
        await disksApi.createOperation(nodeId, request, key),
        t('app.diskManager.messages.operationFailed'),
      )
      operation.value = value
      trackedId.value = value.operationId
      sessionStorage.setItem(storageKey, value.operationId)
      operationState.value = { ...emptyState(), loadedAt: new Date() }
      schedulePoll(0)
      return value
    } catch (error) {
      operationState.value = {
        ...emptyState(),
        error: errorText(error, t('app.diskManager.messages.operationFailed')),
      }
      throw error
    } finally {
      submitting.value = false
    }
  }

  /** 仅跟踪当前节点和操作，终态后同步清单及仍打开的详情。 */
  const poll = async () => {
    const operationId = trackedId.value
    if (!mounted || !operationId || polling || document.hidden) return
    polling = true
    pollController?.abort()
    const controller = new AbortController()
    pollController = controller
    try {
      const response = await disksApi.operation(nodeId, operationId, controller.signal)
      if (!mounted || controller.signal.aborted || operationId !== trackedId.value) return
      if (!response.success && response.errorCode === 'DISK_OPERATION_NOT_FOUND') {
        sessionStorage.removeItem(storageKey)
        trackedId.value = null
        operation.value = null
        operationState.value.warning =
          response.message || t('app.diskManager.messages.operationLoadFailed')
        return
      }
      const value = unwrap(response, t('app.diskManager.messages.operationLoadFailed'))
      if (value.operationId !== operationId || value.nodeId !== nodeId)
        throw new Error(t('app.diskManager.messages.operationLoadFailed'))
      operation.value = value
      operationState.value = { ...emptyState(), loadedAt: new Date() }
      if (terminal.has(value.status)) {
        sessionStorage.removeItem(storageKey)
        await Promise.all([
          refresh(),
          selectedDiskId.value ? loadDetail(selectedDiskId.value) : null,
        ])
        trackedId.value = null
        return
      }
    } catch (error) {
      if (mounted && !controller.signal.aborted && !isAbort(error)) {
        operationState.value.warning = errorText(
          error,
          t('app.diskManager.messages.operationLoadFailed'),
        )
      }
    } finally {
      polling = false
    }
    schedulePoll()
  }

  const schedulePoll = (delay = POLL_MS) => {
    if (pollTimer !== null) window.clearTimeout(pollTimer)
    if (!mounted || document.hidden) return
    pollTimer = window.setTimeout(() => void poll(), delay)
  }

  /** 取消请求返回时任务可能已结束，迟到的响应不能覆盖新任务。 */
  const cancel = async () => {
    if (!operation.value?.capabilities.canCancel || cancelling.value || !trackedId.value) return
    cancelling.value = true
    try {
      const operationId = operation.value.operationId
      const response = await disksApi.cancelOperation(nodeId, operationId)
      if (
        !mounted ||
        trackedId.value !== operationId ||
        !operation.value ||
        terminal.has(operation.value.status)
      )
        return
      operation.value = unwrap(response, t('app.diskManager.messages.cancelFailed'))
      schedulePoll(0)
    } finally {
      cancelling.value = false
    }
  }

  const onVisibility = () => {
    if (!document.hidden && activeOperation.value) schedulePoll(0)
  }

  onMounted(() => {
    mounted = true
    document.addEventListener('visibilitychange', onVisibility)
    void refresh()
    if (activeOperation.value) schedulePoll(0)
  })
  onUnmounted(() => {
    mounted = false
    inventoryController?.abort()
    detailController?.abort()
    pollController?.abort()
    if (pollTimer !== null) window.clearTimeout(pollTimer)
    document.removeEventListener('visibilitychange', onVisibility)
  })

  return {
    inventory,
    detail,
    operation,
    inventoryState,
    detailState,
    operationState,
    submitting,
    cancelling,
    activeOperation,
    refresh,
    loadDetail,
    selectedDiskId,
    closeDetail,
    submit,
    cancel,
  }
}
