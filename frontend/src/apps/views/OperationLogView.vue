<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type {
  OperationImpact,
  OperationItemStatus,
  OperationLogDetail,
  OperationLogItem,
  OperationLogQuery,
  OperationLogSummary,
  OperationModule,
  OperationOutcome,
} from '@/api/generated'
import { operationLogApi } from '@/api/modules/operation-log'
import { useToastStore } from '@/stores/toast'
import { useNodeStore } from '@/stores/node'
import {
  VeyButton,
  VeyDescriptions,
  VeyDialog,
  VeyEmpty,
  VeyFormItem,
  VeyInput,
  VeyLoading,
  VeyPagination,
  VeySelect,
  VeyTable,
  VeyTag,
} from '@/components/ui'
import type { VeyTableColumn } from '@/components/ui/VeyTable.vue'

const { t, te, locale } = useI18n()
const nodeStore = useNodeStore()
const toast = useToastStore()
const props = defineProps<{
  module?: OperationModule
  nodeId?: string
  embedded?: boolean
  payload?: Record<string, unknown>
}>()
const PAGE_SIZE = 20
const items = ref<OperationLogSummary[]>([])
const total = ref(0)
const totalPages = computed(() => Math.max(1, Math.ceil(total.value / PAGE_SIZE)))
const page = ref(1)
const initialLoading = ref(false)
const loaded = ref(false)
const initialFailed = ref(false)
let pollFailed = false
let nodesFailed = false
let disposed = false
const filtersExpanded = ref(false)
const detailOpen = ref(false)
const detail = ref<OperationLogDetail>()
const detailLoading = ref(false)
const detailId = ref('')
let listSequence = 0
let detailSequence = 0
let listController: AbortController | undefined
let detailController: AbortController | undefined
let pollTimer: number | undefined

const filters = reactive({
  range: '24h',
  outcome: '' as OperationOutcome | '',
  keyword: '',
  module: '' as OperationModule | '',
  impact: '' as OperationImpact | '',
  nodeId: '',
})

const applied = ref({ ...filters })
const filtered = computed(() => {
  const { keyword, outcome, module, impact, nodeId } = applied.value
  return Boolean(keyword.trim() || outcome || module || impact || nodeId)
})

const columns = computed<VeyTableColumn[]>(() => [
  { label: t('app.operationLog.columns.index'), width: 72, slot: 'index', align: 'center' },
  { label: t('app.operationLog.columns.time'), width: 190, slot: 'time', align: 'center' },
  { label: t('app.operationLog.columns.impact'), width: 100, slot: 'impact', align: 'center' },
  { label: t('app.operationLog.columns.actor'), minWidth: 160, slot: 'actor' },
  { label: t('app.operationLog.columns.originNode'), minWidth: 150, slot: 'originNode' },
  {
    label: t('app.operationLog.columns.operation'),
    minWidth: 210,
    slot: 'operation',
    align: 'center',
  },
  { label: t('app.operationLog.columns.outcome'), width: 110, slot: 'outcome', align: 'center' },
  { label: t('common.actions'), width: 90, slot: 'actions', align: 'center' },
])
const itemColumns = computed<VeyTableColumn[]>(() => [
  { label: t('app.operationLog.items.sequence'), width: 64, prop: 'sequence', align: 'center' },
  { label: t('app.operationLog.items.source'), minWidth: 210, slot: 'itemSource' },
  { label: t('app.operationLog.items.destination'), minWidth: 210, slot: 'itemDestination' },
  { label: t('app.operationLog.items.status'), width: 104, slot: 'itemStatus', align: 'center' },
  { label: t('app.operationLog.items.errorSummary'), minWidth: 180, slot: 'itemError' },
])

