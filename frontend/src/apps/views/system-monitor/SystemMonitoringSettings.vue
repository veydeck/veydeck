<script setup lang="ts">
/** 系统监控应用内的历史采集设置。 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { SystemMonitoringSettings } from '@/api/generated'
import { systemMonitoringApi } from '@/api/modules/systemMonitoring'
import { useTaskCenterStore } from '@/stores/task-center'
import { useToastStore } from '@/stores/toast'
import { VeyAlert, VeyButton, VeyDialog, VeyFormItem, VeySelect, VeySwitch } from '@/components/ui'

const props = defineProps<{ nodeId: string; settings: SystemMonitoringSettings }>()
const emit = defineEmits<{
  close: []
  saved: [nodeId: string, settings: SystemMonitoringSettings]
  cleared: [nodeId: string]
}>()
const { t } = useI18n()
const center = useTaskCenterStore()
const toast = useToastStore()
const saving = ref(false)
const clearing = ref(false)
const confirmClear = ref(false)
const error = ref('')
const historyCollectionEnabled = ref(true)
const retentionDays = ref<1 | 3 | 7>(7)
const sampleIntervalMinutes = ref<number | string>(5)
const validInterval = computed(
  () =>
    Number.isInteger(sampleIntervalMinutes.value) &&
    Number(sampleIntervalMinutes.value) >= 1 &&
    Number(sampleIntervalMinutes.value) <= 1440,
)
const retentionOptions = computed(() =>
  ([1, 3, 7] as const).map((value) => ({
    value,
    label: t('app.systemMonitor.settings.retentionOption', { days: value }),
  })),
)
watch(
  () => props.settings,
  (settings) => {
    historyCollectionEnabled.value = settings.historyCollectionEnabled
    retentionDays.value = settings.retentionDays as 1 | 3 | 7
    sampleIntervalMinutes.value = settings.historySampleIntervalSeconds / 60
  },
  { immediate: true },
)

/** 保存当前节点配置；后台清理状态由任务中心刷新。 */
async function save() {
  if (saving.value || clearing.value || !validInterval.value) return
  const nodeId = props.nodeId
  const shortening = retentionDays.value < props.settings.retentionDays
  saving.value = true
  error.value = ''
  try {
    const response = await systemMonitoringApi.updateSettings(nodeId, {
      historyCollectionEnabled: historyCollectionEnabled.value,
      retentionDays: retentionDays.value,
      sampleIntervalMinutes: Number(sampleIntervalMinutes.value),
    })
    if (!response.success || !response.data) throw new Error(response.message)
    if (shortening) void center.refreshMonitoringCleanup(nodeId)
    emit('saved', nodeId, response.data)
    toast.success(t('app.systemMonitor.settings.saved'))
  } catch (cause) {
    error.value =
      cause instanceof Error && cause.message
        ? cause.message
        : t('app.systemMonitor.settings.saveFailed')
  } finally {
    saving.value = false
  }
}

/** 清空所选节点的历史样本。 */
async function clear() {
  const nodeId = props.nodeId
  clearing.value = true
  confirmClear.value = false
  error.value = ''
  try {
    const response = await systemMonitoringApi.clearHistory(nodeId)
    if (!response.success) throw new Error(response.message)
    emit('cleared', nodeId)
    toast.success(t('app.systemMonitor.settings.cleared'))
  } catch (cause) {
    error.value =
      cause instanceof Error && cause.message
        ? cause.message
        : t('app.systemMonitor.settings.clearFailed')
  } finally {
    clearing.value = false
  }
}
</script>

<template>
  <VeyDialog
    :visible="true"
    :title="t('app.systemMonitor.settings.title')"
    width="440px"
    @close="!saving && !clearing && emit('close')"
  >
    <form class="monitoring-form" data-ui="monitoring-settings" @submit.prevent="save">
      <VeyAlert v-if="error" type="error" :title="error" show-icon />
      <VeyFormItem :label="t('app.systemMonitor.settings.collection')" for="monitoring-collection">
        <VeySwitch
          id="monitoring-collection"
          v-model="historyCollectionEnabled"
          :disabled="!settings.capabilities.canManageCollection || saving"
        />
      </VeyFormItem>
      <VeyFormItem
        :label="t('app.systemMonitor.settings.sampleInterval')"
        for="monitoring-interval"
      >
        <input
          id="monitoring-interval"
          v-model.number="sampleIntervalMinutes"
          class="interval-input"
          type="number"
          min="1"
          max="1440"
          step="1"
          required
          :disabled="!settings.capabilities.canManageCollection || saving"
        />
      </VeyFormItem>
      <VeyFormItem :label="t('app.systemMonitor.settings.retention')" for="monitoring-retention">
        <VeySelect
          id="monitoring-retention"
          v-model="retentionDays"
          :aria-label="t('app.systemMonitor.settings.retention')"
          :options="retentionOptions"
          :disabled="!settings.capabilities.canManageCollection || saving"
        />
      </VeyFormItem>
    </form>
    <template #footer>
      <VeyButton
        v-if="settings.capabilities.canClearHistory"
        type="danger"
        :loading="clearing"
        :disabled="saving"
        @click="confirmClear = true"
      >
        {{ t('app.systemMonitor.settings.clearHistory') }}
      </VeyButton>
      <VeyButton
        v-if="settings.capabilities.canManageCollection"
        type="primary"
        :loading="saving"
        :disabled="clearing || !validInterval"
        @click="save"
        >{{ t('common.save') }}</VeyButton
      >
    </template>
  </VeyDialog>
  <VeyDialog
    :visible="confirmClear"
    :title="t('app.systemMonitor.settings.clearHistory')"
    width="400px"
    @close="confirmClear = false"
  >
    <p>{{ t('app.systemMonitor.settings.clearConfirm') }}</p>
    <template #footer>
      <VeyButton type="secondary" @click="confirmClear = false">{{ t('common.cancel') }}</VeyButton>
      <VeyButton type="danger" @click="clear">{{ t('common.confirm') }}</VeyButton>
    </template>
  </VeyDialog>
</template>

<style scoped>
.monitoring-form {
  display: grid;
  gap: var(--vdl-space-3);
}

.interval-input {
  width: 100%;
  box-sizing: border-box;
  padding: var(--vdl-space-2);
  border: 1px solid var(--vdl-border-subtle);
  border-radius: var(--vdl-radius-md);
  color: var(--vdl-text-primary);
  background: transparent;
}
</style>
