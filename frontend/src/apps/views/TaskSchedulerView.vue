<script setup lang="ts">
/**
 * @file TaskSchedulerView.vue
 * @description 自定义计划任务列表及领域操作编排。
 */

import { computed, ref, watch, onBeforeUnmount } from 'vue'
import { useI18n } from 'vue-i18n'
import type {
  CreateScheduledTaskRequest,
  ScheduledTaskBatchAction,
  ScheduledTaskRun,
  ScheduledTaskSummary,
  UpdateScheduledTaskRequest,
} from '@/api/generated/scheduled-tasks'
import { useTaskScheduler } from '@/composables/useTaskScheduler'
import { useApplicationConfirmation } from '@/composables/useApplicationConfirmation'
import ApplicationConfirmationDialog from '@/components/layout/ApplicationConfirmationDialog.vue'
import { useWindowManagerStore } from '@/stores/window-manager'
import { useToastStore } from '@/stores/toast'
import {
  VeyActionMenu,
  VeyAlert,
  VeyButton,
  VeyCheckbox,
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
import ScheduledTaskDetailDrawer from './task-scheduler/ScheduledTaskDetailDrawer.vue'
import ScheduledTaskFormDialog, {
  type ScheduledTaskFormValue,
} from './task-scheduler/ScheduledTaskFormDialog.vue'

const props = defineProps<{
  windowId?: string
  isMaximized?: boolean
  payload?: Record<string, unknown>
}>()

const { t } = useI18n()
const notifications = useToastStore()
const { confirmationState, showConfirmation, handleConfirmationResponse } =
  useApplicationConfirmation()
const windowStore = useWindowManagerStore()
const scheduler = useTaskScheduler()
const selectedTaskIds = ref<string[]>([])
const formVisible = ref(false)
const formMode = ref<'create' | 'edit'>('create')
const editingTaskId = ref('')
const detailVisible = ref(false)
const detailTask = ref<ScheduledTaskSummary | null>(null)
const detailId = ref('')
const migrationVisible = ref(false)
const migrationTask = ref<ScheduledTaskSummary | null>(null)
const migrationTargetNodeId = ref('')
const batchVisible = ref(false)
const currentBatchId = ref('')

const dirty = ref(false)
const saving = computed(() =>
  scheduler.isActionPending(
    formMode.value === 'create' ? 'create' : 'update:' + editingTaskId.value,
  ),
)
watch(
  [dirty, saving],
  ([changed, busy]) => {
    if (!props.windowId) return
    windowStore.updateWindowRuntimeState(props.windowId, {
      dirty: changed,
      busy,
      allowsNodeSwitch: !changed && !busy,
      blockLevel: busy ? 'busy' : changed ? 'dirty' : 'open',
      blockReason: busy
        ? t('app.taskScheduler.messages.saving')
        : changed
          ? t('app.taskScheduler.messages.dirty')
          : '',
    })
  },
  { immediate: true },
)
/** 刷新浏览器时同样保护尚未提交的草稿。 */
const beforeUnload = (event: BeforeUnloadEvent) => {
  if (dirty.value || saving.value) event.preventDefault()
}
window.addEventListener('beforeunload', beforeUnload)
onBeforeUnmount(() => window.removeEventListener('beforeunload', beforeUnload))

const closeForm = async () => {
  if (saving.value || confirmationState.value.visible) return
  if (
    dirty.value &&
    !(await showConfirmation(
      t('app.taskScheduler.messages.discardPrompt'),
      t('app.taskScheduler.messages.dirty'),
      t('app.taskScheduler.messages.discard'),
      t('common.cancel'),
      'danger',
    ))
  )
    return
  formVisible.value = false
}

for (const state of [
  scheduler.nodesState,
  scheduler.listState,
  scheduler.detailState,
  scheduler.runsState,
  scheduler.outputState,
]) {
  watch(state, (value) => {
    const message = value.error || value.warning
    if (message) notifications.error(message)
  })
}
watch(scheduler.trackingFailed, (failed) => {
  if (failed) notifications.warning(t('app.taskScheduler.messages.pollFailed'))
})
watch(detailVisible, (visible) => {
  if (!visible) scheduler.clearDetail()
})
watch([scheduler.filters, scheduler.currentPage], () => {
  selectedTaskIds.value = []
  if (!formVisible.value && !detailVisible.value) scheduler.clearDetail()
})
const selectedTasks = computed(() =>
  scheduler.tasks.value.filter((task) => selectedTaskIds.value.includes(task.taskId)),
)
watch(scheduler.tasks, () => {
  selectedTaskIds.value = selectedTasks.value.map((task) => task.taskId)
})

/** 逐项列明目标，确认后再次比对当前任务版本和节点。 */
const targetLabel = (task: ScheduledTaskSummary) =>
  task.name + ' · ' + task.node.nodeName + ' (' + task.node.nodeId + ')'
const confirmTargets = async (
  action: ScheduledTaskBatchAction,
  targets: ScheduledTaskSummary[],
) => {
  const label = t(
    `app.taskScheduler.actions.${action === 'run' ? 'runNow' : action === 'remove' ? 'delete' : action}`,
  )
  const confirmed = await showConfirmation(
    [
      t('app.taskScheduler.impact.' + action, { count: targets.length }),
      ...targets.map(targetLabel),
    ].join('\n'),
    label,
    label,
    t('common.cancel'),
    action === 'remove' ? 'danger' : 'primary',
  )
  if (!confirmed) return false
  if (
    scheduler.criteriaPending.value ||
    !targets.every((target) =>
      scheduler.tasks.value.some(
        (item) =>
          item.taskId === target.taskId &&
          item.updatedAt === target.updatedAt &&
          item.desiredState === target.desiredState &&
          (action === 'run'
            ? item.capabilities.canRun
            : action === 'remove'
              ? item.capabilities.canRemove
              : item.capabilities.canChangeState) &&
          item.node.nodeId === target.node.nodeId &&
          item.name === target.name &&
          item.deployment.revision === target.deployment.revision,
      ),
    )
  ) {
    notifications.warning(t('app.taskScheduler.messages.targetsChanged'))
    return false
  }
  return true
}

interface TaskMenuAction {
  label: string
  icon: string
  className?: string
  handler: () => void
}

const nodeOptions = computed(() => [
  { value: '', label: t('app.taskScheduler.filters.allNodes') },
  ...scheduler.nodes.value
    .filter((node) => node.nodeId)
    .map((node) => ({
      value: node.nodeId,
      label: node.nodeId === 'local' ? t('app.taskScheduler.localNode') : node.name || node.nodeId,
    })),
])
const executionNodeOptions = computed(() => nodeOptions.value.filter((option) => option.value))
const migrationNodeOptions = computed(() =>
  executionNodeOptions.value.filter((option) => option.value !== migrationTask.value?.node.nodeId),
)
const enabledFilter = computed({
  get: () =>
    scheduler.filters.enabled === undefined
      ? ''
      : scheduler.filters.enabled
        ? 'enabled'
        : 'disabled',
  set: (value: string | number | null) => {
    scheduler.filters.enabled = value === '' ? undefined : value === 'enabled'
  },
})
const deploymentFilter = computed({
  get: () => scheduler.filters.deploymentStatus,
  set: (value: string | number | null) => {
    scheduler.filters.deploymentStatus = String(value ?? '')
  },
})
const totalPages = computed(() =>
  Math.max(1, Math.ceil(scheduler.total.value / scheduler.filters.pageSize)),
)
const hasFilters = computed(
  () =>
    Boolean(scheduler.filters.nodeId) ||
    Boolean(scheduler.filters.keyword.trim()) ||
    scheduler.filters.enabled !== undefined ||
    Boolean(scheduler.filters.deploymentStatus),
)
const allSelected = computed(
  () =>
    scheduler.tasks.value.length > 0 &&
    scheduler.tasks.value.every((task) => selectedTaskIds.value.includes(task.taskId)),
)
const currentBatch = computed(() =>
  currentBatchId.value ? scheduler.trackedBatches.value[currentBatchId.value] : undefined,
)

const taskColumns = computed<VeyTableColumn[]>(() => [
  { label: '', width: 48, align: 'center', slot: 'selection', headerSlot: 'selectionHeader' },
  { prop: 'name', label: t('app.taskScheduler.columns.name'), minWidth: 190, slot: 'name' },
  { prop: 'node', label: t('app.taskScheduler.columns.node'), minWidth: 130, slot: 'node' },
  {
    prop: 'schedule',
    label: t('app.taskScheduler.columns.schedule'),
    minWidth: 190,
    slot: 'schedule',
  },
  {
    prop: 'nextRun',
    label: t('app.taskScheduler.columns.nextRun'),
    minWidth: 165,
    slot: 'nextRun',
  },
  {
    prop: 'lastRun',
    label: t('app.taskScheduler.columns.lastResult'),
    width: 120,
    align: 'center',
    slot: 'lastRun',
  },
  {
    prop: 'deployment',
    label: t('app.taskScheduler.columns.deployment'),
    width: 130,
    align: 'center',
    slot: 'deployment',
  },
  {
    label: t('app.taskScheduler.columns.actions'),
    width: 110,
    align: 'center',
    slot: 'actions',
    fixed: 'right',
  },
])
const batchColumns = computed<VeyTableColumn[]>(() => [
  { prop: 'taskId', label: t('app.taskScheduler.batch.task'), minWidth: 240 },
  { prop: 'result', label: t('app.taskScheduler.batch.result'), minWidth: 180, slot: 'result' },
])

const formatTime = (value?: string) => (value ? new Date(value).toLocaleString() : '')
const statusLabel = (status: string) => t(`app.taskScheduler.status.${status}`)
const statusTag = (status?: string): 'success' | 'danger' | 'info' | 'warning' | 'default' => {
  if (status === 'succeeded' || status === 'ready') return 'success'
  if (status === 'failed' || status === 'timedOut') return 'danger'
  if (status === 'waitingForNode' || status === 'partial' || status === 'cancelled')
    return 'warning'
  if (
    status &&
    ['queued', 'starting', 'running', 'cancelling', 'pending', 'applying', 'migrating'].includes(
      status,
    )
  )
    return 'info'
  return 'default'
}
const nextRunText = (task: ScheduledTaskSummary) =>
  task.nextRun.status === 'scheduled' && task.nextRun.at
    ? formatTime(task.nextRun.at)
    : statusLabel(task.nextRun.status)

/** 手动刷新同时重试节点选项。 */
const refresh = () => Promise.all([scheduler.refreshTasks(), scheduler.refreshNodes()])
const resetFilters = () => {
  scheduler.filters.nodeId = ''
  scheduler.filters.keyword = ''
  scheduler.filters.enabled = undefined
  scheduler.filters.deploymentStatus = ''
}
const toggleAll = (checked: boolean) => {
  selectedTaskIds.value = checked ? scheduler.tasks.value.map((task) => task.taskId) : []
}
const toggleTask = (taskId: string, checked: boolean) => {
  selectedTaskIds.value = checked
    ? [...new Set([...selectedTaskIds.value, taskId])]
    : selectedTaskIds.value.filter((id) => id !== taskId)
}

const openCreate = () => {
  scheduler.clearDetail()
  formMode.value = 'create'
  editingTaskId.value = ''
  formVisible.value = true
}
const openEdit = async (task: ScheduledTaskSummary) => {
  scheduler.clearDetail()
  const detail = await scheduler.loadDetail(task.taskId)
  if (!detail) return
  formMode.value = 'edit'
  editingTaskId.value = task.taskId
  formVisible.value = true
}
const submitForm = async (value: ScheduledTaskFormValue) => {
  try {
    if (formMode.value === 'create') {
      const payload: CreateScheduledTaskRequest = value
      if (!(await scheduler.createTask(payload))) return
    } else {
      const payload: UpdateScheduledTaskRequest = {
        name: value.name,
        description: value.description,
        cronExpr: value.cronExpr,
        timeZone: value.timeZone,
        command: value.command,
        timeoutSeconds: value.timeoutSeconds,
        preventOverlap: value.preventOverlap,
      }
      if (!(await scheduler.updateTask(editingTaskId.value, payload))) return
    }
    formVisible.value = false
    notifications.success(t('app.taskScheduler.messages.saveAccepted'))
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.taskScheduler.messages.saveFailed'),
    )
  }
}

