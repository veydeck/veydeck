<script setup lang="ts">
/**
 * @file DiskManagerView.vue
 * @description 节点级可信 Linux 数据卷管理界面。
 */

import { computed, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { localizeErrorSummary } from '@/api/error'
import type { CreateDiskOperationRequest, DiskPartition, DiskSummary } from '@/api/modules/disks'
import { useDiskManager } from '@/composables/useDiskManager'
import { useNodeStore } from '@/stores/node'
import { useToastStore } from '@/stores/toast'
import { useWindowManagerStore } from '@/stores/window-manager'
import { formatBytes } from '@/utils/units'
import {
  VeyActionMenu,
  VeyAlert,
  VeyButton,
  VeyDescriptions,
  VeyDialog,
  VeyDrawer,
  VeyEmpty,
  VeyFormItem,
  VeyInput,
  VeyLoading,
  VeyTable,
  VeyTag,
} from '@/components/ui'
import type { VeyTableColumn } from '@/components/ui/VeyTable.vue'

const props = defineProps<{
  isMaximized?: boolean
  windowId?: string
  payload?: Record<string, unknown>
}>()

const { t, te } = useI18n()
const nodeStore = useNodeStore()
const notifications = useToastStore()
const windowStore = useWindowManagerStore()
const targetNodeId =
  typeof props.payload?.nodeId === 'string' && props.payload.nodeId
    ? props.payload.nodeId
    : nodeStore.currentNodeId
const manager = useDiskManager(targetNodeId)

const detailOpen = ref(false)
const operationOpen = ref(false)
const formOpen = ref(false)
const eraseOpen = ref(false)
const formatOpen = ref(false)
const targetDisk = ref<DiskSummary | null>(null)
const targetPartition = ref<DiskPartition | null>(null)
type DiskFormKind =
  | 'createPartition'
  | 'adoptFilesystem'
  | 'adoptMounted'
  | 'mountVolume'
  | 'unmountVolume'
  | 'changeMountLocation'
  | 'removeManagedVolume'
const formKind = ref<DiskFormKind>('createPartition')
const form = reactive({ mountName: '', confirmationText: '' })

const inventory = computed(() => manager.inventory.value)
const disks = computed(() => inventory.value?.disks ?? [])
const busy = computed(() => manager.submitting.value || manager.activeOperation.value)
const nodeName = computed(() => inventory.value?.node.nodeName || targetNodeId)

watch(
  busy,
  (value) => {
    if (!props.windowId) return
    windowStore.updateWindowRuntimeState(props.windowId, {
      busy: value,
      allowsNodeSwitch: false,
      blockLevel: value ? 'busy' : 'open',
      blockReason: value ? t('app.diskManager.guardBusy') : t('app.diskManager.guardOpen'),
    })
  },
  { immediate: true },
)
/** 只在首次恢复或提交新任务时展开，轮询不改变用户的开关选择。 */
watch(
  () => manager.operation.value?.operationId,
  (id) => {
    if (id) operationOpen.value = true
  },
)
watch(detailOpen, (open) => {
  if (!open) manager.closeDetail()
})

/** 旧清单仅供核对，重新采样成功后才能继续变更。 */
const changesDisabled = computed(
  () =>
    busy.value ||
    inventory.value?.status !== 'ready' ||
    manager.inventoryState.value.refreshing ||
    !!manager.inventoryState.value.warning ||
    manager.detailState.value.refreshing,
)
const inventoryNotice = computed(() => {
  const data = inventory.value
  if (!data) return ''
  const notices = data.warnings.map((warning) => label('warnings', warning))
  if (data.status !== 'ready')
    notices.unshift(label('inventoryStatus', data.status), t('app.diskManager.messages.failClosed'))
  if (manager.inventoryState.value.warning)
    notices.unshift(t('app.diskManager.messages.lastSample'))
  return notices.join(' · ')
})

watch(
  () => manager.inventoryState.value,
  (state) => {
    if (state.initialLoading || state.refreshing) return
    if (state.error) notifications.error(state.error)
    if (state.warning)
      notifications.error(t('app.diskManager.messages.refreshFailed') + ' · ' + state.warning)
  },
)
watch(
  () => manager.detailState.value.error,
  (message) => {
    if (message) notifications.error(message)
  },
)
watch(
  () => manager.operationState.value.warning,
  (message, previous) => {
    if (message && !previous) notifications.error(message)
  },
)

/** 重试仍使用当前抽屉绑定的磁盘，不从旧详情推断目标。 */
function retryDetail() {
  const id = manager.selectedDiskId.value
  if (id) void manager.loadDetail(id)
}

/** 取消请求失败仍保留任务及其轮询。 */
async function cancelOperation() {
  try {
    await manager.cancel()
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.diskManager.messages.cancelFailed'),
    )
  }
}

