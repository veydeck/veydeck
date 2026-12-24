<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { localizeErrorSummary } from '@/api/error'
import type {
  NotificationArchiveScope,
  NotificationAttentionLevel,
  NotificationCategory,
  NotificationCode,
  NotificationDetail,
  NotificationReadFilter,
  NotificationQuery,
  NotificationSummary,
  OperationModule,
} from '@/api/generated'
import ApplicationConfirmationDialog from '@/components/layout/ApplicationConfirmationDialog.vue'
import { useApplicationConfirmation } from '@/composables/useApplicationConfirmation'
import { notificationsApi } from '@/api/modules/notifications'
import { useNotificationCenterStore } from '@/stores/notification-center'
import { useToastStore } from '@/stores/toast'
import { useWindowManagerStore } from '@/stores/window-manager'
import type { AppId } from '@/apps/registry'
import { formatDateTime } from '@/utils/time'
import {
  VeyActionMenu,
  VeyButton,
  VeyDateTimeRangePicker,
  VeyDescriptions,
  VeyDrawer,
  VeyEmpty,
  VeyFormItem,
  VeyInput,
  VeyLoading,
  VeySelect,
  VeySelectionBar,
  VeyTable,
  VeyTag,
} from '@/components/ui'
import type { DateTimeRangeValue } from '@/components/ui/VeyDateTimeRangePicker.vue'
import type { VeyTableColumn } from '@/components/ui/VeyTable.vue'

defineProps<{
  isMaximized?: boolean
  payload?: Record<string, unknown>
}>()

const { t, locale } = useI18n()
const toastStore = useToastStore()
const { confirmationState, showConfirmation, handleConfirmationResponse } =
  useApplicationConfirmation()
const centerStore = useNotificationCenterStore()
const windowStore = useWindowManagerStore()

const nextCursor = ref<string | null>(null)
const loadingMore = ref(false)
const loadMoreError = ref<string>()
const updatesAvailable = ref(false)
const listShell = ref<HTMLElement>()
let resizeObserver: ResizeObserver | undefined
const items = ref<NotificationSummary[]>([])
const archiveScope = ref<NotificationArchiveScope>('active')
const readFilter = ref<NotificationReadFilter>('all')
const category = ref<'all' | NotificationCategory>('all')
const attentionLevel = ref<'all' | NotificationAttentionLevel>('all')
const module = ref<'all' | OperationModule>('all')
const keyword = ref('')
const createdRange = ref<DateTimeRangeValue>({ startAt: null, endAt: null })
const filtersExpanded = ref(false)
const selectedIds = ref<string[]>([])

const initialLoading = ref(false)
const refreshing = ref(false)
const loadError = ref<string>()
let disposed = false
const retryItem = ref<NotificationSummary>()
const loadedOnce = ref(false)

const drawerOpen = ref(false)
const detail = ref<NotificationDetail>()
const detailLoading = ref(false)
const detailError = ref<string>()
const rowPending = ref(false)
const readAllPending = ref(false)
const batchPending = ref(false)
const mutating = computed(() => batchPending.value || readAllPending.value || rowPending.value)
const busy = computed(() => mutating.value || refreshing.value || initialLoading.value)
const canBatch = computed(() => {
  const selected = new Set(selectedIds.value)
  if (!selected.size) return false
  for (const row of items.value) {
    if (!selected.delete(row.notificationId)) continue
    if (row.archivedAt ? !row.capabilities.canRestore : !row.capabilities.canArchive) return false
  }
  return selected.size === 0
})
const emptyValue = '—'

let listSequence = 0
let listController: AbortController | undefined
let detailSequence = 0
let detailController: AbortController | undefined

const readOptions = computed(() => [
  { label: t('app.notificationCenter.filters.all'), value: 'all' },
  { label: t('app.notificationCenter.filters.unread'), value: 'unread' },
  { label: t('app.notificationCenter.filters.read'), value: 'read' },
])
const archiveOptions = computed(() => [
  { label: t('app.notificationCenter.filters.active'), value: 'active' },
  { label: t('app.notificationCenter.filters.archived'), value: 'archived' },
])
const categoryOptions = computed(() => [
  { label: t('app.notificationCenter.filters.all'), value: 'all' },
  ...(['task', 'security', 'system'] as NotificationCategory[]).map((value) => ({
    label: t(`app.notificationCenter.category.${value}`),
    value,
  })),
])
const attentionLevelOptions = computed(() => [
  { label: t('app.notificationCenter.filters.all'), value: 'all' },
  ...(['info', 'warning', 'critical'] as NotificationAttentionLevel[]).map((value) => ({
    label: t(`app.notificationCenter.attentionLevel.${value}`),
    value,
  })),
])
const moduleOptions = computed(() => [
  { label: t('app.notificationCenter.filters.all'), value: 'all' },
  ...(
    [
      'auth',
      'nodes',
      'suites',
      'docker',
      'files',
      'processes',
      'disks',
      'monitoring',
      'scripts',
      'scheduledTasks',
      'upgrades',
      'terminal',
      'settings',
    ] as OperationModule[]
  ).map((value) => ({ label: t(`app.operationLog.modules.${value}`), value })),
])

