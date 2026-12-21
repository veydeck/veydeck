<script setup lang="ts">
/**
 * @file MonitorChartPanel.vue
 * @description 通用监控图表面板组件，封装稳定尺寸的 ECharts 实例管理。
 */

import { ref, watch } from 'vue'
import { useEChartsInstance } from '@/composables/useEChartsInstance'

const props = defineProps<{
  /** 图表标题 */
  title: string
  /** ECharts 配置对象 */
  options: Record<string, unknown>
}>()

const chartRef = ref<HTMLElement | null>(null)
const { instance, setOption } = useEChartsInstance(chartRef)

/** 应用配置到图表实例。 */
const applyOptions = () => {
  if (instance.value && props.options) {
    setOption(props.options)
  }
}

watch(
  () => props.options,
  () => applyOptions(),
  { deep: false },
)

watch(instance, (chart) => {
  if (chart) applyOptions()
})

defineExpose({ instance })
</script>

<template>
  <div class="monitor-chart-panel" data-ui="chart-panel">
    <div class="chart-heading">
      <h3 class="chart-title" data-slot="chart-title">{{ title }}</h3>
      <slot />
    </div>
    <slot name="body"><div ref="chartRef" class="chart-body" data-slot="chart-canvas"></div></slot>
  </div>
</template>

<style scoped>
.monitor-chart-panel {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-width: 0;
  min-height: 0;
  padding: var(--vdl-space-3);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-card);
}

.chart-heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}
.chart-title {
  margin: 0 0 var(--vdl-space-2);
  font-size: var(--vdl-font-body-sm);
  color: var(--vdl-text-secondary);
  font-weight: 600;
}

.chart-body {
  contain: size;
  width: 100%;
  flex: 1;
  min-height: 80px;
}
.monitor-chart-panel[data-resource='cpu'] .chart-heading:has([data-ui='cpu-mode']) {
  justify-content: flex-start;
  margin-bottom: var(--vdl-space-2);
}
.chart-heading:has([data-ui='cpu-mode']) .chart-title {
  margin: 0;
}
</style>