const columns = computed<VeyTableColumn[]>(() => [
  {
    prop: 'deviceName',
    label: t('app.diskManager.columns.device'),
    minWidth: 130,
    slot: 'device',
    align: 'center',
  },
  {
    prop: 'sizeBytes',
    label: t('app.diskManager.columns.capacity'),
    width: 120,
    slot: 'size',
    align: 'center',
  },
  {
    prop: 'mediaType',
    label: t('app.diskManager.columns.media'),
    width: 100,
    slot: 'media',
    align: 'center',
  },
  {
    prop: 'topologyStatus',
    label: t('app.diskManager.columns.topology'),
    width: 120,
    slot: 'topology',
    align: 'center',
  },
  {
    prop: 'ownership',
    label: t('app.diskManager.columns.ownership'),
    width: 115,
    slot: 'ownership',
    align: 'center',
  },
  {
    prop: 'protectionReasons',
    label: t('app.diskManager.columns.protection'),
    minWidth: 180,
    slot: 'protection',
  },
  {
    label: t('app.diskManager.columns.actions'),
    width: 150,
    align: 'center',
    fixed: 'right',
    slot: 'actions',
  },
])
const partitionColumns = computed<VeyTableColumn[]>(() => [
  {
    prop: 'deviceName',
    label: t('app.diskManager.detail.partition'),
    minWidth: 120,
    slot: 'device',
    align: 'center',
  },
  {
    prop: 'filesystem',
    label: t('app.diskManager.detail.filesystem'),
    width: 130,
    slot: 'filesystem',
    align: 'center',
  },
  {
    prop: 'sizeBytes',
    label: t('app.diskManager.columns.capacity'),
    width: 110,
    slot: 'size',
    align: 'center',
  },
  {
    prop: 'mounts',
    label: t('app.diskManager.detail.mount'),
    minWidth: 160,
    slot: 'mounts',
    align: 'center',
  },
  {
    prop: 'ownership',
    label: t('app.diskManager.columns.ownership'),
    width: 110,
    slot: 'ownership',
    align: 'center',
  },
  { label: t('app.diskManager.columns.actions'), width: 120, align: 'center', slot: 'actions' },
])

const tagType = (value: string): 'success' | 'warning' | 'danger' | 'info' | 'default' => {
  if (['ready', 'managed', 'succeeded', 'mounted'].includes(value)) return 'success'
  if (['partial', 'external', 'canceled', 'unmounted'].includes(value)) return 'warning'
  if (['unavailable', 'failed', 'system'].includes(value)) return 'danger'
  if (['queued', 'validating', 'preparing', 'applying', 'verifying', 'canceling'].includes(value))
    return 'info'
  return 'default'
}
const label = (scope: string, value: string) => t(`app.diskManager.${scope}.${value}`)
const protectionText = (reasons: string[]) =>
  reasons.length
    ? reasons.map((reason) => label('protection', reason)).join('、')
    : t('app.diskManager.protection.none')

const diskActions = (disk: DiskSummary) => {
  const actions: Array<{
    label: string
    className?: string
    disabled: boolean
    handler: () => void
  }> = [
    {
      label: t('app.diskManager.actions.detail'),
      disabled: !disk.capabilities.canViewDetail,
      handler: () => void openDetail(disk),
    },
  ]
  if (disk.capabilities.canCreatePartition) {
    actions.push({
      label: t('app.diskManager.actions.createPartition'),
      disabled: changesDisabled.value,
      handler: () => openForm('createPartition', disk),
    })
  }
  if (disk.capabilities.canEraseAndCreatePartition) {
    actions.push({
      label: t('app.diskManager.actions.erase'),
      className: 'is-danger',
      disabled: changesDisabled.value,
      handler: () => openErase(disk),
    })
  }
  return actions
}