const tableColumns = computed<VeyTableColumn[]>(() => [
  { label: t('app.notificationCenter.columns.time'), width: 176, slot: 'time', align: 'center' },
  {
    label: t('app.notificationCenter.columns.attentionLevel'),
    width: 92,
    slot: 'attentionLevel',
    align: 'center',
  },
  {
    label: t('app.notificationCenter.columns.outcome'),
    width: 104,
    slot: 'outcome',
    align: 'center',
  },
  {
    label: t('app.notificationCenter.columns.content'),
    minWidth: 260,
    slot: 'content',
    align: 'center',
  },
  { label: t('app.notificationCenter.columns.target'), minWidth: 170, slot: 'target' },
  {
    label: t('app.notificationCenter.columns.actions'),
    width: 120,
    align: 'center',
    slot: 'actions',
  },
])

const hasQueryFilters = computed(
  () =>
    appliedQuery.value.readFilter !== 'all' ||
    Boolean(appliedQuery.value.categories?.length) ||
    Boolean(appliedQuery.value.attentionLevels?.length) ||
    Boolean(appliedQuery.value.modules?.length) ||
    Boolean(appliedQuery.value.keyword) ||
    Boolean(appliedQuery.value.createdFrom) ||
    Boolean(appliedQuery.value.createdTo),
)
const emptyDescription = computed(() => {
  if (hasQueryFilters.value) return t('app.notificationCenter.emptyFiltered')
  return archiveScope.value === 'archived'
    ? t('app.notificationCenter.emptyArchived')
    : t('app.notificationCenter.emptyActive')
})

const detailItems = computed(() => {
  if (!detail.value) return []
  const current = detail.value
  const values = [
    {
      label: t('app.notificationCenter.detail.createdAt'),
      value: formatDateTime(current.createdAt),
      span: 2,
    },
    {
      label: t('app.notificationCenter.detail.category'),
      value: t(`app.notificationCenter.category.${current.category}`),
    },
    {
      label: t('app.notificationCenter.detail.attentionLevel'),
      value: t(`app.notificationCenter.attentionLevel.${current.attentionLevel}`),
    },
    {
      label: t('app.notificationCenter.detail.outcome'),
      value: current.outcome ? t(`app.notificationCenter.outcome.${current.outcome}`) : emptyValue,
    },
    {
      label: t('app.notificationCenter.detail.module'),
      value: t(`app.operationLog.modules.${current.source.module}`),
    },
    current.source.nodeName || current.source.nodeId
      ? {
          label: t('app.notificationCenter.detail.node'),
          value: current.source.nodeName ?? current.source.nodeId,
          span: 2,
        }
      : null,
    current.subject
      ? {
          label: t('app.notificationCenter.detail.subject'),
          value: current.subject.displayName ?? current.subject.id,
          span: 2,
        }
      : null,
    current.taskId
      ? {
          label: t('app.notificationCenter.detail.taskId'),
          value: current.taskId,
          span: 2,
        }
      : null,
    {
      label: t('app.notificationCenter.detail.operationEventId'),
      value: current.operationEventId,
      span: 2,
    },
    { label: t('app.notificationCenter.detail.traceId'), value: current.traceId, span: 2 },
    current.errorCode
      ? { label: t('app.notificationCenter.detail.errorCode'), value: current.errorCode, span: 2 }
      : null,
    current.errorSummary
      ? {
          label: t('app.notificationCenter.detail.errorSummary'),
          value: localizeErrorSummary(current.errorCode, current.errorSummary),
          span: 2,
        }
      : null,
    Object.keys(current.parameters).length > 0
      ? {
          label: t('app.notificationCenter.detail.parameters'),
          value: JSON.stringify(current.parameters),
          span: 2,
        }
      : null,
  ]
  return values.filter((value): value is NonNullable<typeof value> => value !== null)
})

