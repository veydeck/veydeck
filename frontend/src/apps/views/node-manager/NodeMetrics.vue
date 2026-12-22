<script setup lang="ts">
/** 在线节点的资源快照。缺失的值保持未知，避免将采集失败展示为零负载。 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { NodeSummary } from '@/stores/node'
import { formatBytes } from '@/utils/units'
const props = defineProps<{ node: NodeSummary; detailed?: boolean }>()
const { t } = useI18n()
/** 仅接受有限的非负数值，进度条与标签使用相同的数据来源。 */
function reading(value: unknown) {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null
}
const memory = computed(() => {
  const resource = props.node.metadata?.resource as Record<string, unknown> | undefined
  const used = reading(resource?.memoryUsedBytes)
  const total = reading(resource?.memoryTotalBytes)
  const capacity = total && used !== null ? formatBytes(used) + ' / ' + formatBytes(total) : ''
  return {
    label: t('app.nodes.browser.memory'),
    value: total && used !== null ? (used / total) * 100 : null,
    capacity,
  }
})
const metrics = computed(() => [
  {
    label: 'CPU',
    value: reading(
      (props.node.metadata?.resource as Record<string, unknown> | undefined)?.cpuPercent,
    ),
    capacity: '',
  },
  memory.value,
])
</script>
<template>
  <div class="metrics" data-ui="node-metrics">
    <div v-for="metric in metrics" :key="metric.label" class="metric" :title="metric.capacity">
      <span>{{ metric.label }}</span>
      <span class="track" aria-hidden="true"
        ><span :style="{ width: Math.min(100, metric.value ?? 0) + '%' }"></span
      ></span>
      <span class="value">{{ metric.value === null ? '—' : metric.value.toFixed(1) + '%' }}</span>
    </div>
    <span v-if="detailed && memory.capacity" class="capacity"
      >{{ t('app.nodes.browser.memory') }} · {{ memory.capacity }}</span
    >
  </div>
</template>
<style scoped>
.metrics {
  display: grid;
  gap: var(--vdl-space-2);
  width: 100%;
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-secondary);
  font-variant-numeric: tabular-nums;
}
.metric {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
  line-height: 1.5;
}
.metric > span:first-child {
  min-width: 4em;
}
.track {
  flex: 1;
  height: 6px;
  background: var(--vdl-bg-muted);
  overflow: hidden;
  border-radius: var(--vdl-radius-md);
}
.track span {
  display: block;
  height: 100%;
  background: var(--vdl-primary);
  border-radius: inherit;
}
.metric:nth-child(2) .track span {
  background: var(--vdl-success);
}
.value {
  min-width: 4.5em;
  text-align: right;
  color: var(--vdl-text-primary);
}
@media (prefers-reduced-motion: no-preference) {
  .track span {
    transition: width 0.25s ease;
  }
}
</style>