const setEnabled = async (task: ScheduledTaskSummary) => {
  if (!(await confirmTargets(task.desiredState === 'enabled' ? 'disable' : 'enable', [task])))
    return
  try {
    await scheduler.setTaskEnabled(task.taskId, task.desiredState !== 'enabled')
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.taskScheduler.messages.toggleFailed'),
    )
  }
}
const runNow = async (task: ScheduledTaskSummary) => {
  if (!(await confirmTargets('run', [task]))) return
  try {
    if (await scheduler.startRun(task.taskId)) {
      notifications.success(t('app.taskScheduler.messages.runAccepted'))
    }
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.taskScheduler.messages.runFailed'),
    )
  }
}
const removeTask = async (task: ScheduledTaskSummary) => {
  if (!(await confirmTargets('remove', [task]))) return
  try {
    if (await scheduler.removeTask(task.taskId)) {
      notifications.success(t('app.taskScheduler.messages.deleteAccepted'))
    }
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.taskScheduler.messages.deleteFailed'),
    )
  }
}
const openDetail = async (task: ScheduledTaskSummary) => {
  scheduler.clearDetail()
  detailId.value = task.taskId
  detailTask.value = task
  detailVisible.value = true
  await scheduler.loadDetail(task.taskId)
}
// 按通知中的定义 ID 直接读取详情，不受列表页码影响，也不覆盖进行中的编辑。
watch(
  () => props.payload,
  async (payload) => {
    const id = payload?.subjectId
    if (typeof id !== 'string' || !id || id === 'batch') return
    if (
      formVisible.value ||
      migrationVisible.value ||
      batchVisible.value ||
      confirmationState.value.visible
    ) {
      notifications.warning(t('app.notificationCenter.targetBusy'))
      return
    }
    scheduler.clearDetail()
    detailTask.value = null
    detailId.value = id
    detailVisible.value = true
    await scheduler.loadDetail(id)
  },
  { immediate: true },
)