/** 将当前筛选输入转换为查询条件。 */
function buildQuery() {
  return {
    pageSize: 20,
    archiveScope: archiveScope.value,
    readFilter: readFilter.value,
    categories: category.value === 'all' ? undefined : [category.value],
    attentionLevels: attentionLevel.value === 'all' ? undefined : [attentionLevel.value],
    modules: module.value === 'all' ? undefined : [module.value],
    createdFrom:
      createdRange.value.startAt !== null
        ? new Date(createdRange.value.startAt).toISOString()
        : undefined,
    createdTo:
      createdRange.value.endAt !== null
        ? new Date(createdRange.value.endAt).toISOString()
        : undefined,
    keyword: keyword.value.trim() || undefined,
  }
}

const appliedQuery = ref<NotificationQuery>(buildQuery())

/** 同条件刷新先在内存重建已读到的批次，全部成功后再替换，避免失败时丢失阅读位置。 */
async function loadNotifications(append = false, query = appliedQuery.value) {
  if (
    disposed ||
    mutating.value ||
    (append && (!nextCursor.value || loadingMore.value || busy.value))
  )
    return
  const changed = JSON.stringify(query) !== JSON.stringify(appliedQuery.value)
  const versionAtStart = centerStore.version
  const revisionAtStart = centerStore.changeRevision
  const sequence = ++listSequence
  listController?.abort()
  const controller = new AbortController()
  listController = controller
  loadingMore.value = append
  initialLoading.value = !loadedOnce.value
  refreshing.value = !append && loadedOnce.value
  loadError.value = undefined
  loadMoreError.value = undefined
  let success = false
  try {
    const rows: NotificationSummary[] = append ? [...items.value] : []
    const seen = new Set(rows.map((row) => row.notificationId))
    const targetCount = changed || append ? 0 : items.value.length
    let cursor = append ? nextCursor.value : null
    do {
      const response = await notificationsApi.query(
        { ...query, cursor: cursor ?? undefined },
        controller.signal,
      )
      if (sequence !== listSequence || controller.signal.aborted) return
      if (!response.success || !response.data) throw new Error(response.message)
      for (const item of response.data.items) {
        if (!seen.has(item.notificationId)) rows.push(item)
        seen.add(item.notificationId)
      }
      if (cursor && cursor === response.data.nextCursor)
        throw new Error(t('app.notificationCenter.loadMoreFailed'))
      cursor = response.data.nextCursor
    } while (cursor && rows.length < targetCount)
    archiveScope.value = query.archiveScope
    appliedQuery.value = query
    items.value = rows
    nextCursor.value = cursor
    if (!append)
      updatesAvailable.value =
        centerStore.version !== versionAtStart || centerStore.changeRevision !== revisionAtStart
    selectedIds.value = changed ? [] : selectedIds.value.filter((id) => seen.has(id))
    if (changed) {
      const viewport = listShell.value?.querySelector('.vl-table-wrapper')
      if (viewport) viewport.scrollTop = 0
    }
    loadedOnce.value = true
    success = true
  } catch (cause) {
    if (sequence !== listSequence || controller.signal.aborted) return
    const message =
      (cause instanceof Error && cause.message) ||
      t(
        append
          ? 'app.notificationCenter.loadMoreFailed'
          : loadedOnce.value
            ? 'app.notificationCenter.refreshFailed'
            : 'app.notificationCenter.fetchFailed',
      )
    if (append) loadMoreError.value = message
    else if (!loadedOnce.value) loadError.value = message
    archiveScope.value = appliedQuery.value.archiveScope
    toastStore.error(message)
  } finally {
    if (sequence === listSequence) {
      loadingMore.value = false
      initialLoading.value = false
      refreshing.value = false
      listController = undefined
      if (success) {
        await nextTick()
        if (sequence === listSequence) checkLoadMore()
      }
    }
  }
}

/** 筛选输入在请求成功前不参与续查和批量操作。 */
function changeScope(value: NotificationArchiveScope) {
  archiveScope.value = value
  applyFilters()
}
function applyFilters() {
  void loadNotifications(false, buildQuery())
}

/** 列表接近底部时加载后续批次，错误时等待用户重试。 */
function checkLoadMore() {
  const viewport = listShell.value?.querySelector('.vl-table-wrapper')
  if (!viewport || viewport.clientHeight === 0 || loadMoreError.value) return
  if (viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight <= 120) {
    void loadNotifications(true)
  }
}

/** 重试或手动读取下一批通知。 */
function loadMore() {
  void loadNotifications(true)
}

/** 刷新已应用条件下的通知，保留尚未提交的筛选输入。 */
function refreshUpdates() {
  if (centerStore.error) void centerStore.refreshUnreadSummary()
  void loadNotifications()
}