/** 根据服务端能力生成分区操作，避免前端自行推断可执行动作。 */
const partitionActions = (partition: DiskPartition) => {
  const actions: Array<{ label: string; className?: string; handler: () => void }> = []
  if (partition.capabilities.canFormat) {
    actions.push({
      label: t('app.diskManager.actions.formatPartition'),
      className: 'app-btn-delete',
      handler: () => openFormat(partition),
    })
  }
  if (partition.capabilities.canAdoptFilesystem) {
    actions.push({
      label: t('app.diskManager.actions.adoptFilesystem'),
      handler: () => openPartitionForm('adoptFilesystem', partition),
    })
  }
  if (partition.capabilities.canAdoptMounted) {
    actions.push({
      label: t('app.diskManager.actions.adoptMounted'),
      handler: () => openPartitionForm('adoptMounted', partition),
    })
  }
  if (partition.capabilities.canMount) {
    actions.push({
      label: t('app.diskManager.actions.mountVolume'),
      handler: () => openPartitionForm('mountVolume', partition),
    })
  }
  if (partition.capabilities.canUnmount) {
    actions.push({
      label: t('app.diskManager.actions.unmountVolume'),
      className: 'app-btn-delete',
      handler: () => openPartitionForm('unmountVolume', partition),
    })
  }
  if (partition.capabilities.canChangeMountLocation) {
    actions.push({
      label: t('app.diskManager.actions.changeMountLocation'),
      handler: () => openPartitionForm('changeMountLocation', partition),
    })
  }
  if (partition.capabilities.canRemoveManagedVolume) {
    actions.push({
      label: t('app.diskManager.actions.removeManagedVolume'),
      className: 'app-btn-delete',
      handler: () => openPartitionForm('removeManagedVolume', partition),
    })
  }
  return actions.map((action) => ({ ...action, disabled: changesDisabled.value }))
}

function openPartitionForm(
  kind:
    | 'adoptFilesystem'
    | 'adoptMounted'
    | 'mountVolume'
    | 'unmountVolume'
    | 'changeMountLocation'
    | 'removeManagedVolume',
  partition: DiskPartition,
) {
  const disk = manager.detail.value
  if (disk?.partitions.includes(partition)) openForm(kind, disk, partition)
}

/** 先打开抽屉承载加载与重试，详情请求独立于列表。 */
async function openDetail(disk: DiskSummary) {
  detailOpen.value = true
  await manager.loadDetail(disk.diskId)
}
function openForm(kind: DiskFormKind, disk: DiskSummary, partition: DiskPartition | null = null) {
  if (changesDisabled.value || (!partition && !disks.value.includes(disk))) return
  formKind.value = kind
  targetDisk.value = disk
  targetPartition.value = partition
  form.mountName = partition?.managedVolume?.mountName ?? ''
  formOpen.value = true
}
function openErase(disk: DiskSummary) {
  if (changesDisabled.value || !disks.value.includes(disk)) return
  targetDisk.value = disk
  targetPartition.value = null
  form.mountName = ''
  form.confirmationText = ''
  eraseOpen.value = true
}
function openFormat(partition: DiskPartition) {
  const disk = manager.detail.value
  if (!disk?.partitions.includes(partition) || changesDisabled.value) return
  targetDisk.value = disk
  targetPartition.value = partition
  form.confirmationText = ''
  formatOpen.value = true
}

async function submitForm() {
  if (changesDisabled.value) return
  const disk = targetDisk.value
  if (!disk) return
  let request: CreateDiskOperationRequest
  if (formKind.value === 'createPartition') {
    request = {
      kind: 'createPartition',
      diskId: disk.diskId,
      expectedFingerprint: disk.fingerprint,
    }
  } else if (formKind.value === 'adoptFilesystem' && targetPartition.value) {
    request = {
      kind: 'adoptFilesystem',
      diskId: disk.diskId,
      partitionId: targetPartition.value.partitionId,
      expectedFingerprint: disk.fingerprint,
    }
  } else if (formKind.value === 'adoptMounted' && targetPartition.value) {
    request = {
      kind: 'adoptMounted',
      diskId: disk.diskId,
      partitionId: targetPartition.value.partitionId,
      expectedFingerprint: disk.fingerprint,
    }
  } else if (formKind.value === 'mountVolume' && targetPartition.value?.managedVolume) {
    request = {
      kind: 'mountVolume',
      volumeId: targetPartition.value.managedVolume.volumeId,
      mountName: form.mountName,
    }
  } else if (formKind.value === 'unmountVolume' && targetPartition.value?.managedVolume) {
    request = { kind: 'unmountVolume', volumeId: targetPartition.value.managedVolume.volumeId }
  } else if (formKind.value === 'changeMountLocation' && targetPartition.value?.managedVolume) {
    request = {
      kind: 'changeMountLocation',
      volumeId: targetPartition.value.managedVolume.volumeId,
      mountName: form.mountName,
    }
  } else if (formKind.value === 'removeManagedVolume' && targetPartition.value?.managedVolume) {
    request = {
      kind: 'removeManagedVolume',
      volumeId: targetPartition.value.managedVolume.volumeId,
    }
  } else return
  try {
    const value = await manager.submit(request)
    if (value) {
      formOpen.value = false
      notifications.success(t('app.diskManager.messages.operationSubmitted'))
    }
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.diskManager.messages.operationFailed'),
    )
  }
}