const cancelRun = async (run: ScheduledTaskRun) => {
  try {
    await scheduler.cancelRun(run.taskId, run.runId)
    if (detailVisible.value && detailId.value === run.taskId)
      await scheduler.loadRuns(run.taskId, scheduler.runsPage.value)
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.taskScheduler.messages.cancelRunFailed'),
    )
  }
}
const openMigration = (task: ScheduledTaskSummary) => {
  migrationTask.value = task
  migrationTargetNodeId.value = ''
  migrationVisible.value = true
}
const submitMigration = async () => {
  if (!migrationTask.value || !migrationTargetNodeId.value) return
  try {
    if (
      await scheduler.migrateTask(migrationTask.value.taskId, {
        targetNodeId: migrationTargetNodeId.value,
      })
    ) {
      migrationVisible.value = false
      notifications.success(t('app.taskScheduler.messages.migrateAccepted'))
    }
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.taskScheduler.messages.migrateFailed'),
    )
  }
}

const rowActions = (task: ScheduledTaskSummary): TaskMenuAction[] => {
  const actions: TaskMenuAction[] = [
    {
      label: t('app.taskScheduler.actions.detail'),
      icon: 'info',
      handler: () => void openDetail(task),
    },
  ]
  if (task.capabilities.canUpdate)
    actions.push({
      label: t('app.taskScheduler.actions.edit'),
      icon: 'edit',
      handler: () => void openEdit(task),
    })
  if (task.capabilities.canChangeState)
    actions.push({
      label:
        task.desiredState === 'enabled'
          ? t('app.taskScheduler.actions.disable')
          : t('app.taskScheduler.actions.enable'),
      icon: task.desiredState === 'enabled' ? 'pause' : 'play',
      handler: () => void setEnabled(task),
    })
  if (task.capabilities.canRun)
    actions.push({
      label: t('app.taskScheduler.actions.runNow'),
      icon: 'play',
      handler: () => void runNow(task),
    })
  if (task.capabilities.canMigrate)
    actions.push({
      label: t('app.taskScheduler.actions.migrate'),
      icon: 'swap',
      handler: () => openMigration(task),
    })
  if (task.capabilities.canRemove)
    actions.push({
      label: t('app.taskScheduler.actions.delete'),
      icon: 'trash',
      className: 'is-danger',
      handler: () => void removeTask(task),
    })
  return actions
}