/** 写操作开始前撤销旧追加，防止迟到响应把已移除行放回列表。 */
function cancelAppend() {
  if (!loadingMore.value) return
  listSequence++
  listController?.abort()
  listController = undefined
  loadingMore.value = false
}

/** 状态写入后重新核对桌面计数，并在列表不足一屏时继续加载。 */
function reconcile() {
  if (disposed) return
  void centerStore.refreshUnreadSummary(true)
  void nextTick(checkLoadMore)
}

/** 返回通知行选择控件的本地化无障碍名称。 */
function selectionRowLabel(row: NotificationSummary) {
  return t('app.notificationCenter.selection.row', { name: notificationTitle(row.code) })
}

async function updateReadState(item: NotificationSummary, read: boolean) {
  if (busy.value) return
  cancelAppend()
  rowPending.value = true
  try {
    const response = await notificationsApi.updateReadState(item.notificationId, { read })
    if (!response.success) throw new Error(response.message)
    const readAt = read ? new Date().toISOString() : undefined
    item.readAt = readAt
    item.capabilities.canMarkRead = !read
    item.capabilities.canMarkUnread = read
    if (
      (appliedQuery.value.readFilter === 'unread' && read) ||
      (appliedQuery.value.readFilter === 'read' && !read)
    ) {
      items.value = items.value.filter((row) => row.notificationId !== item.notificationId)
      selectedIds.value = selectedIds.value.filter((id) => id !== item.notificationId)
    }
    if (detail.value?.notificationId === item.notificationId) detail.value.readAt = readAt
    reconcile()
  } catch {
    toastStore.error(t('app.notificationCenter.updateFailed'))
  } finally {
    rowPending.value = false
  }
}

async function updateArchiveState(item: NotificationSummary, archived: boolean) {
  if (busy.value) return
  cancelAppend()
  rowPending.value = true
  try {
    const response = await notificationsApi.updateArchiveState(item.notificationId, { archived })
    if (!response.success) throw new Error(response.message)
    items.value = items.value.filter((row) => row.notificationId !== item.notificationId)
    selectedIds.value = selectedIds.value.filter((id) => id !== item.notificationId)
    if (detail.value?.notificationId === item.notificationId) drawerOpen.value = false
    reconcile()
  } catch {
    toastStore.error(t('app.notificationCenter.updateFailed'))
  } finally {
    rowPending.value = false
  }
}

/** 全部已读作用于当前用户的整个未归档收件箱，不受筛选或分页限制。 */
async function markAllRead() {
  if (busy.value || archiveScope.value !== 'active' || !centerStore.unreadCount) return
  const confirmed = await showConfirmation(
    t('app.notificationCenter.readAllPrompt', { count: centerStore.unreadCount }),
    t('app.notificationCenter.markAllRead'),
    t('app.notificationCenter.markAllRead'),
    t('common.cancel'),
  )
  if (!confirmed || busy.value || archiveScope.value !== 'active' || !centerStore.unreadCount)
    return
  cancelAppend()
  readAllPending.value = true
  try {
    const response = await notificationsApi.readAll()
    if (!response.success) throw new Error(response.message)
    const now = new Date().toISOString()
    for (const row of items.value)
      if (!row.archivedAt) {
        row.readAt ??= now
        row.capabilities.canMarkRead = false
        row.capabilities.canMarkUnread = true
      }
    if (appliedQuery.value.readFilter === 'unread') {
      items.value = []
      selectedIds.value = []
      nextCursor.value = null
    }
  } catch {
    toastStore.error(t('app.notificationCenter.updateFailed'))
    return
  } finally {
    readAllPending.value = false
  }
  if (disposed) return
  void centerStore.refreshUnreadSummary(true)
  await loadNotifications()
}

/** 按接口上限分组提交固定的目标集合，仅从当前列表移除成功组。 */
async function updateSelectedArchiveState() {
  if (busy.value || !canBatch.value) return
  const ids = [...selectedIds.value]
  const archived = appliedQuery.value.archiveScope === 'active'
  const succeeded = new Set<string>()
  cancelAppend()
  batchPending.value = true
  try {
    for (let start = 0; start < ids.length && !disposed; start += 100) {
      const notificationIds = ids.slice(start, start + 100)
      try {
        const result = await notificationsApi.updateBatchArchiveState({ notificationIds, archived })
        if (result.success) for (const id of notificationIds) succeeded.add(id)
      } catch {
        // 单批失败不影响其他独立批次，最后统一提示可重试的数量。
      }
    }
    if (disposed) return
    items.value = items.value.filter((item) => !succeeded.has(item.notificationId))
    selectedIds.value = ids.filter((id) => !succeeded.has(id))
    if (selectedIds.value.length)
      toastStore.error(t('app.notificationCenter.batchFailed', { count: selectedIds.value.length }))
    if (succeeded.size) reconcile()
  } finally {
    batchPending.value = false
  }
}