const rangeOptions = computed(() => [
  { label: t('app.operationLog.ranges.hour'), value: '1h' },
  { label: t('app.operationLog.ranges.day'), value: '24h' },
  { label: t('app.operationLog.ranges.week'), value: '7d' },
])
const outcomeOptions = computed(() => [
  { label: t('app.operationLog.allOutcomes'), value: '' },
  ...(['success', 'failure', 'partial', 'canceled', 'timedOut'] as OperationOutcome[]).map(
    (value) => ({ label: label('outcomes', value), value }),
  ),
])
const moduleOptions = computed(() => [
  { label: t('app.operationLog.allModules'), value: '' },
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
  ).map((value) => ({ label: label('modules', value), value })),
])
const impactOptions = computed(() => [
  { label: t('app.operationLog.allImpacts'), value: '' },
  ...(['info', 'warning', 'error'] as OperationImpact[]).map((value) => ({
    label: label('impacts', value),
    value,
  })),
])
const nodeOptions = computed(() => [
  { label: t('app.operationLog.allNodes'), value: '' },
  ...nodeStore.nodes.map((node) => ({ label: node.name || node.id, value: node.id })),
])
const detailItems = computed(() => {
  if (!detail.value) return []
  const value = detail.value
  return [
    { label: t('app.operationLog.columns.time'), value: formatTime(value.occurredAt) },
    { label: t('app.operationLog.columns.operation'), value: eventLabel(value) },
    { label: t('app.operationLog.columns.actor'), value: actorLabel(value.actor) },
    { label: t('app.operationLog.columns.originNode'), value: originNodeLabel(value) },
    ...(value.clientIp
      ? [{ label: t('app.operationLog.detail.clientIp'), value: value.clientIp }]
      : []),
    { label: t('app.operationLog.columns.outcome'), value: label('outcomes', value.outcome) },
    ...(value.target?.displayName
      ? [{ label: t('app.operationLog.columns.target'), value: value.target.displayName }]
      : []),
    ...(value.target
      ? [
          { label: t('app.operationLog.detail.targetKind'), value: value.target.kind },
          { label: t('app.operationLog.detail.targetId'), value: value.target.id },
        ]
      : []),
    { label: t('app.operationLog.detail.traceId'), value: value.traceId },
    ...(value.taskId ? [{ label: t('app.operationLog.detail.taskId'), value: value.taskId }] : []),
    ...(value.requestMethod
      ? [
          {
            label: t('app.operationLog.detail.request'),
            value: `${value.requestMethod} ${value.routeTemplate ?? ''}`.trim(),
          },
        ]
      : []),
    ...(value.errorCode
      ? [{ label: t('app.operationLog.detail.errorCode'), value: value.errorCode }]
      : []),
    ...(value.errorSummary
      ? [{ label: t('app.operationLog.detail.errorSummary'), value: value.errorSummary }]
      : []),
  ]
})
const parameterItems = computed(() => {
  if (!detail.value) return []
  const value = detail.value
  const parameters = value.parameters
  const hasNodeId = Object.prototype.hasOwnProperty.call(parameters, 'nodeId')
  return Object.entries(parameters).flatMap(([key, parameterValue]) => {
    if (key === 'nodeName') {
      if (hasNodeId) return []
      return [
        {
          label: t('app.operationLog.detail.node'),
          value: nodeDisplayName(value, undefined, parameterValue),
        },
      ]
    }
    if (key === 'nodeId') {
      return [
        {
          label: t('app.operationLog.detail.node'),
          value: nodeDisplayName(value, parameterValue, parameters.nodeName),
        },
      ]
    }
    return [{ label: key, value: String(parameterValue) }]
  })
})