const runBatch = async (action: ScheduledTaskBatchAction) => {
  const targets = selectedTasks.value
  if (!targets.length || scheduler.criteriaPending.value) return
  if (!(await confirmTargets(action, targets))) return
  if (!targets.every((task) => selectedTaskIds.value.includes(task.taskId))) return
  try {
    const batch = await scheduler.createBatch({
      action,
      taskIds: targets.map((task) => task.taskId),
    })
    if (!batch) return
    currentBatchId.value = batch.batchId
    batchVisible.value = true
    selectedTaskIds.value = []
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.taskScheduler.messages.batchFailed'),
    )
  }
}
const batchActions = computed(() => [
  {
    label: t('app.taskScheduler.actions.batchEnable'),
    icon: 'play',
    disabled: selectedTasks.value.some((task) => !task.capabilities.canChangeState),
    handler: () => void runBatch('enable'),
  },
  {
    label: t('app.taskScheduler.actions.batchDisable'),
    icon: 'pause',
    disabled: selectedTasks.value.some((task) => !task.capabilities.canChangeState),
    handler: () => void runBatch('disable'),
  },
  {
    label: t('app.taskScheduler.actions.batchRun'),
    icon: 'play',
    disabled: selectedTasks.value.some((task) => !task.capabilities.canRun),
    handler: () => void runBatch('run'),
  },
  {
    label: t('app.taskScheduler.actions.batchDelete'),
    icon: 'trash',
    className: 'is-danger',
    disabled: selectedTasks.value.some((task) => !task.capabilities.canRemove),
    handler: () => void runBatch('remove'),
  },
])
</script>