async function submitErase() {
  if (changesDisabled.value) return
  const disk = targetDisk.value
  if (!disk) return
  try {
    const value = await manager.submit({
      kind: 'eraseAndCreatePartition',
      diskId: disk.diskId,
      expectedFingerprint: disk.fingerprint,
      confirmationText: form.confirmationText,
    })
    if (value) {
      eraseOpen.value = false
      notifications.success(t('app.diskManager.messages.operationSubmitted'))
    }
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.diskManager.messages.operationFailed'),
    )
  }
}

async function submitFormat() {
  if (changesDisabled.value) return
  const disk = targetDisk.value
  const partition = targetPartition.value
  if (!disk || !partition) return
  try {
    const value = await manager.submit({
      kind: 'formatPartition',
      diskId: disk.diskId,
      partitionId: partition.partitionId,
      expectedFingerprint: disk.fingerprint,
      confirmationText: form.confirmationText,
    })
    if (value) {
      formatOpen.value = false
      notifications.success(t('app.diskManager.messages.operationSubmitted'))
    }
  } catch (error) {
    notifications.error(
      error instanceof Error ? error.message : t('app.diskManager.messages.operationFailed'),
    )
  }
}

/** 所有确认框使用同一份目标快照，并区分当前挂载路径和待设置路径。 */
const targetItems = computed(() => {
  const disk = targetDisk.value
  if (!disk) return []
  const partition = targetPartition.value
  const mounts = partition?.mounts.length
    ? partition.mounts.join('、')
    : partition?.managedVolume?.mountPath
  return [
    { label: t('app.diskManager.targetNode'), value: nodeName.value },
    { label: t('app.diskManager.detail.device'), value: `/dev/${disk.deviceName}` },
    ...(partition
      ? [{ label: t('app.diskManager.detail.partition'), value: `/dev/${partition.deviceName}` }]
      : []),
    {
      label: t('app.diskManager.detail.capacity'),
      value: formatBytes(partition?.sizeBytes ?? disk.sizeBytes),
    },
    ...(mounts ? [{ label: t('app.diskManager.detail.mount'), value: mounts }] : []),
  ]
})

const detailItems = computed(() => {
  const disk = manager.detail.value
  if (!disk) return []
  return [
    { label: t('app.diskManager.detail.device'), value: `/dev/${disk.deviceName}` },
    { label: t('app.diskManager.detail.capacity'), value: formatBytes(disk.sizeBytes) },
    ...(disk.model ? [{ label: t('app.diskManager.detail.model'), value: disk.model }] : []),
    ...(disk.serial ? [{ label: t('app.diskManager.detail.serial'), value: disk.serial }] : []),
    ...(disk.transport
      ? [{ label: t('app.diskManager.detail.transport'), value: disk.transport }]
      : []),
    {
      label: t('app.diskManager.detail.identity'),
      value: label('identity', disk.identityConfidence),
    },
    { label: t('app.diskManager.detail.fingerprint'), value: disk.fingerprint },
  ]
})

/** 按使用方式标注挂载路径和依赖设备。 */
const detailReferences = computed(() =>
  (manager.detail.value?.references ?? [])
    .map(({ kind, summary }) => {
      const key = `app.diskManager.detail.referenceKind.${kind}`
      return te(key) ? t(key, { target: summary }) : summary
    })
    .join(' · '),
)