function label(group: string, value: string) {
  const key = `app.operationLog.${group}.${value}`
  return te(key) ? t(key) : value
}
function eventLabel(value: Pick<OperationLogSummary, 'eventCode' | 'eventLabel'>) {
  if (value.eventLabel) {
    return locale.value === 'en' ? value.eventLabel.enUs : value.eventLabel.zhCn
  }
  const key = `app.operationLog.events.${value.eventCode}`
  return te(key) ? t(key) : value.eventCode.replaceAll('_', ' ')
}
function actorLabel(actor: OperationLogSummary['actor']) {
  if (actor.kind === 'anonymous') return t('app.operationLog.actorKinds.anonymous')
  if (actor.kind === 'system') return t('app.operationLog.actorKinds.system')
  return actor.displayName
}
function actorText(value: OperationLogSummary) {
  const actor = actorLabel(value.actor)
  return value.clientIp ? `${actor} (${value.clientIp})` : actor
}
function originNodeLabel(value: OperationLogSummary) {
  if (value.origin.kind === 'master') return t('app.operationLog.origins.master')
  if (value.origin.nodeId === 'local') return t('app.operationLog.detail.localNode')
  return value.origin.nodeName?.trim() || value.origin.nodeId || t('app.operationLog.origins.agent')
}
function nodeDisplayName(
  value: OperationLogDetail,
  rawNodeId: string | number | boolean | undefined,
  rawNodeName: string | number | boolean | undefined,
) {
  const nodeId = rawNodeId === undefined ? undefined : String(rawNodeId)
  const parameterNodeName = rawNodeName === undefined ? '' : String(rawNodeName).trim()
  if (nodeId === 'local' || (!nodeId && parameterNodeName === 'local')) {
    return t('app.operationLog.detail.localNode')
  }
  if (parameterNodeName) return parameterNodeName
  if (nodeId && value.origin.nodeId === nodeId && value.origin.nodeName?.trim()) {
    return value.origin.nodeName
  }
  if (
    nodeId &&
    value.target?.kind === 'node' &&
    value.target.id === nodeId &&
    value.target.displayName?.trim()
  ) {
    return value.target.displayName
  }
  return nodeId ?? ''
}
function formatTime(value: string) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  const pad = (part: number) => String(part).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`
}
function rangeStart(range: string) {
  const hours = range === '1h' ? 1 : range === '7d' ? 168 : 24
  return new Date(Date.now() - hours * 60 * 60 * 1000).toISOString()
}
function buildQuery(criteria: typeof filters, requestedPage: number): OperationLogQuery {
  return {
    page: requestedPage,
    pageSize: PAGE_SIZE,
    occurredFrom: rangeStart(criteria.range),
    occurredTo: new Date().toISOString(),
    outcomes: criteria.outcome ? [criteria.outcome] : undefined,
    modules: props.module ? [props.module] : criteria.module ? [criteria.module] : undefined,
    nodeIds: props.nodeId ? [props.nodeId] : criteria.nodeId ? [criteria.nodeId] : undefined,
    impacts: criteria.impact ? [criteria.impact] : undefined,
    keyword: criteria.keyword.trim() || undefined,
  }
}

/** 上一轮结束后再计时，避免慢请求被下一次轮询中止。 */
function schedulePoll() {
  pollTimer = window.setTimeout(() => {
    if (document.hidden) schedulePoll()
    else void load(page.value, applied.value, true)
  }, 30_000)
}

/** 成功后一起提交数据、页码与条件，翻页和轮询均不读取尚未提交的输入。 */
async function load(
  requestedPage = page.value,
  criteria = applied.value,
  silent = false,
): Promise<void> {
  window.clearTimeout(pollTimer)
  const sequence = ++listSequence
  listController?.abort()
  listController = new AbortController()
  initialLoading.value = !loaded.value
  initialFailed.value = false
  try {
    const response = await operationLogApi.query(
      buildQuery(criteria, requestedPage),
      listController.signal,
    )
    if (sequence !== listSequence) return
    if (!response.success || !response.data) throw new Error(response.message)
    const lastPage = Math.max(1, Math.ceil(response.data.total / PAGE_SIZE))
    if (requestedPage > lastPage) return load(lastPage, criteria, silent)
    page.value = response.data.page
    applied.value = criteria
    items.value = response.data.items
    total.value = response.data.total
    loaded.value = true
    pollFailed = false
  } catch (error) {
    if (sequence !== listSequence) return
    initialFailed.value = !loaded.value
    if (!silent || !pollFailed) {
      const fallback = t(
        loaded.value ? 'app.operationLog.refreshFailed' : 'app.operationLog.loadFailed',
      )
      toast.error(error instanceof Error && error.message ? error.message : fallback)
    }
    pollFailed = true
  } finally {
    if (sequence === listSequence) {
      initialLoading.value = false
      schedulePoll()
    }
  }
}
/** 节点筛选选项失败不影响事件查询，用户再次查询时重试。 */
async function refreshNodes() {
  const result = await nodeStore.refreshNodes().catch(() => false)
  if (disposed || result === undefined) return
  nodesFailed = !result
  if (nodesFailed) toast.error(t('app.operationLog.nodesFailed'))
}
function applyFilters() {
  if (nodesFailed) void refreshNodes()
  void load(1, { ...filters })
}
async function openDetailById(eventId: string) {
  const sequence = ++detailSequence
  detailController?.abort()
  detailController = new AbortController()
  detailOpen.value = true
  detail.value = undefined
  detailId.value = eventId
  detailLoading.value = true
  try {
    const response = await operationLogApi.detail(eventId, detailController.signal)
    if (sequence !== detailSequence) return
    if (!response.success || !response.data) throw new Error(response.message)
    detail.value = response.data
  } catch (error) {
    if (
      sequence !== detailSequence ||
      (error instanceof DOMException && error.name === 'AbortError')
    )
      return
    toast.error(
      error instanceof Error && error.message
        ? error.message
        : t('app.operationLog.detail.loadFailed'),
    )
  } finally {
    if (sequence === detailSequence) detailLoading.value = false
  }
}
async function openDetail(row: OperationLogSummary) {
  await openDetailById(row.eventId)
}
function closeDetail() {
  detailOpen.value = false
  detailSequence += 1
  detailController?.abort()
  detailController = undefined
  detailLoading.value = false
}
function impactTag(value: OperationImpact) {
  return value === 'error' ? 'danger' : value === 'warning' ? 'warning' : 'info'
}
function outcomeTag(value: OperationOutcome) {
  return value === 'failure' || value === 'timedOut'
    ? 'danger'
    : value === 'partial'
      ? 'warning'
      : value === 'success'
        ? 'success'
        : 'info'
}
function itemStatusTag(value: OperationItemStatus): 'success' | 'info' | 'warning' | 'danger' {
  if (value === 'succeeded') return 'success'
  if (value === 'failed') return 'danger'
  if (value === 'canceled') return 'warning'
  return 'info'
}
function itemPath(item: OperationLogItem['source']) {
  return item.displayName ?? item.id
}
watch(
  () => props.payload,
  (payload) => {
    const eventId = payload?.eventId
    if (typeof eventId === 'string' && eventId.trim()) void openDetailById(eventId)
  },
  { immediate: true },
)
onMounted(() => {
  void refreshNodes()
  void load()
})
onBeforeUnmount(() => {
  disposed = true
  listSequence++
  detailSequence++
  listController?.abort()
  detailController?.abort()
  if (pollTimer) window.clearInterval(pollTimer)
})
</script>

<template>
  <div
    class="operation-log"
    :class="{ embedded: props.embedded }"
    data-page="operation-log"
    data-veydeck-app="operation-log"
  >
    <div class="toolbar" data-ui="toolbar" data-slot="controls">
      <VeyFormItem
        v-if="!props.embedded"
        class="filter-select"
        :label="t('app.operationLog.timeRange')"
        for="operation-log-range"
      >
        <VeySelect
          id="operation-log-range"
          v-model="filters.range"
          name="operationLogRange"
          :options="rangeOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        v-if="!props.embedded"
        class="filter-select"
        :label="t('app.operationLog.outcome')"
        for="operation-log-outcome"
      >
        <VeySelect
          id="operation-log-outcome"
          v-model="filters.outcome"
          name="operationLogOutcome"
          :options="outcomeOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        class="search"
        :label="t('app.operationLog.keyword')"
        for="operation-log-keyword"
      >
        <VeyInput
          id="operation-log-keyword"
          v-model="filters.keyword"
          name="operationLogKeyword"
          :aria-label="t('app.operationLog.keyword')"
          @keyup.enter="applyFilters"
        />
      </VeyFormItem>
      <div class="toolbar-actions" data-ui="toolbar-actions" data-slot="actions">
        <VeyButton
          :aria-expanded="filtersExpanded"
          aria-controls="operation-log-advanced-filters"
          @click="filtersExpanded = !filtersExpanded"
          >{{
            t(filtersExpanded ? 'app.operationLog.collapseFilters' : 'app.operationLog.moreFilters')
          }}</VeyButton
        >
        <VeyButton type="primary" @click="applyFilters">{{
          t('app.operationLog.query')
        }}</VeyButton>
      </div>
    </div>

    <div
      v-if="filtersExpanded"
      id="operation-log-advanced-filters"
      class="advanced-filters"
      data-ui="filters"
      data-slot="controls"
    >
      <VeyFormItem
        v-if="props.embedded"
        class="filter-select"
        :label="t('app.operationLog.timeRange')"
        for="operation-log-range"
      >
        <VeySelect
          id="operation-log-range"
          v-model="filters.range"
          name="operationLogRange"
          :options="rangeOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        v-if="props.embedded"
        class="filter-select"
        :label="t('app.operationLog.outcome')"
        for="operation-log-outcome"
      >
        <VeySelect
          id="operation-log-outcome"
          v-model="filters.outcome"
          name="operationLogOutcome"
          :options="outcomeOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        v-if="!props.module"
        class="filter-select"
        :label="t('app.operationLog.module')"
        for="operation-log-module"
      >
        <VeySelect
          id="operation-log-module"
          v-model="filters.module"
          name="operationLogModule"
          :options="moduleOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        v-if="!props.nodeId"
        class="filter-select"
        :label="t('app.operationLog.node')"
        for="operation-log-node"
      >
        <VeySelect
          id="operation-log-node"
          v-model="filters.nodeId"
          name="operationLogNode"
          :options="nodeOptions"
          data-ui="node-filter"
        />
      </VeyFormItem>
      <VeyFormItem
        class="filter-select"
        :label="t('app.operationLog.impact')"
        for="operation-log-impact"
      >
        <VeySelect
          id="operation-log-impact"
          v-model="filters.impact"
          name="operationLogImpact"
          :options="impactOptions"
        />
      </VeyFormItem>
    </div>

    <div class="table-shell" data-ui="table" data-slot="content">
      <VeyTable v-if="items.length" :data="items" :columns="columns" row-key="eventId" border>
        <template #index="{ index }: { index: number }">
          {{ (page - 1) * PAGE_SIZE + index + 1 }}
        </template>
        <template #time="{ row }: { row: OperationLogSummary }">{{
          formatTime(row.occurredAt)
        }}</template>
        <template #impact="{ row }: { row: OperationLogSummary }"
          ><VeyTag :type="impactTag(row.impact)">{{
            label('impacts', row.impact)
          }}</VeyTag></template
        >
        <template #actor="{ row }: { row: OperationLogSummary }">
          <strong>{{ actorText(row) }}</strong>
        </template>
        <template #originNode="{ row }: { row: OperationLogSummary }">
          <span data-ui="origin-node">{{ originNodeLabel(row) }}</span>
        </template>
        <template #operation="{ row }: { row: OperationLogSummary }">{{
          eventLabel(row)
        }}</template>
        <template #outcome="{ row }: { row: OperationLogSummary }"
          ><VeyTag :type="outcomeTag(row.outcome)">{{
            label('outcomes', row.outcome)
          }}</VeyTag></template
        >
        <template #actions="{ row }: { row: OperationLogSummary }"
          ><VeyButton
            size="small"
            :disabled="!row.capabilities.canViewDetails"
            @click="openDetail(row)"
            >{{ t('common.details') }}</VeyButton
          ></template
        >
      </VeyTable>
      <div v-else-if="!initialLoading" class="centered" data-slot="empty">
        <VeyButton v-if="initialFailed" data-ui="retry-list" @click="applyFilters">{{
          t('common.retry')
        }}</VeyButton>
        <VeyEmpty
          v-else
          :description="t(filtered ? 'app.operationLog.noMatches' : 'app.operationLog.empty')"
        />
      </div>
      <VeyLoading :loading="initialLoading" cover />
    </div>
    <VeyPagination
      v-if="total > PAGE_SIZE"
      :current-page="page"
      :total-pages="totalPages"
      data-ui="pagination"
      @page-change="(value) => load(value)"
    />

    <VeyDialog
      :visible="detailOpen"
      data-ui="detail"
      :title="t('app.operationLog.detail.title')"
      width="min(1120px, 92vw)"
      @close="closeDetail"
    >
      <div class="detail-content" data-slot="detail">
        <div v-if="!detail && !detailLoading" class="centered">
          <VeyButton data-ui="retry-detail" @click="openDetailById(detailId)">{{
            t('common.retry')
          }}</VeyButton>
        </div>
        <template v-if="detail">
          <VeyDescriptions :items="detailItems" :column="2" border />
          <VeyDescriptions
            v-if="parameterItems.length"
            class="parameter-descriptions"
            :items="parameterItems"
            :column="2"
            border
            data-ui="parameters"
          />
          <div v-if="detail.items.length" class="operation-items" data-slot="operation-items">
            <h3>{{ t('app.operationLog.items.title') }}</h3>
            <VeyTable
              class="operation-items-table"
              :data="detail.items"
              :columns="itemColumns"
              border
              data-ui="operation-log-items"
            >
              <template #itemSource="{ row }: { row: OperationLogItem }">
                <span class="item-path">{{ itemPath(row.source) }}</span>
              </template>
              <template #itemDestination="{ row }: { row: OperationLogItem }">
                <span class="item-path">{{
                  row.destination ? itemPath(row.destination) : t('common.none')
                }}</span>
              </template>
              <template #itemStatus="{ row }: { row: OperationLogItem }">
                <VeyTag :type="itemStatusTag(row.status)" size="small">
                  {{ t(`app.operationLog.items.statuses.${row.status}`) }}
                </VeyTag>
              </template>
              <template #itemError="{ row }: { row: OperationLogItem }">
                <span>{{ row.errorSummary ?? t('common.none') }}</span>
              </template>
            </VeyTable>
          </div>
        </template>
        <VeyLoading :loading="detailLoading" cover />
      </div>
    </VeyDialog>
  </div>
</template>

<style scoped>
.centered {
  height: 100%;
  display: grid;
  place-items: center;
}
.operation-log {
  container-type: inline-size;
  box-sizing: border-box;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3);
  background: var(--vdl-bg-canvas);
  color: var(--vdl-text-primary);
}
.operation-log.embedded {
  padding: var(--vdl-space-3) 0 0;
}
.operation-log.embedded .toolbar {
  flex-wrap: nowrap;
}
.operation-log.embedded .search {
  flex: 1 1 auto;
  inline-size: auto;
  min-inline-size: 180px;
}
.operation-log.embedded .toolbar-actions {
  flex-shrink: 0;
}
.toolbar,
.advanced-filters {
  display: flex;
  align-items: end;
  flex-wrap: wrap;
  gap: var(--vdl-space-2);
}
.search {
  flex: 0 1 260px;
  inline-size: 260px;
  max-inline-size: 100%;
}
.filter-select {
  flex: 0 0 200px;
  inline-size: 200px;
  max-inline-size: 100%;
}
.toolbar-actions {
  display: flex;
  align-items: flex-end;
  justify-content: flex-end;
  gap: var(--vdl-space-2);
  margin-block-end: var(--vdl-space-4);
  margin-inline-start: auto;
}
.advanced-filters {
  padding-block: var(--vdl-space-2);
  border-block: 1px solid var(--vdl-border-subtle);
}
.table-shell {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow: auto;
}
.detail-content {
  position: relative;
  min-height: 180px;
  display: grid;
  gap: var(--vdl-space-3);
}
.parameter-descriptions :deep(.vl-descriptions-label) {
  min-width: 0;
  white-space: normal;
  overflow-wrap: anywhere;
}
.operation-items h3 {
  margin: 0 0 var(--vdl-space-2);
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-body);
}
.operation-items-table {
  height: auto;
}
.item-path {
  font-family: var(--vdl-font-mono);
  overflow-wrap: anywhere;
}
small {
  display: block;
  color: var(--vdl-text-muted);
  margin-top: var(--vdl-space-1);
}
@container (max-width: 760px) {
  .toolbar > *,
  .advanced-filters > * {
    flex: 1 1 180px;
  }
  .operation-log.embedded .toolbar {
    flex-wrap: wrap;
  }
  .operation-log.embedded .toolbar-actions {
    flex-basis: 100%;
    margin-inline-start: 0;
  }
}
</style>