async function openDetail(item: NotificationSummary) {
  if (busy.value || !item.capabilities.canViewDetails) return
  retryItem.value = item
  drawerOpen.value = true
  detail.value = undefined
  detailError.value = undefined
  detailLoading.value = true
  const sequence = ++detailSequence
  detailController?.abort()
  const controller = new AbortController()
  detailController = controller
  try {
    const response = await notificationsApi.detail(item.notificationId, controller.signal)
    if (sequence !== detailSequence || controller.signal.aborted) return
    if (!response.success || !response.data) throw new Error(response.message)
    if (response.data.notificationId !== item.notificationId)
      throw new Error(t('app.notificationCenter.detailFailed'))
    detail.value = response.data
    if (!response.data.readAt && response.data.capabilities.canMarkRead)
      await updateReadState(item, true)
  } catch (cause) {
    if (sequence !== detailSequence || controller.signal.aborted) return
    detailError.value =
      (cause instanceof Error && cause.message) || t('app.notificationCenter.detailFailed')
    toastStore.error(detailError.value)
  } finally {
    if (sequence === detailSequence) {
      detailLoading.value = false
      detailController = undefined
    }
  }
}

/** 以事件 ID 定位通知产生时的操作记录，业务对象删除后仍可核对。 */
function openEvent(item: NotificationSummary) {
  drawerOpen.value = false
  windowStore.openWindowWithPayload('operation-log', { eventId: item.operationEventId })
}
function openTarget(item: NotificationSummary) {
  if (!item.action || !item.capabilities.canOpenTarget) return
  drawerOpen.value = false
  const { appId, payload } = item.action
  const target = { ...payload }
  if (appId === 'operation-log') target.eventId = item.operationEventId
  if (item.code === 'dockerProjectTaskFinished' && typeof payload.subjectId === 'string')
    target.composeProject = payload.subjectId
  windowStore.openWindowWithPayload(appId as AppId, target)
}

function rowActions(item: NotificationSummary) {
  return [
    {
      label: t('app.notificationCenter.actions.details'),
      disabled: !item.capabilities.canViewDetails,
      handler: () => void openDetail(item),
    },
    item.readAt
      ? {
          label: t('app.notificationCenter.actions.markUnread'),
          disabled: !item.capabilities.canMarkUnread,
          handler: () => void updateReadState(item, false),
        }
      : {
          label: t('app.notificationCenter.actions.markRead'),
          disabled: !item.capabilities.canMarkRead,
          handler: () => void updateReadState(item, true),
        },
    item.archivedAt
      ? {
          label: t('app.notificationCenter.actions.restore'),
          disabled: !item.capabilities.canRestore,
          handler: () => void updateArchiveState(item, false),
        }
      : {
          label: t('app.notificationCenter.actions.archive'),
          disabled: !item.capabilities.canArchive,
          handler: () => void updateArchiveState(item, true),
        },
  ]
}

function notificationTitle(code: NotificationCode) {
  return t(`app.notificationCenter.events.${code}`)
}

function targetText(item: NotificationSummary) {
  if (item.code === 'fileTaskFinished') {
    const totalItemCount = item.parameters.totalItemCount
    const count =
      typeof totalItemCount === 'number' && Number.isFinite(totalItemCount) ? totalItemCount : 0
    return t('app.notificationCenter.fileTaskItemCount', { count })
  }
  return item.subject?.displayName ?? item.subject?.id ?? t('common.none')
}

function attentionLevelTagType(value: NotificationAttentionLevel): 'info' | 'warning' | 'danger' {
  if (value === 'critical') return 'danger'
  return value
}

function outcomeTagType(
  value: NonNullable<NotificationSummary['outcome']>,
): 'success' | 'info' | 'warning' | 'danger' {
  if (value === 'success') return 'success'
  if (value === 'canceled') return 'info'
  if (value === 'partial') return 'warning'
  return 'danger'
}

watch(
  () => centerStore.changeRevision,
  () => {
    if (loadedOnce.value) updatesAvailable.value = true
  },
)
watch(
  () => Boolean(centerStore.error),
  (failed) => {
    if (failed) toastStore.warning(t('app.notificationCenter.summaryFailed'))
  },
  { immediate: true },
)
watch(
  () => centerStore.version,
  (next, previous) => {
    if (previous && next !== previous && loadedOnce.value) updatesAvailable.value = true
  },
)
watch(drawerOpen, (open) => {
  if (!open) {
    detailLoading.value = false
    detailSequence += 1
    detailController?.abort()
    detailController = undefined
  }
})