const operationProgress = computed(() => {
  const value = manager.operation.value
  if (!value?.totalSteps) return 0
  return Math.round((value.completedSteps / value.totalSteps) * 100)
})
const formNeedsMountName = computed(() =>
  ['mountVolume', 'changeMountLocation'].includes(formKind.value),
)
const formIsDangerous = computed(() =>
  ['unmountVolume', 'removeManagedVolume'].includes(formKind.value),
)
const formSubmitDisabled = computed(() => {
  if (!formNeedsMountName.value) return false
  if (!form.mountName) return true
  return (
    formKind.value === 'changeMountLocation' &&
    form.mountName.toLowerCase() === targetPartition.value?.managedVolume?.mountName?.toLowerCase()
  )
})
</script>

<template>
  <div class="disk-manager" data-page="disk-manager">
    <div class="toolbar" data-ui="toolbar">
      <span
        class="inventory-notice"
        role="status"
        :title="inventoryNotice"
        data-ui="inventory-status"
        >{{ inventoryNotice }}</span
      >
      <div class="toolbar-actions">
        <VeyButton
          data-ui="disk-refresh"
          :disabled="
            manager.inventoryState.value.initialLoading || manager.inventoryState.value.refreshing
          "
          @click="manager.refresh()"
          >{{ t('common.refresh') }}</VeyButton
        >
        <VeyButton
          v-if="manager.operation.value"
          data-ui="operation-progress"
          @click="operationOpen = true"
        >
          {{ t('app.diskManager.actions.operation') }}
        </VeyButton>
      </div>
    </div>

    <div class="table-shell" data-ui="table" data-slot="content">
      <VeyTable v-if="disks.length" :data="disks" :columns="columns" row-key="diskId" border>
        <template #device="{ row }: { row: DiskSummary }">
          <strong>/dev/{{ row.deviceName }}</strong>
        </template>
        <template #size="{ row }: { row: DiskSummary }">{{ formatBytes(row.sizeBytes) }}</template>
        <template #media="{ row }: { row: DiskSummary }">{{
          label('media', row.mediaType ?? 'unknown')
        }}</template>
        <template #topology="{ row }: { row: DiskSummary }">
          <VeyTag :type="tagType(row.topologyStatus)">{{
            label('topology', row.topologyStatus)
          }}</VeyTag>
        </template>
        <template #ownership="{ row }: { row: DiskSummary }">
          <VeyTag :type="tagType(row.ownership)">{{ label('ownership', row.ownership) }}</VeyTag>
        </template>
        <template #protection="{ row }: { row: DiskSummary }">
          <span :class="{ muted: row.protectionReasons.length === 0 }">{{
            protectionText(row.protectionReasons)
          }}</span>
        </template>
        <template #actions="{ row }: { row: DiskSummary }">
          <VeyActionMenu
            :actions="diskActions(row)"
            :label="t('app.diskManager.columns.actions')"
          />
        </template>
      </VeyTable>
      <div
        v-else-if="!manager.inventoryState.value.initialLoading"
        class="table-state"
        data-slot="inventory-state"
      >
        <VeyButton
          v-if="manager.inventoryState.value.error"
          data-ui="inventory-retry"
          @click="manager.refresh()"
          >{{ t('common.retry') }}</VeyButton
        >
        <VeyEmpty v-else :description="t('app.diskManager.messages.empty')" />
      </div>
      <VeyLoading :loading="manager.inventoryState.value.initialLoading" cover />
    </div>

    <VeyDrawer
      v-model="detailOpen"
      data-ui="detail"
      :title="t('app.diskManager.detail.title')"
      width="900px"
    >
      <div class="detail-content" data-slot="detail">
        <div v-if="manager.detailState.value.error" class="table-state">
          <VeyButton data-ui="detail-retry" @click="retryDetail">{{ t('common.retry') }}</VeyButton>
        </div>
        <template v-if="manager.detail.value">
          <VeyDescriptions :items="detailItems" :column="2" border />
          <VeyAlert
            v-if="manager.detail.value.references.length"
            type="warning"
            :title="t('app.diskManager.detail.references')"
            :description="detailReferences"
            show-icon
          />
          <div class="partition-table-shell" data-ui="table" data-slot="content">
            <VeyTable
              v-if="manager.detail.value.partitions.length"
              :data="manager.detail.value.partitions"
              :columns="partitionColumns"
              row-key="partitionId"
              border
            >
              <template #device="{ row }: { row: DiskPartition }">
                /dev/{{ row.deviceName }}
              </template>
              <template #filesystem="{ row }: { row: DiskPartition }">{{
                row.filesystem.filesystemType || ''
              }}</template>
              <template #size="{ row }: { row: DiskPartition }">{{
                formatBytes(row.sizeBytes)
              }}</template>
              <template #mounts="{ row }: { row: DiskPartition }">{{
                row.mounts.join('、')
              }}</template>
              <template #ownership="{ row }: { row: DiskPartition }">
                <VeyTag :type="tagType(row.ownership)">{{
                  label('ownership', row.ownership)
                }}</VeyTag>
              </template>
              <template #actions="{ row }: { row: DiskPartition }">
                <div class="partition-actions" data-ui="volume-actions">
                  <VeyActionMenu
                    v-if="partitionActions(row).length"
                    :actions="partitionActions(row)"
                    :label="t('app.diskManager.columns.actions')"
                  />
                  <span v-else class="muted">{{ t('app.diskManager.actions.unavailable') }}</span>
                </div>
              </template>
            </VeyTable>
            <div v-else class="table-state">
              <VeyEmpty :description="t('app.diskManager.detail.noPartitions')" />
            </div>
          </div>
        </template>
        <VeyLoading :loading="manager.detailState.value.initialLoading" cover />
      </div>
    </VeyDrawer>

    <VeyDialog
      :visible="formOpen"
      data-ui="form"
      :title="t(`app.diskManager.form.${formKind}Title`)"
      width="520px"
      @close="formOpen = false"
    >
      <div class="dialog-content" data-slot="content">
        <VeyAlert
          :type="formIsDangerous ? 'warning' : 'info'"
          :title="t(`app.diskManager.form.${formKind}Notice`)"
          show-icon
        />
        <VeyDescriptions data-ui="operation-target" :items="targetItems" :column="1" border />
        <VeyFormItem
          v-if="formNeedsMountName"
          :label="t('app.diskManager.form.mountName')"
          for="disk-mount-name"
          required
        >
          <VeyInput
            id="disk-mount-name"
            v-model="form.mountName"
            name="diskMountName"
            :maxlength="48"
            placeholder="data"
          />
          <span class="field-hint">/mnt/{{ form.mountName || 'data' }}</span>
        </VeyFormItem>
      </div>
      <template #footer>
        <VeyButton @click="formOpen = false">{{ t('common.cancel') }}</VeyButton>
        <VeyButton
          :type="formIsDangerous ? 'danger' : 'primary'"
          :disabled="changesDisabled || formSubmitDisabled"
          :loading="manager.submitting.value"
          @click="submitForm"
        >
          {{ t('common.confirm') }}
        </VeyButton>
      </template>
    </VeyDialog>

    <VeyDialog
      :visible="eraseOpen"
      data-ui="form"
      :title="t('app.diskManager.form.eraseTitle')"
      width="560px"
      @close="eraseOpen = false"
    >
      <div class="dialog-content" data-slot="content">
        <VeyAlert type="error" :title="t('app.diskManager.form.eraseNotice')" show-icon />
        <VeyDescriptions data-ui="operation-target" :items="targetItems" :column="1" border />
        <VeyFormItem
          :label="t('app.diskManager.form.confirmation')"
          for="disk-erase-confirmation"
          required
        >
          <VeyInput
            id="disk-erase-confirmation"
            v-model="form.confirmationText"
            name="diskEraseConfirmation"
            :placeholder="targetDisk?.eraseConfirmationText || ''"
            autocomplete="off"
          />
          <span class="confirmation-text">{{ targetDisk?.eraseConfirmationText }}</span>
        </VeyFormItem>
      </div>
      <template #footer>
        <VeyButton @click="eraseOpen = false">{{ t('common.cancel') }}</VeyButton>
        <VeyButton
          type="danger"
          :disabled="
            changesDisabled ||
            !form.confirmationText ||
            form.confirmationText !== targetDisk?.eraseConfirmationText
          "
          :loading="manager.submitting.value"
          @click="submitErase"
        >
          {{ t('app.diskManager.actions.erase') }}
        </VeyButton>
      </template>
    </VeyDialog>

    <VeyDialog
      :visible="formatOpen"
      data-ui="format-form"
      :title="t('app.diskManager.form.formatPartitionTitle')"
      width="560px"
      @close="formatOpen = false"
    >
      <div class="dialog-content" data-slot="content">
        <VeyAlert type="error" :title="t('app.diskManager.form.formatPartitionNotice')" show-icon />
        <VeyDescriptions data-ui="operation-target" :items="targetItems" :column="1" border />
        <VeyFormItem
          :label="t('app.diskManager.form.confirmation')"
          for="disk-format-confirmation"
          required
        >
          <VeyInput
            id="disk-format-confirmation"
            v-model="form.confirmationText"
            name="diskFormatConfirmation"
            :placeholder="targetPartition?.formatConfirmationText || ''"
            autocomplete="off"
          />
          <span class="confirmation-text">{{ targetPartition?.formatConfirmationText }}</span>
        </VeyFormItem>
      </div>
      <template #footer>
        <VeyButton @click="formatOpen = false">{{ t('common.cancel') }}</VeyButton>
        <VeyButton
          type="danger"
          :disabled="
            changesDisabled ||
            !form.confirmationText ||
            form.confirmationText !== targetPartition?.formatConfirmationText
          "
          :loading="manager.submitting.value"
          @click="submitFormat"
        >
          {{ t('app.diskManager.actions.formatPartition') }}
        </VeyButton>
      </template>
    </VeyDialog>

    <VeyDrawer
      v-model="operationOpen"
      data-ui="operation"
      :title="t('app.diskManager.operation.title')"
      width="600px"
    >
      <div v-if="manager.operation.value" class="operation-content" data-slot="content">
        <VeyTag :type="tagType(manager.operation.value.status)">
          {{ label('operationStatus', manager.operation.value.status) }}
        </VeyTag>
        <VeyDescriptions
          :items="[
            {
              label: t('app.diskManager.operation.kind'),
              value: label('operationKind', manager.operation.value.kind),
            },
            { label: t('app.diskManager.operation.progress'), value: `${operationProgress}%` },
            ...(manager.operation.value.target.deviceName
              ? [
                  {
                    label: t('app.diskManager.detail.device'),
                    value: `/dev/${manager.operation.value.target.deviceName}`,
                  },
                ]
              : []),
            ...(manager.operation.value.target.mountPath
              ? [
                  {
                    label: t('app.diskManager.detail.mount'),
                    value: manager.operation.value.target.mountPath,
                  },
                ]
              : []),
          ]"
          :column="1"
          border
        />
        <VeyAlert
          v-if="manager.operation.value.errorCode || manager.operation.value.errorSummary"
          type="error"
          :title="t('app.diskManager.messages.operationFailed')"
          :description="
            localizeErrorSummary(
              manager.operation.value.errorCode,
              manager.operation.value.errorSummary,
            )
          "
          show-icon
        />
        <VeyAlert
          v-if="manager.operation.value.warningSummary"
          type="warning"
          :title="manager.operation.value.warningSummary"
          show-icon
        />
        <VeyButton
          v-if="manager.operation.value.capabilities.canCancel"
          type="danger"
          :loading="manager.cancelling.value"
          @click="cancelOperation"
        >
          {{ t('app.diskManager.actions.cancel') }}
        </VeyButton>
      </div>
      <VeyEmpty v-else :description="t('app.diskManager.operation.empty')" />
    </VeyDrawer>
  </div>
