/**
 * @file useScriptLibrary.ts
 * @description 脚本库请求状态与当前临时执行会话。
 */

import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { nodesApi, type NodeSummaryResponse } from '@/api/modules/nodes'
import {
  scriptsApi,
  type CreateScriptRequest,
  type ScriptRun,
  type ScriptSummary,
  type UpdateScriptRequest,
} from '@/api/modules/scripts'

const SEARCH_DEBOUNCE_MS = 250
const terminalStatuses = new Set(['succeeded', 'failed', 'timedOut', 'cancelled'])

export interface ScriptRequestState {
  initialLoading: boolean
  refreshing: boolean
  error: string
  warning: string
  loadedAt: Date | null
}

const requestState = (): ScriptRequestState => ({
  initialLoading: false,
  refreshing: false,
  error: '',
  warning: '',
  loadedAt: null,
})

/** 管理脚本资产和当前 Dialog 独占的临时执行。 */
export function useScriptLibrary() {
  const { t } = useI18n()
  const scripts = ref<ScriptSummary[]>([])
  const total = ref(0)
  const nodes = ref<NodeSummaryResponse[]>([])
  const appliedKeyword = ref('')
  const currentPage = ref(1)
  const currentRun = ref<ScriptRun | null>(null)
  const runDismissed = ref(false)
  const pendingActions = ref(new Set<string>())
  const filters = reactive({
    keyword: '',
    pageSize: 50,
    sortBy: 'updatedAt' as 'name' | 'updatedAt',
    sortOrder: 'desc' as 'asc' | 'desc',
  })
  const listState = ref<ScriptRequestState>(requestState())
  const detailState = ref<ScriptRequestState>(requestState())
  const nodesState = ref<ScriptRequestState>(requestState())
  const runState = ref<ScriptRequestState>(requestState())

  let mounted = false
  let nodeSequence = 0
  let requestedPage = 1
  let listController: AbortController | null = null
  let detailController: AbortController | null = null
  let searchTimer: number | null = null

  const isRunActive = computed(
    () => !!currentRun.value && !terminalStatuses.has(currentRun.value.status),
  )
  const errorMessage = (error: unknown, fallback: string) =>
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
  /** 删除和销毁成功时接口返回空响应体，业务失败则返回带错误信息的对象。 */
  const checkDeletion = (
    response: { success: boolean; message: string } | undefined,
    fallback: string,
  ) => {
    if (response && !response.success) throw new Error(response.message || fallback)
  }

  const performAction = async <T>(key: string, action: () => Promise<T>): Promise<T> => {
    if (pendingActions.value.has(key))
      throw new Error(t('app.scriptManager.messages.duplicateAction'))
    pendingActions.value = new Set(pendingActions.value).add(key)
    try {
      return await action()
    } finally {
      const next = new Set(pendingActions.value)
      next.delete(key)
      pendingActions.value = next
    }
  }
  const isActionPending = (key: string) => pendingActions.value.has(key)

  /** 每次打开执行面板重新获取节点；旧面板的结果不能改变当前选择。 */
  const refreshNodes = async () => {
    const sequence = ++nodeSequence
    nodes.value = []
    nodesState.value = { ...requestState(), initialLoading: true }
    try {
      const data = unwrap(await nodesApi.list(), t('app.scriptManager.messages.loadNodesFailed'))
      if (!mounted || sequence !== nodeSequence) return false
      nodes.value = data
      nodesState.value = { ...requestState(), loadedAt: new Date() }
      return true
    } catch (error) {
      if (!mounted || sequence !== nodeSequence) return false
      nodesState.value = {
        ...requestState(),
        error: errorMessage(error, t('app.scriptManager.messages.loadNodesFailed')),
      }
      return false
    }
  }

  /** 新建、删除、翻页或搜索时，撤销可能覆盖当前操作的旧正文请求。 */
  const cancelDetail = () => {
    detailController?.abort()
    detailController = null
    detailState.value = requestState()
  }

  /** 取消上一次列表请求及尚未触发的搜索。 */
  const cancelList = () => {
    listController?.abort()
    if (searchTimer !== null) window.clearTimeout(searchTimer)
    searchTimer = null
  }

  /** 只在成功后一起提交页码与列表，删除末页最后一条后回到有效页。 */
  const refreshScripts = async (targetPage = currentPage.value) => {
    cancelList()
    const controller = new AbortController()
    listController = controller
    const keyword = filters.keyword.trim()
    requestedPage = keyword === appliedKeyword.value ? targetPage : 1
    const hasData = listState.value.loadedAt !== null
    listState.value = {
      ...requestState(),
      loadedAt: listState.value.loadedAt,
      initialLoading: !hasData,
      refreshing: hasData,
    }
    const query = { ...filters, keyword: keyword || undefined, page: requestedPage }
    try {
      const fallback = t('app.scriptManager.messages.loadFailed')
      let page = unwrap(await scriptsApi.list(query, controller.signal), fallback)
      if (controller.signal.aborted) return
      const lastPage = Math.max(1, Math.ceil(page.total / query.pageSize))
      if (page.page > lastPage) {
        page = unwrap(
          await scriptsApi.list({ ...query, page: lastPage }, controller.signal),
          fallback,
        )
        if (controller.signal.aborted) return
      }
      currentPage.value = page.page
      appliedKeyword.value = keyword
      scripts.value = page.items
      total.value = page.total
      listState.value = { ...requestState(), loadedAt: new Date(page.loadedAt) }
    } catch (error) {
      if (isAbort(error) || controller.signal.aborted) return
      const message = errorMessage(error, t('app.scriptManager.messages.loadFailed'))
      listState.value = {
        ...listState.value,
        initialLoading: false,
        refreshing: false,
        error: hasData ? '' : message,
        warning: hasData ? message : '',
      }
    }
  }

  /** 翻页只更新请求目标，当前页以成功响应为准。 */
  const goToPage = (page: number) => {
    cancelDetail()
    return refreshScripts(page)
  }

  /** 按需加载单个脚本正文，取消请求不会产生失败提示。 */
  const loadDetail = async (scriptId: string) => {
    cancelDetail()
    const controller = new AbortController()
    detailController = controller
    detailState.value = { ...requestState(), initialLoading: true }
    try {
      const fallback = t('app.scriptManager.messages.loadDetailFailed')
      const value = unwrap(await scriptsApi.detail(scriptId, controller.signal), fallback)
      if (controller.signal.aborted) return null
      if (value.scriptId !== scriptId) throw new Error(fallback)
      detailState.value = { ...requestState(), loadedAt: new Date() }
      return value
    } catch (error) {
      if (isAbort(error) || controller.signal.aborted) return null
      detailState.value = {
        ...requestState(),
        error: errorMessage(error, t('app.scriptManager.messages.loadDetailFailed')),
      }
      return null
    }
  }

  /** 保存与后续列表更新共用同一把锁，避免快捷键重复提交。 */
  const saveScript = (
    draft: { request: CreateScriptRequest } | { scriptId: string; request: UpdateScriptRequest },
  ) =>
    performAction('save', async () => {
      const response =
        'scriptId' in draft
          ? await scriptsApi.update(draft.scriptId, draft.request)
          : await scriptsApi.create(draft.request)
      unwrap(response, t('app.scriptManager.messages.saveFailed'))
      if (mounted) await refreshScripts()
    })

  const removeScript = async (scriptId: string) =>
    performAction(`remove:${scriptId}`, async () => {
      checkDeletion(await scriptsApi.remove(scriptId), t('app.scriptManager.messages.deleteFailed'))
      if (mounted) await refreshScripts()
    })

  /** 创建当前 Dialog 独占的一次性终端执行。 */
  const startRun = async (scriptId: string, nodeId: string, timeoutSeconds?: number) =>
    performAction(`run:${scriptId}`, async () => {
      runState.value = { ...requestState(), refreshing: true }
      try {
        const value = unwrap(
          await scriptsApi.startRun(scriptId, { nodeId, timeoutSeconds }, crypto.randomUUID()),
          t('app.scriptManager.messages.runFailed'),
        )
        currentRun.value = value
        runState.value = { ...requestState(), loadedAt: new Date() }
        return value
      } catch (error) {
        runState.value = {
          ...requestState(),
          error: errorMessage(error, t('app.scriptManager.messages.runFailed')),
        }
        throw error
      }
    })

  /** 服务端接受销毁后保留终端内容，直到对话框淡出完成。 */
  const dismissRun = async () => {
    const runId = currentRun.value?.runId
    if (!runId || runDismissed.value) return
    await performAction(`dismiss:${runId}`, async () => {
      checkDeletion(
        await scriptsApi.dismissRun(runId),
        t('app.scriptManager.messages.dismissFailed'),
      )
    })
    runDismissed.value = true
  }

  /** 仅释放已关闭的执行，避免重复提交销毁请求。 */
  const releaseRun = () => {
    if (!runDismissed.value) return
    currentRun.value = null
    runDismissed.value = false
    runState.value = requestState()
  }

  watch(
    () => filters.keyword,
    () => {
      cancelList()
      cancelDetail()
      searchTimer = window.setTimeout(() => void refreshScripts(1), SEARCH_DEBOUNCE_MS)
    },
    { flush: 'sync' },
  )

  onMounted(() => {
    mounted = true
    void refreshScripts()
  })
  onUnmounted(() => {
    mounted = false
    const runId = currentRun.value?.runId
    if (runId && !runDismissed.value && !isActionPending(`dismiss:${runId}`))
      void scriptsApi.dismissRun(runId).catch(() => undefined)
    cancelList()
    cancelDetail()
  })

  return {
    scripts,
    total,
    nodes,
    appliedKeyword,
    currentPage,
    goToPage,
    retryList: () => refreshScripts(requestedPage),
    cancelDetail,
    currentRun,
    isRunActive,
    filters,
    listState,
    detailState,
    nodesState,
    runState,
    refreshNodes,
    refreshScripts,
    loadDetail,
    saveScript,
    removeScript,
    startRun,
    dismissRun,
    releaseRun,
    runDismissed,
    isActionPending,
  }
}
