/**
 * @file useFirewallRules.ts
 * @description 防火墙规则列表、详情、快照与 latest-request-wins 状态机。
 */

import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { FirewallRuleDetail, FirewallRuleListPage } from '@/api/generated'
import {
  firewallApi,
  type FirewallAction,
  type FirewallEngine,
  type FirewallFamily,
  type FirewallRuleListParams,
  type FirewallRuleSummary,
} from '@/api/modules/firewall'

export type FirewallLoadPhase =
  | 'idle'
  | 'initialLoading'
  | 'ready'
  | 'empty'
  | 'refreshing'
  | 'stale'
  | 'initialError'

const FILTER_DEBOUNCE_MS = 250

interface ApiFailure extends Error {
  errorCode?: string
  messageKey?: string
}

const responseFailure = (message: string, errorCode?: string, messageKey?: string): ApiFailure => {
  const failure = new Error(message) as ApiFailure
  failure.errorCode = errorCode
  failure.messageKey = messageKey
  return failure
}

/** 窗口生命周期内，清单和详情始终使用同一节点客户端。 */
export function useFirewallRules(nodeId: string) {
  const { t, te } = useI18n()
  const client = firewallApi.forNode(nodeId)
  const page = ref<FirewallRuleListPage | null>(null)
  const phase = ref<FirewallLoadPhase>('idle')
  const errorFailure = ref<ApiFailure | null>(null)
  const warningFailure = ref<ApiFailure | null>(null)
  const loadedAt = ref<Date | null>(null)
  const keyword = ref('')
  const engine = ref<FirewallEngine | 'all'>('all')
  const family = ref<FirewallFamily | 'all'>('all')
  const action = ref<FirewallAction | 'all'>('all')
  const currentPage = computed(() => page.value?.page ?? 1)
  const pageSize = ref(100)
  const manualRefreshing = ref(false)
  const detail = ref<FirewallRuleDetail | null>(null)
  const detailLoading = ref(false)
  const detailFailure = ref<ApiFailure | null>(null)

  const selectedRule = ref<FirewallRuleSummary | null>(null)
  const tableRevision = ref(0)
  let listController: AbortController | null = null
  let detailController: AbortController | null = null
  let filterTimer: ReturnType<typeof setTimeout> | null = null

  const normalizeFailure = (failure: unknown): ApiFailure =>
    failure instanceof Error
      ? (failure as ApiFailure)
      : responseFailure(t('app.firewallManager.messages.loadFailed'))
  const translateFailure = (failure: ApiFailure | null) => {
    if (!failure) return ''
    if (failure.messageKey && te(failure.messageKey)) return t(failure.messageKey)
    const errorCodeKey = failure.errorCode ? `api.errors.${failure.errorCode}` : ''
    if (errorCodeKey && te(errorCodeKey)) return t(errorCodeKey)
    return t('app.firewallManager.messages.loadFailed')
  }
  const error = computed(() => translateFailure(errorFailure.value))
  const warning = computed(() => translateFailure(warningFailure.value))
  const detailError = computed(() => translateFailure(detailFailure.value))

  const filters = computed(() => ({
    query: keyword.value.trim() || undefined,
    engine: engine.value === 'all' ? undefined : engine.value,
    family: family.value === 'all' ? undefined : family.value,
    action: action.value === 'all' ? undefined : action.value,
  }))
  // 空状态只解释已返回的数据，保留用户尚未成功应用的输入。
  const appliedFilters = shallowRef(filters.value)
  const filtersPending = computed(() => filters.value !== appliedFilters.value)
  const hasAppliedFilters = computed(() => Object.values(appliedFilters.value).some(Boolean))

  /** 关闭、切换规则和更换快照时，统一撤销详情请求及其抽屉状态。 */
  const clearDetail = () => {
    detailController?.abort()
    detailController = null
    selectedRule.value = null
    detail.value = null
    detailFailure.value = null
    detailLoading.value = false
  }

  /** 在防抖期间也立即废弃旧请求，手动刷新无需等待定时器。 */
  const cancelList = () => {
    if (filterTimer !== null) clearTimeout(filterTimer)
    filterTimer = null
    listController?.abort()
    listController = null
    manualRefreshing.value = false
  }

  /** 快照过期时只重采一次；范围缩小时复用新快照读取最后一页。 */
  const requestPage = async (params: FirewallRuleListParams, signal: AbortSignal) => {
    let response = await client.listRules(params, signal)
    if (signal.aborted) return
    if (
      !response.success &&
      response.errorCode === 'FIREWALL_SNAPSHOT_EXPIRED' &&
      params.snapshotId
    ) {
      response = await client.listRules({ ...params, snapshotId: undefined }, signal)
    }
    if (signal.aborted) return
    if (response.success && response.data && response.data.node.nodeId === nodeId) {
      const lastPage = Math.max(1, Math.ceil(response.data.total / params.pageSize))
      if (response.data.page > lastPage) {
        response = await client.listRules(
          { ...params, snapshotId: response.data.snapshotId, page: lastPage },
          signal,
        )
      }
    }
    if (signal.aborted) return
    if (!response.success || !response.data || response.data.node.nodeId !== nodeId) {
      throw responseFailure(response.message, response.errorCode, response.messageKey)
    }
    return response.data
  }

  /** 仅在读取成功后一起提交页码、筛选条件与列表；原地刷新保留滚动位置。 */
  const loadRules = async (targetPage: number, fresh = false) => {
    cancelList()
    const controller = new AbortController()
    listController = controller
    manualRefreshing.value = fresh && !!page.value
    phase.value = page.value ? 'refreshing' : 'initialLoading'
    errorFailure.value = null
    warningFailure.value = null
    const requestedFilters = filters.value
    try {
      const next = await requestPage(
        {
          ...requestedFilters,
          snapshotId: fresh ? undefined : page.value?.snapshotId,
          page: targetPage,
          pageSize: pageSize.value,
          sortBy: 'ruleOrder',
          sortOrder: 'asc',
        },
        controller.signal,
      )
      if (!next || controller.signal.aborted) return
      if (next.page !== currentPage.value || requestedFilters !== appliedFilters.value)
        tableRevision.value++
      clearDetail()
      appliedFilters.value = requestedFilters
      page.value = next
      loadedAt.value = new Date(next.collectedAt)
      phase.value = next.availableTotal === 0 ? 'empty' : 'ready'
    } catch (failure) {
      if (controller.signal.aborted) return
      if (page.value) {
        warningFailure.value = normalizeFailure(failure)
        phase.value = 'stale'
      } else {
        errorFailure.value = normalizeFailure(failure)
        phase.value = 'initialError'
      }
    } finally {
      if (listController === controller) {
        listController = null
        manualRefreshing.value = false
      }
    }
  }

  /** 有未应用的筛选时从第一页查询，否则保留已显示的页码。 */
  const refresh = () => {
    if (manualRefreshing.value || (listController && !page.value)) return
    return loadRules(filtersPending.value ? 1 : currentPage.value, true)
  }

  /** 在当前快照中读取指定规则，拒绝已关闭或目标不匹配的结果。 */
  const loadDetail = async (rule: FirewallRuleSummary) => {
    const snapshotId = page.value?.snapshotId
    if (
      !snapshotId ||
      !rule.capabilities.canViewDetail ||
      !page.value?.entries.includes(rule) ||
      filterTimer !== null ||
      listController
    )
      return
    clearDetail()
    selectedRule.value = rule
    const controller = new AbortController()
    detailController = controller
    detailLoading.value = true
    try {
      const response = await client.fetchRuleDetail(rule.ruleId, snapshotId, controller.signal)
      if (controller.signal.aborted) return
      if (!response.success || response.data?.summary.ruleId !== rule.ruleId) {
        throw responseFailure(response.message, response.errorCode, response.messageKey)
      }
      detail.value = response.data
    } catch (failure) {
      if (!controller.signal.aborted) detailFailure.value = normalizeFailure(failure)
    } finally {
      if (detailController === controller) {
        detailController = null
        detailLoading.value = false
      }
    }
  }

  /** 失效快照无法原样重试，重新获取清单后由用户核对目标。 */
  const detailNeedsRefresh = computed(
    () =>
      detailFailure.value?.errorCode === 'FIREWALL_SNAPSHOT_EXPIRED' ||
      detailFailure.value?.errorCode === 'FIREWALL_RULE_NOT_FOUND',
  )
  const retryDetail = () => {
    if (detailNeedsRefresh.value) {
      clearDetail()
      return refresh()
    }
    if (selectedRule.value) return loadDetail(selectedRule.value)
  }

  watch(
    filters,
    () => {
      cancelList()
      clearDetail()
      if (page.value) phase.value = 'refreshing'
      filterTimer = setTimeout(() => void loadRules(1), FILTER_DEBOUNCE_MS)
    },
    { flush: 'sync' },
  )

  /** 翻页复用已提交的快照；待应用的筛选优先回到第一页。 */
  const goToPage = (nextPage: number) => {
    if (nextPage === currentPage.value || nextPage < 1 || filterTimer !== null) return
    clearDetail()
    void loadRules(filtersPending.value ? 1 : nextPage, manualRefreshing.value)
  }

  onScopeDispose(() => {
    cancelList()
    clearDetail()
  })
  void loadRules(1)

  return {
    action,
    currentPage,
    detail,
    detailError,
    detailLoading,
    detailNeedsRefresh,
    filtersPending,
    hasAppliedFilters,
    engine,
    error,
    family,
    goToPage,
    keyword,
    loadedAt,
    manualRefreshing,
    page,
    pageSize,
    phase,
    warning,
    clearDetail,
    loadDetail,
    refresh,
    retryDetail,
    selectedRule,
    tableRevision,
    rules: computed(() => page.value?.entries ?? []),
  }
}