onMounted(() => {
  void loadNotifications()
  const viewport = listShell.value?.querySelector('.vl-table-wrapper')
  if (viewport && typeof ResizeObserver !== 'undefined') {
    resizeObserver = new ResizeObserver(checkLoadMore)
    resizeObserver.observe(viewport)
  }
})
onBeforeUnmount(() => {
  disposed = true
  resizeObserver?.disconnect()
  listSequence += 1
  detailSequence += 1
  listController?.abort()
  detailController?.abort()
})
</script>

<template>
  <div
    class="notification-center"
    data-page="notification-center"
    data-veydeck-app="notification-center"
    data-ui="notification-center-app"
  >
    <div class="toolbar" data-slot="toolbar">
      <div class="toolbar-filters">
        <VeyFormItem
          :label="t('app.notificationCenter.filters.readState')"
          for="notification-read-filter"
        >
          <VeySelect
            id="notification-read-filter"
            v-model="readFilter"
            name="notificationReadFilter"
            :aria-label="t('app.notificationCenter.filters.readState')"
            :options="readOptions"
          />
        </VeyFormItem>
        <VeyFormItem :label="t('common.search')" for="notification-keyword">
          <VeyInput
            id="notification-keyword"
            v-model="keyword"
            name="notificationKeyword"
            :aria-label="t('common.search')"
            :maxlength="100"
            :placeholder="t('app.notificationCenter.searchPlaceholder')"
            @keyup.enter="applyFilters"
          />
        </VeyFormItem>
      </div>
      <div class="toolbar-actions" data-slot="primary-actions">
        <VeyButton @click="filtersExpanded = !filtersExpanded">
          {{
            filtersExpanded
              ? t('app.notificationCenter.hideFilters')
              : t('app.notificationCenter.moreFilters')
          }}
        </VeyButton>
        <VeyButton
          type="primary"
          :disabled="mutating"
          data-ui="search-notifications"
          @click="applyFilters"
        >
          {{ t('common.search') }}
        </VeyButton>
        <VeyButton
          data-ui="mark-all-read"
          :disabled="busy || archiveScope !== 'active' || centerStore.unreadCount === 0"
          :loading="readAllPending"
          @click="markAllRead"
        >
          {{ t('app.notificationCenter.markAllRead') }}
        </VeyButton>
      </div>
    </div>

    <div v-if="filtersExpanded" class="advanced-filters" data-slot="advanced-filters">
      <VeyFormItem
        :label="t('app.notificationCenter.filters.archiveScope')"
        for="notification-archive-filter"
      >
        <VeySelect
          id="notification-archive-filter"
          :model-value="archiveScope"
          :disabled="mutating"
          @update:model-value="(value) => changeScope(value as NotificationArchiveScope)"
          name="notificationArchiveScope"
          :aria-label="t('app.notificationCenter.filters.archiveScope')"
          :options="archiveOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        :label="t('app.notificationCenter.filters.category')"
        for="notification-category-filter"
      >
        <VeySelect
          id="notification-category-filter"
          v-model="category"
          name="notificationCategory"
          :aria-label="t('app.notificationCenter.filters.category')"
          :options="categoryOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        :label="t('app.notificationCenter.filters.attentionLevel')"
        for="notification-attention-level-filter"
      >
        <VeySelect
          id="notification-attention-level-filter"
          v-model="attentionLevel"
          name="notificationAttentionLevel"
          :aria-label="t('app.notificationCenter.filters.attentionLevel')"
          :options="attentionLevelOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        :label="t('app.notificationCenter.filters.module')"
        for="notification-module-filter"
      >
        <VeySelect
          id="notification-module-filter"
          v-model="module"
          name="notificationModule"
          :aria-label="t('app.notificationCenter.filters.module')"
          :options="moduleOptions"
        />
      </VeyFormItem>
      <VeyFormItem class="time-range-filter" :label="t('app.notificationCenter.filters.timeRange')">
        <VeyDateTimeRangePicker
          v-model="createdRange"
          data-slot="created-time-range"
          :locale="locale"
        />
      </VeyFormItem>
    </div>

    <ApplicationConfirmationDialog
      v-bind="confirmationState"
      @confirm="handleConfirmationResponse(true)"
      @cancel="handleConfirmationResponse(false)"
    />
    <div
      ref="listShell"
      class="table-shell"
      data-slot="notification-list"
      @scroll.capture="checkLoadMore"
    >
      <VeyTable
        :selected-row-keys="selectedIds"
        :inert="mutating"
        @update:selected-row-keys="
          (ids) => {
            if (!mutating) selectedIds = ids.map(String)
          }
        "
        :data="items"
        :columns="tableColumns"
        row-key="notificationId"
        selectable
        :select-all-label="t('app.notificationCenter.selection.all')"
        :select-row-label="selectionRowLabel"
        border
        data-ui="notification-table"
      >
        <template #time="{ row }: { row: NotificationSummary }">
          <span class="time-cell">{{ formatDateTime(row.createdAt) }}</span>
        </template>
        <template #attentionLevel="{ row }: { row: NotificationSummary }">
          <VeyTag :type="attentionLevelTagType(row.attentionLevel)" size="small">
            {{ t(`app.notificationCenter.attentionLevel.${row.attentionLevel}`) }}
          </VeyTag>
        </template>
        <template #outcome="{ row }: { row: NotificationSummary }">
          <VeyTag v-if="row.outcome" :type="outcomeTagType(row.outcome)" size="small">
            {{ t(`app.notificationCenter.outcome.${row.outcome}`) }}
          </VeyTag>
          <span v-else class="empty-value" data-slot="outcome-empty">{{ emptyValue }}</span>
        </template>
        <template #content="{ row }: { row: NotificationSummary }">
          <button
            class="content-button"
            :disabled="busy || !row.capabilities.canViewDetails"
            :class="{ 'is-read': Boolean(row.readAt) }"
            type="button"
            :aria-label="`${notificationTitle(row.code)} · ${row.readAt ? t('app.notificationCenter.readLabel') : t('app.notificationCenter.unreadLabel')}`"
            @click="openDetail(row)"
          >
            <strong>{{ notificationTitle(row.code) }}</strong>
          </button>
        </template>
        <template #target="{ row }: { row: NotificationSummary }">
          <span class="target-cell">{{ targetText(row) }}</span>
        </template>
        <template #actions="{ row }: { row: NotificationSummary }">
          <VeyActionMenu :actions="rowActions(row)" :disabled="busy" :label="t('common.actions')" />
        </template>
        <template #empty>
          <VeyButton v-if="loadError" data-ui="retry-list" @click="applyFilters">{{
            t('common.retry')
          }}</VeyButton>
          <VeyEmpty v-else-if="!initialLoading" :description="emptyDescription" />
        </template>
      </VeyTable>
      <VeyLoading :loading="initialLoading" cover />
    </div>

    <div class="footer" data-slot="footer">
      <VeySelectionBar
        v-if="selectedIds.length"
        class="selection-bar"
        :count="selectedIds.length"
        :label="t('app.notificationCenter.selection.selected')"
        :clear-label="t('app.notificationCenter.selection.clear')"
        :aria-label="t('app.notificationCenter.selection.summary', { count: selectedIds.length })"
        data-slot="batch-actions"
        :clear-disabled="busy"
        @clear="selectedIds = []"
      >
        <VeyButton
          data-ui="batch-archive"
          :disabled="busy || !canBatch"
          :loading="batchPending"
          @click="updateSelectedArchiveState"
        >
          {{
            archiveScope === 'active'
              ? t('app.notificationCenter.archiveSelected')
              : t('app.notificationCenter.restoreSelected')
          }}
        </VeyButton>
      </VeySelectionBar>

      <span v-else class="list-summary">{{
        t('app.notificationCenter.loadedCount', { count: items.length })
      }}</span>
      <span role="status" data-slot="progress">
        <span v-if="loadingMore" data-slot="load-more">{{
          t('app.notificationCenter.loadingMore')
        }}</span>
        <VeyButton v-else-if="loadMoreError" data-ui="retry-load-more" @click="loadMore">{{
          t('common.retry')
        }}</VeyButton>
      </span>
      <VeyButton
        :disabled="busy"
        :loading="refreshing"
        :data-ui="updatesAvailable ? 'notification-updates' : 'refresh-list'"
        @click="refreshUpdates"
      >
        {{ t(updatesAvailable ? 'app.notificationCenter.updatesAvailable' : 'common.refresh') }}
      </VeyButton>
    </div>

    <VeyDrawer
      v-model="drawerOpen"
      :title="t('app.notificationCenter.details')"
      width="min(560px, 92vw)"
      data-ui="notification-detail-drawer"
    >
      <div v-if="detail" class="detail-content" data-slot="notification-detail">
        <h3>{{ notificationTitle(detail.code) }}</h3>
        <VeyDescriptions :items="detailItems" :column="2" border />
      </div>
      <div v-else-if="detailLoading" class="detail-state" data-slot="detail-loading">
        <VeyLoading loading cover />
      </div>
      <div v-else-if="detailError && retryItem" class="detail-state">
        <VeyButton data-ui="retry-detail" @click="openDetail(retryItem)">{{
          t('common.retry')
        }}</VeyButton>
      </div>
      <template #footer>
        <VeyButton
          v-if="
            detail?.action &&
            detail.capabilities.canOpenTarget &&
            detail.action.appId !== 'operation-log' &&
            detail.operationEventId
          "
          data-ui="open-event"
          @click="openEvent(detail)"
        >
          {{ t('app.notificationCenter.viewOperationLog') }}
        </VeyButton>
        <VeyButton
          v-if="detail?.action && detail.capabilities.canOpenTarget"
          data-ui="open-target"
          type="primary"
          @click="openTarget(detail)"
        >
          {{ t(detail.action.labelKey) }}
        </VeyButton>
      </template>
    </VeyDrawer>
  </div>