</template>

<style scoped>
.disk-manager {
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
.toolbar-actions {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
}
.toolbar {
  justify-content: space-between;
}
.toolbar-actions {
  flex-shrink: 0;
}
.inventory-notice {
  min-width: 0;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  color: var(--vdl-warning);
  font-size: var(--vdl-font-body-sm);
}
.table-state {
  display: grid;
  place-items: center;
  height: 100%;
}
.field-hint,
.muted {
  color: var(--vdl-text-secondary);
}
.table-shell,
.detail-content,
.operation-content {
  position: relative;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
}
.table-shell {
  flex: 1;
  overflow: auto;
}
.detail-content {
  height: 100%;
  min-height: 0;
}
.partition-table-shell {
  flex: 1 1 0;
  width: 100%;
  min-height: 0;
  overflow: hidden;
}
.partition-actions {
  display: flex;
  justify-content: center;
  align-items: center;
}
.dialog-content {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
}
.confirmation-text {
  display: block;
  margin-top: var(--vdl-space-2);
  padding: var(--vdl-space-2);
  overflow-wrap: anywhere;
  font-family: var(--vdl-font-mono);
  color: var(--vdl-text-primary);
  background: var(--vdl-bg-muted);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-sm);
}
@media (max-width: 720px) {
  .disk-manager {
    padding: var(--vdl-space-2);
  }
}
</style>