<template>
  <div
    class="task-scheduler"
    data-veydeck-app="task-scheduler"
    data-page="scheduled-tasks"
    data-ui="scheduled-task-page"
    data-slot="content"
  >
    <div class="toolbar" data-ui="toolbar">
      <div class="toolbar-filters">
        <VeySelect
          id="scheduled-task-node-filter"
          v-model="scheduler.filters.nodeId"
          name="scheduledTaskNodeFilter"
          :aria-label="t('app.taskScheduler.filters.node')"
          class="filter-select"
          :options="nodeOptions"
        />
        <VeySelect
          id="scheduled-task-enabled-filter"
          v-model="enabledFilter"
          name="scheduledTaskEnabledFilter"
          :aria-label="t('app.taskScheduler.filters.state')"
          class="filter-select compact-filter"
          :options="[
            { value: '', label: t('app.taskScheduler.filters.allStates') },
            { value: 'enabled', label: t('app.taskScheduler.enabled') },
            { value: 'disabled', label: t('app.taskScheduler.disabled') },
          ]"
        />
        <VeySelect
          id="scheduled-task-deployment-filter"
          v-model="deploymentFilter"
          name="scheduledTaskDeploymentFilter"
          :aria-label="t('app.taskScheduler.filters.deployment')"
          class="filter-select compact-filter"
          :options="[
            { value: '', label: t('app.taskScheduler.filters.allDeployments') },
            { value: 'ready', label: statusLabel('ready') },
            { value: 'waitingForNode', label: statusLabel('waitingForNode') },
            { value: 'failed', label: statusLabel('failed') },
          ]"
        />
        <VeyInput
          id="scheduled-task-search"
          v-model="scheduler.filters.keyword"
          name="scheduledTaskSearch"
          :aria-label="t('app.taskScheduler.filters.search')"
          class="search-input"
          :placeholder="t('app.taskScheduler.filters.searchPlaceholder')"
        />
      </div>
      <div class="toolbar-actions">
        <VeyActionMenu
          :label="t('app.taskScheduler.actions.batch', { count: selectedTaskIds.length })"
          :actions="batchActions"
          :disabled="
            !selectedTaskIds.length ||
            scheduler.criteriaPending.value ||
            scheduler.isActionPending('batch')
          "
        />
        <VeyButton
          :loading="scheduler.listState.value.refreshing"
          :disabled="scheduler.listState.value.initialLoading"
          @click="refresh"
        >
          {{ t('common.refresh') }}
        </VeyButton>
        <VeyButton data-ui="create-task" type="primary" @click="openCreate">
          {{ t('app.taskScheduler.actions.create') }}
        </VeyButton>
      </div>
    </div>

    <div class="table-shell" data-ui="table">
      <VeyTable
        v-if="scheduler.tasks.value.length"
        :data="scheduler.tasks.value"
        :columns="taskColumns"
        row-key="taskId"
        border
      >
        <template #selectionHeader>
          <VeyCheckbox
            :disabled="scheduler.criteriaPending.value"
            id="scheduled-task-select-all"
            name="scheduledTaskSelectAll"
            :aria-label="t('app.taskScheduler.selection.all')"
            :model-value="allSelected"
            @update:model-value="toggleAll"
          />
        </template>
        <template #selection="{ row }: { row: ScheduledTaskSummary }">
          <VeyCheckbox
            :disabled="scheduler.criteriaPending.value"
            :id="`scheduled-task-select-${row.taskId}`"
            name="scheduledTaskSelection"
            :aria-label="t('app.taskScheduler.selection.task', { name: row.name })"
            :model-value="selectedTaskIds.includes(row.taskId)"
            @update:model-value="(checked) => toggleTask(row.taskId, checked)"
          />
        </template>
        <template #name="{ row }: { row: ScheduledTaskSummary }">
          <button class="task-name" type="button" @click="openDetail(row)">{{ row.name }}</button>
          <VeyTag :type="row.desiredState === 'enabled' ? 'success' : 'default'" size="small">
            {{
              row.desiredState === 'enabled'
                ? t('app.taskScheduler.enabled')
                : t('app.taskScheduler.disabled')
            }}
          </VeyTag>
        </template>
        <template #node="{ row }: { row: ScheduledTaskSummary }">
          {{ row.node.nodeName }}
        </template>
        <template #schedule="{ row }: { row: ScheduledTaskSummary }">
          <span class="schedule-summary">{{ row.schedule.summary }}</span>
        </template>
        <template #nextRun="{ row }: { row: ScheduledTaskSummary }">
          <span class="secondary-text">{{ nextRunText(row) }}</span>
        </template>
        <template #lastRun="{ row }: { row: ScheduledTaskSummary }">
          <VeyTag v-if="row.lastRun" :type="statusTag(row.lastRun.status)">
            {{ statusLabel(row.lastRun.status) }}
          </VeyTag>
          <span v-else class="secondary-text">{{ t('app.taskScheduler.status.neverRun') }}</span>
        </template>
        <template #deployment="{ row }: { row: ScheduledTaskSummary }">
          <VeyTag :type="statusTag(row.deployment.status)" :title="row.deployment.errorSummary">
            {{ statusLabel(row.deployment.status) }}
          </VeyTag>
        </template>
        <template #actions="{ row }: { row: ScheduledTaskSummary }">
          <VeyActionMenu
            :disabled="scheduler.criteriaPending.value"
            :label="t('app.taskScheduler.actions.menu')"
            :actions="rowActions(row)"
          />
        </template>
      </VeyTable>
      <div
        v-else-if="!scheduler.listState.value.initialLoading"
        class="empty-content"
        data-slot="empty"
      >
        <VeyButton
          v-if="scheduler.listState.value.error || scheduler.listState.value.warning"
          @click="scheduler.refreshTasks()"
        >
          {{ t('app.taskScheduler.actions.retry') }}
        </VeyButton>
        <VeyEmpty
          v-else
          :description="
            hasFilters ? t('app.taskScheduler.emptyFiltered') : t('app.taskScheduler.emptyInitial')
          "
        >
          <template #extra>
            <VeyButton v-if="hasFilters" @click="resetFilters">{{
              t('app.taskScheduler.filters.clear')
            }}</VeyButton>
            <VeyButton v-else type="primary" @click="openCreate">{{
              t('app.taskScheduler.actions.create')
            }}</VeyButton>
          </template>
        </VeyEmpty>
      </div>
      <VeyLoading :loading="scheduler.listState.value.initialLoading" cover />
    </div>

    <div class="pagination-row" data-slot="footer">
      <span class="secondary-text">
        {{ t('app.taskScheduler.pagination.total', { total: scheduler.total.value }) }}
      </span>
      <span class="secondary-text activity" role="status" data-slot="activity">{{
        t('app.taskScheduler.activity.summary', {
          operations: scheduler.activeOperations.value.length,
          runs: scheduler.activeRuns.value.length,
          batches: scheduler.activeBatches.value.length,
        })
      }}</span>
      <VeyPagination
        v-if="totalPages > 1"
        :inert="scheduler.criteriaPending.value"
        :current-page="scheduler.currentPage.value"
        :total-pages="totalPages"
        @page-change="scheduler.loadPage"
      />
    </div>

    <ScheduledTaskFormDialog
      :model-value="formVisible"
      @dirty="dirty = $event"
      @close="closeForm"
      :mode="formMode"
      :detail="formMode === 'edit' ? scheduler.detail.value : null"
      :default-node-id="scheduler.filters.nodeId || 'local'"
      :node-options="executionNodeOptions"
      :saving="saving"
      @submit="submitForm"
    />

    <ApplicationConfirmationDialog
      v-bind="confirmationState"
      @confirm="handleConfirmationResponse(true)"
      @cancel="handleConfirmationResponse(false)"
    />
    <ScheduledTaskDetailDrawer
      v-model="detailVisible"
      :task="scheduler.detail.value ?? detailTask"
      :detail="scheduler.detail.value"
      :detail-state="scheduler.detailState.value"
      :runs="scheduler.runs.value"
      :runs-total="scheduler.runsTotal.value"
      :runs-page="scheduler.runsPage.value"
      @retry-detail="scheduler.loadDetail(detailId)"
      @page="(page) => scheduler.loadRuns(detailId, page)"
      @clear-output="scheduler.clearOutput"
      :runs-state="scheduler.runsState.value"
      :output="scheduler.output.value"
      :output-state="scheduler.outputState.value"
      :is-cancel-pending="(runId) => scheduler.isActionPending(`cancel-run:${runId}`)"
      @output="(run, offset) => scheduler.loadOutput(run.taskId, run.runId, offset)"
      @cancel="cancelRun"
    />

    <VeyDialog
      :visible="migrationVisible"
      data-ui="migration-dialog"
      :title="t('app.taskScheduler.migration.title')"
      width="480px"
      @close="migrationVisible = false"
    >
      <p v-if="migrationTask" data-slot="source">{{ targetLabel(migrationTask) }}</p>
      <VeyAlert type="info" :title="t('app.taskScheduler.migration.notice')" show-icon />
      <VeyFormItem
        :label="t('app.taskScheduler.migration.targetNode')"
        for="scheduled-task-migration-node"
        required
      >
        <VeySelect
          id="scheduled-task-migration-node"
          v-model="migrationTargetNodeId"
          name="scheduledTaskMigrationNode"
          :options="migrationNodeOptions"
          :placeholder="t('app.taskScheduler.migration.placeholder')"
        />
      </VeyFormItem>
      <template #footer>
        <VeyButton @click="migrationVisible = false">{{ t('common.cancel') }}</VeyButton>
        <VeyButton
          type="primary"
          :disabled="!migrationTargetNodeId"
          :loading="
            migrationTask ? scheduler.isActionPending(`migrate:${migrationTask.taskId}`) : false
          "
          @click="submitMigration"
        >
          {{ t('app.taskScheduler.actions.migrate') }}
        </VeyButton>
      </template>
    </VeyDialog>

    <VeyDialog
      :visible="batchVisible"
      data-ui="batch-result"
      :title="t('app.taskScheduler.batch.title')"
      width="720px"
      @close="batchVisible = false"
    >
      <VeyTag v-if="currentBatch" :type="statusTag(currentBatch.status)">
        {{ statusLabel(currentBatch.status) }}
      </VeyTag>
      <VeyTable
        v-if="currentBatch"
        :data="currentBatch.items"
        :columns="batchColumns"
        row-key="taskId"
        border
      >
        <template #result="{ row }">
          <VeyTag :type="row.errorCode ? 'danger' : 'info'">
            {{
              row.errorSummary ??
              (row.runId
                ? t('app.taskScheduler.batch.runCreated')
                : t('app.taskScheduler.batch.operationCreated'))
            }}
          </VeyTag>
        </template>
      </VeyTable>
    </VeyDialog>
  </div>