</template>

<style scoped>
.detail-state {
  position: relative;
  height: 100%;
  display: grid;
  place-items: center;
}
.notification-center {
  container-type: inline-size;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3);
  box-sizing: border-box;
  background: var(--vdl-bg-canvas);
  overflow: hidden;
}

.toolbar,
.toolbar-filters,
.toolbar-actions,
.advanced-filters,
.selection-bar,
.footer,
.state-cell {
  display: flex;
  align-items: end;
  gap: var(--vdl-space-3);
}

.toolbar {
  align-items: flex-end;
  justify-content: space-between;
  flex: 0 0 auto;
}

.toolbar-filters {
  align-items: flex-end;
  flex: 1 1 420px;
  min-width: 0;
}

.toolbar-filters :deep(.vl-form-item) {
  margin-bottom: 0;
}

.toolbar-filters :deep(.vl-form-item:first-child) {
  flex: 0 0 150px;
}

.toolbar-filters :deep(.vl-form-item:last-child) {
  flex: 1 1 280px;
  max-width: 460px;
}

.toolbar-actions {
  align-self: flex-end;
  align-items: center;
  justify-content: flex-end;
  flex: 0 0 auto;
}

.advanced-filters {
  align-items: end;
  flex-wrap: wrap;
  padding: var(--vdl-space-3);
  border: 1px solid var(--vdl-border-subtle);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-panel);
}

