<script setup lang="ts">
/** 节点实例诊断只使用与当前实例匹配的容器快照，日志复用 Docker 日志面板。 */
import { computed, ref, defineAsyncComponent, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { VeyButton, VeyTag } from '@/components/ui'
import { useWindowManagerStore } from '@/stores/window-manager'
import type { SuiteContainer, SuiteHealth, SuiteInstanceSummary } from '@/api/interface/suites'
const DockerContainerLogsPanel = defineAsyncComponent(
  () => import('../docker/DockerContainerLogsPanel.vue'),
)
const props = defineProps<{
  suiteName: string
  instance: SuiteInstanceSummary
  snapshot?: SuiteHealth
  offline: boolean
  loading?: boolean
  updatedAt?: number
  error?: string
}>()
defineEmits<{ refresh: [] }>()
const { t, locale } = useI18n()
/** 仅展示当前实例成功读取的时间，失败和切换节点时不沿用上次结果。 */
const updatedTime = computed(() =>
  props.updatedAt == null
    ? ''
    : new Date(props.updatedAt).toLocaleTimeString(locale.value, {
        hourCycle: 'h23',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
      }),
)
const windows = useWindowManagerStore()
const selected = ref<{ id: string; name: string }>()
const snapshot = computed(() =>
  !props.offline &&
  props.snapshot?.instanceId === props.instance.instanceId &&
  props.snapshot.project === props.instance.composeProjectName
    ? props.snapshot
    : undefined,
)
const missing = computed(
  () =>
    snapshot.value?.expected.filter(
      (service) => !snapshot.value?.containers.some((row) => row.service === service),
    ) ?? [],
)
/** 常见服务显示用途，同服务的多个副本才需要用实际容器名定位。 */
function serviceName(service: string) {
  const prefix = props.instance.composeProjectName + '-'
  if (service === props.instance.composeProjectName) return props.suiteName
  const role = service.startsWith(prefix) ? service.slice(prefix.length) : service
  if (['web', 'api', 'worker', 'manager', 'nginx', 'db', 'database'].includes(role))
    return t('app.suiteCenter.services.' + (role === 'db' ? 'database' : role))
  return role
}
/** 重名时保留可在 Docker 中查找的名称。 */
function containerLabel(row: SuiteContainer) {
  const label = serviceName(row.service)
  return snapshot.value?.containers.some(
    (other) => other.id !== row.id && serviceName(other.service) === label,
  )
    ? row.name
    : label
}
/** 进程退出时优先报告退出状态，避免显示过期的健康检查结果。 */
function diagnostic(row: SuiteContainer) {
  const inactive = ['disabled', 'installed'].includes(props.instance.status)
  if (row.state !== 'running') {
    const stopped = inactive && ['created', 'exited', 'dead'].includes(row.state)
    const type = stopped ? 'default' : row.state === 'restarting' ? 'warning' : 'danger'
    return { type, label: t('app.docker.containers.states.' + row.state) } as const
  }
  if (inactive) return { type: 'danger', label: t('app.suiteCenter.disabledRunning') } as const
  if (row.health === 'unhealthy')
    return { type: 'danger', label: t('app.suiteCenter.probeFailed') } as const
  if (row.health === 'starting')
    return { type: 'warning', label: t('app.suiteCenter.status.starting') } as const
  return {
    type: 'success',
    label: t(
      row.health === 'healthy' ? 'app.suiteCenter.status.healthy' : 'app.suiteCenter.status.active',
    ),
  } as const
}
const rows = computed(
  () =>
    snapshot.value?.containers.map((row) => ({
      id: row.id,
      name: containerLabel(row),
      ...diagnostic(row),
    })) ?? [],
)
const single = computed(() =>
  rows.value.length === 1 && !missing.value.length ? rows.value[0] : undefined,
)
/** 日志流独立于健康请求，只有切换目标或确认容器已消失才关闭。 */
watch(
  [
    () => props.instance.nodeId,
    () => props.instance.instanceId,
    () => props.instance.composeProjectName,
    () => props.offline,
  ],
  () => {
    selected.value = undefined
  },
)
watch(snapshot, (value) => {
  if (value && !value.containers.some((row) => row.id === selected.value?.id))
    selected.value = undefined
})
/** 同一按钮用于展开和收起对应容器的日志。 */
function toggleLogs(id: string, name: string) {
  selected.value = selected.value?.id === id ? undefined : { id, name }
}
/** 带上项目归属与节点，避免在另一个节点定位同名项目。 */
function openProject() {
  windows.openWindowWithPayload('docker-manager', {
    nodeId: props.instance.nodeId,
    composeProject: props.instance.composeProjectName,
  })
}
</script>
<template>
  <section class="diagnostics" data-ui="suite-diagnostics">
    <header>
      <span class="freshness" data-ui="suite-health-feedback" role="status">
        <template v-if="loading">{{ t('app.suiteCenter.reading') }}</template>
        <template v-else-if="snapshot && updatedTime && !error">{{
          t('app.suiteCenter.healthUpdated', { time: updatedTime })
        }}</template>
      </span>
      <VeyButton
        size="small"
        :loading="loading"
        :disabled="offline || loading"
        data-ui="suite-refresh-health"
        @click="$emit('refresh')"
        >{{ t('common.refresh') }}</VeyButton
      >
      <VeyButton
        size="small"
        :disabled="offline"
        data-ui="suite-open-project"
        @click="openProject"
        >{{ t('app.suiteCenter.openProject') }}</VeyButton
      >
      <VeyButton
        v-if="single || (!snapshot && selected)"
        size="small"
        :aria-pressed="!!selected"
        data-ui="suite-show-logs"
        @click="single ? toggleLogs(single.id, suiteName) : (selected = undefined)"
        >{{ t('app.suiteCenter.logs') }}</VeyButton
      >
    </header>
    <div v-if="offline">{{ t('app.suiteCenter.nodeUnavailable') }}</div>
    <div v-else-if="!loading && (error || !snapshot)" role="alert">
      {{ error || t('app.suiteCenter.readError') }}
    </div>
    <template v-else-if="snapshot">
      <div v-if="!snapshot.containers.length">{{ t('app.suiteCenter.noContainers') }}</div>
      <div v-else-if="missing.length && instance.status === 'enabled'" role="alert">
        {{ t('app.suiteCenter.missingServices', { names: missing.map(serviceName).join(', ') }) }}
      </div>
      <div v-if="single?.type === 'danger'" role="alert">{{ single.label }}</div>
      <article v-for="row in single ? [] : rows" :key="row.id" data-ui="suite-container">
        <span>{{ row.name }}</span>
        <VeyTag :type="row.type" effect="light">{{ row.label }}</VeyTag>
        <VeyButton
          size="small"
          :aria-pressed="row.id === selected?.id"
          data-ui="suite-show-logs"
          @click="toggleLogs(row.id, row.name)"
          >{{ t('app.suiteCenter.logs') }}</VeyButton
        >
      </article>
    </template>
    <div v-if="selected" class="log-panel" data-ui="suite-logs">
      <DockerContainerLogsPanel
        :key="selected.id"
        :container-id="selected.id"
        :container-name="selected.name"
        :node-id="instance.nodeId"
        active
      />
    </div>
  </section>
</template>
<style scoped>
.diagnostics {
  display: grid;
  gap: var(--vdl-space-3);
  font: var(--vdl-font-body-sm);
  min-width: 0;
  grid-template-columns: minmax(0, 1fr);
}
header,
article {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-3);
  flex-wrap: wrap;
}
article {
  padding-block: var(--vdl-space-3);
  border-top: 1px solid var(--vdl-border-subtle);
}
.freshness {
  margin-inline-end: auto;
  color: var(--vdl-text-secondary);
  font-variant-numeric: tabular-nums;
}
header {
  justify-content: flex-end;
}

article > span:first-child {
  flex: 1 1 12rem;
  min-width: 0;
  overflow-wrap: anywhere;
}
.log-panel {
  height: 18rem;
  min-width: 0;
  overflow: auto;
}
</style>