</template>

<style scoped>
.task-scheduler {
  container-type: inline-size;
  height: 100%;
  min-height: 0;
  box-sizing: border-box;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3);
  overflow: hidden;
  background: var(--vdl-bg-canvas);
}

.toolbar,
.toolbar-filters,
.toolbar-actions,
.pagination-row {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
}

.toolbar {
  flex: none;
  justify-content: space-between;
  padding: var(--vdl-space-3);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-panel);
}

.toolbar-filters {
  flex: 1;
  min-width: 0;
}

.filter-select {
  width: 180px;
  min-width: 0;
}

.compact-filter {
  width: 145px;
}

.search-input {
  flex: 1 1 220px;
  min-width: 0;
  max-width: 300px;
}

.table-shell {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow: auto;
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-panel);
}

.empty-content {
  height: 100%;
  display: grid;
  place-items: center;
}
.activity {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.task-name {
  overflow-wrap: anywhere;
  margin-right: var(--vdl-space-2);
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--vdl-primary);
  font: inherit;
  font-weight: 600;
  cursor: pointer;
}

.task-name:hover {
  text-decoration: underline;
}

.schedule-summary,
.secondary-text {
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-caption);
}

.pagination-row {
  flex: none;
  justify-content: space-between;
  min-height: 32px;
}
@container (max-width: 930px) {
  .toolbar {
    align-items: stretch;
    flex-direction: column;
  }

  .toolbar-filters {
    flex-wrap: wrap;
  }

  .filter-select,
  .compact-filter,
  .search-input {
    width: min(100%, 220px);
    flex: 1 1 160px;
  }

  .toolbar-actions {
    justify-content: flex-end;
  }
}

@container (max-width: 620px) {
  .toolbar-actions {
    flex-wrap: wrap;
  }
}
</style>