.advanced-filters :deep(.vl-form-item) {
  flex: 1 1 150px;
  min-width: 140px;
  max-width: 220px;
  margin-bottom: 0;
}

.advanced-filters :deep(.time-range-filter) {
  flex-basis: 320px;
  max-width: none;
}

.table-shell {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-2);
  flex: 1 1 auto;
  min-height: 0;
  overflow: hidden;
  border-radius: var(--vdl-radius-md);
}

.selection-bar {
  flex: 0 0 auto;
}

.table-shell :deep(.vl-table-container) {
  flex: 1 1 auto;
  height: auto;
  min-height: 0;
}

.time-cell {
  font-family: var(--vdl-font-mono);
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-secondary);
  white-space: nowrap;
}

.content-button {
  width: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--vdl-space-1);
  padding: 0;
  color: var(--vdl-text-primary);
  border: 0;
  background: transparent;
  text-align: center;
  cursor: pointer;
}

.content-button.is-read {
  color: var(--vdl-text-muted);
}

.content-button.is-read strong {
  font-weight: 500;
}

.content-button span,
.target-cell {
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-body-sm);
}

.target-cell {
  word-break: break-word;
}

.empty-value {
  color: var(--vdl-text-muted);
}

.footer {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-between;
  min-height: 50px;
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-caption);
}

.detail-content {
  container-type: inline-size;
}

.detail-content h3 {
  margin: 0 0 var(--vdl-space-4);
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-title);
}

.detail-content :deep(.vl-descriptions-content) {
  word-break: normal;
  overflow-wrap: anywhere;
}

/* 窄抽屉中两组固定宽度的标签会挤出内容，改为每行一项。 */
@container (max-width: 440px) {
  .detail-content :deep(.vl-descriptions-grid) {
    display: flex;
    flex-direction: column;
  }
}

@container (max-width: 760px) {
  .toolbar,
  .toolbar-filters,
  .toolbar-actions {
    width: 100%;
    flex-wrap: wrap;
  }

  .toolbar-actions {
    justify-content: flex-start;
  }

  .toolbar-filters :deep(.vl-form-item) {
    flex: 1 1 100%;
    max-width: none;
  }

  .advanced-filters :deep(.vl-form-item) {
    max-width: none;
  }
}
</style>
