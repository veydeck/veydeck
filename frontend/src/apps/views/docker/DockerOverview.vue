<script setup lang="ts">
import DockerLoadFailure from './DockerLoadFailure.vue'
/**
 * @file DockerOverview.vue
 * @description Docker 概览与资源趋势视图。
 */

import { VeyButton, VeyCard, VeyCheckbox, VeyEmpty, VeyTabs, VeyTag } from '@/components/ui'
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import * as echarts from 'echarts/core'
import { LineChart, PieChart } from 'echarts/charts'
import { GridComponent, LegendComponent, TooltipComponent } from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'
import { useI18n } from 'vue-i18n'
import { useThemeStore } from '@/stores/theme'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import { MAX_OVERVIEW_CONTAINERS, useDockerStore } from '@/stores/docker'
import { formatPercent as formatDockerPercent } from '@/utils/docker-format'

echarts.use([PieChart, LineChart, GridComponent, LegendComponent, TooltipComponent, CanvasRenderer])

type MetricType = 'cpu' | 'memory' | 'networkRx' | 'networkTx'

const { t, locale } = useI18n()
const store = useDockerStore()
const theme = useThemeStore()
const metricType = ref<MetricType>('cpu')
const isContainerSelectorOpen = ref(false)
const cpuChartRef = ref<HTMLDivElement | null>(null)
const memoryChartRef = ref<HTMLDivElement | null>(null)
const trendChartRef = ref<HTMLDivElement | null>(null)
let cpuChart: echarts.ECharts | null = null
let memoryChart: echarts.ECharts | null = null
let trendChart: echarts.ECharts | null = null
let resizeObserver: ResizeObserver | null = null

const metricTabs = computed<Array<{ type: MetricType; label: string }>>(() => [
  { type: 'cpu', label: t('app.docker.overview.cpuCoreTrend') },
  { type: 'memory', label: t('app.docker.overview.memoryWorkingSet') },
  { type: 'networkRx', label: t('app.docker.overview.download') },
  { type: 'networkTx', label: t('app.docker.overview.upload') },
])

function formatBytes(bytes: number) {
  if (bytes <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  const index = Math.min(
    Math.max(Math.floor(Math.log(bytes) / Math.log(1024)), 0),
    units.length - 1,
  )
  return `${(bytes / 1024 ** index).toFixed(1)} ${units[index]}`
}

function formatBytesPerSecond(value: number) {
  return `${formatBytes(Math.max(value, 0))}/s`
}

function formatPercent(value?: number) {
  return value === undefined ? '-' : formatDockerPercent(value)
}

function formatTimestamp(timestamp?: number | null, full = false) {
  if (!timestamp) return '-'
  return new Intl.DateTimeFormat(locale.value, {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: full ? '2-digit' : undefined,
    hour12: false,
  }).format(new Date(timestamp * 1000))
}

function getCssVar(name: string) {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim()
}

function buildPieOption(percent?: number, usageBytes?: number, limitBytes?: number) {
  const normalized = percent === undefined ? 0 : Math.min(Math.max(percent, 0), 100)
  return {
    backgroundColor: 'transparent',
    textStyle: { fontFamily: getComputedStyle(document.body).fontFamily },
    tooltip: {
      trigger: 'item',
      backgroundColor: getCssVar('--vdl-bg-panel'),
      borderColor: getCssVar('--vdl-border-default'),
      textStyle: { color: getCssVar('--vdl-text-primary') },
      formatter: () => {
        if (percent === undefined) return t('app.docker.overview.noData')
        const lines = [`${t('app.docker.overview.usagePercent')}: ${formatPercent(percent)}`]
        if (usageBytes !== undefined && limitBytes !== undefined) {
          lines.push(`${t('app.docker.overview.usage')}: ${formatBytes(usageBytes)}`)
          lines.push(`${t('app.docker.overview.limit')}: ${formatBytes(limitBytes)}`)
        }
        return lines.join('<br/>')
      },
    },
    series: [
      {
        type: 'pie',
        radius: ['48%', '72%'],
        center: ['50%', '50%'],
        label: {
          show: true,
          position: 'center',
          formatter: percent === undefined ? '-' : formatPercent(percent),
          color: getCssVar('--vdl-text-muted'),
          fontFamily: getComputedStyle(document.body).fontFamily,
          fontSize: 12,
        },
        data: [
          { value: normalized, itemStyle: { color: getCssVar('--vdl-primary') } },
          {
            value: 100 - normalized,
            itemStyle: { color: getCssVar('--vdl-bg-muted') },
          },
        ],
      },
    ],
  }
}

function resolveContainerName(id: string) {
  return store.overviewContainers.find((container) => container.id === id)?.name || id.slice(0, 12)
}

function containerStateLabel(state: string) {
  const normalized = state.toLowerCase()
  const key = ['running', 'paused', 'restarting', 'exited'].includes(normalized)
    ? normalized
    : 'unknown'
  return t(`app.docker.overview.states.${key}`)
}

function formatTrendValue(value: number) {
  if (metricType.value === 'cpu') return formatPercent(value)
  if (metricType.value === 'memory') return formatBytes(value)
  return formatBytesPerSecond(value)
}

function buildTrendOption(
  timestamps: number[],
  series: Array<{ name: string; data: Array<number | null> }>,
) {
  return {
    backgroundColor: 'transparent',
    textStyle: { fontFamily: getComputedStyle(document.body).fontFamily },
    tooltip: {
      trigger: 'axis',
      backgroundColor: getCssVar('--vdl-bg-panel'),
      borderColor: getCssVar('--vdl-border-default'),
      textStyle: { color: getCssVar('--vdl-text-primary') },
      formatter: (
        params: Array<{
          seriesName: string
          marker: string
          data: number | null
          dataIndex: number
        }>,
      ) => {
        const first = params[0]
        if (!first) return ''
        const lines = params.map((item) =>
          item.data === null || item.data === undefined
            ? `${item.marker}${item.seriesName}: -`
            : `${item.marker}${item.seriesName}: ${formatTrendValue(item.data)}`,
        )
        return [formatTimestamp(timestamps[first.dataIndex], true), ...lines].join('<br/>')
      },
    },
    legend: {
      type: 'scroll',
      orient: 'horizontal',
      bottom: 6,
      left: 'center',
      width: '88%',
      pageButtonPosition: 'end',
      pageButtonItemGap: 2,
      pageButtonGap: 6,
      pageIconSize: 10,
      pageFormatter: () => '',
      pageIconColor: getCssVar('--vdl-primary'),
      pageIconInactiveColor: getCssVar('--vdl-text-muted'),
      pageTextStyle: {
        fontSize: 1,
        lineHeight: 1,
        color: 'transparent',
      },
      textStyle: { fontSize: 10, color: getCssVar('--vdl-text-muted') },
    },
    grid: { left: 58, right: 20, bottom: 56, top: 24 },
    xAxis: {
      type: 'category',
      data: timestamps,
      axisLabel: {
        fontSize: 10,
        color: getCssVar('--vdl-text-muted'),
        formatter: (value: number) => formatTimestamp(value),
      },
      axisTick: { show: false },
      axisLine: { lineStyle: { color: getCssVar('--vdl-border-subtle') } },
    },
    yAxis: {
      type: 'value',
      min: 0,
      axisLabel: {
        fontSize: 10,
        color: getCssVar('--vdl-text-muted'),
        formatter: (value: number) => formatTrendValue(value),
      },
      splitLine: { lineStyle: { color: getCssVar('--vdl-border-subtle') } },
    },
    color: [
      'primary',
      'success',
      'warning',
      'danger',
      'text-secondary',
      'info',
      'text-primary',
    ].map((key) => getCssVar('--vdl-' + key)),
    series: series.map((item) => ({
      type: 'line',
      name: item.name,
      data: item.data,
      smooth: false,
      connectNulls: false,
      showSymbol: false,
    })),
  }
}

/** 空状态由 DOM 呈现，避免空坐标轴和 Canvas 字体影响可读性。 */
const hasTrend = computed(() =>
  store.overviewSelectedContainerIds.some((id) => store.overviewHistoryMap[id]?.points.length),
)
function updateTrendChart() {
  if (!trendChart) return
  const selectedIds = store.overviewSelectedContainerIds
  const timestamps = new Set<number>()
  for (const id of selectedIds) {
    for (const point of store.overviewHistoryMap[id]?.points || []) timestamps.add(point.timestamp)
  }
  const timeValues = Array.from(timestamps).sort((a, b) => a - b)
  if (!timeValues.length) {
    trendChart.clear()
    return
  }
  const series = selectedIds.map((id) => {
    const values = new Map<number, number | null>()
    for (const point of store.overviewHistoryMap[id]?.points || []) {
      let value: number | null
      switch (metricType.value) {
        case 'cpu':
          value = point.cpuCorePercent
          break
        case 'memory':
          value = point.memoryWorkingSetBytes
          break
        case 'networkRx':
          value = point.networkRxBytesPerSecond
          break
        case 'networkTx':
          value = point.networkTxBytesPerSecond
          break
      }
      values.set(point.timestamp, value)
    }
    return {
      name: resolveContainerName(id),
      data: timeValues.map((timestamp) => values.get(timestamp) ?? null),
    }
  })
  trendChart.setOption(buildTrendOption(timeValues, series), true)
}

function updateCharts() {
  const usage = store.resourceUsage
  const hasData = usage && usage.status !== 'unavailable'
  cpuChart?.setOption(buildPieOption(hasData ? usage.cpuHostPercent : undefined), true)
  memoryChart?.setOption(
    buildPieOption(
      hasData ? usage.memoryPercent : undefined,
      hasData ? usage.memoryWorkingSetBytes : undefined,
      hasData ? usage.memoryLimitBytes : undefined,
    ),
    true,
  )
  updateTrendChart()
}

function initCharts() {
  if (cpuChartRef.value && !cpuChart) cpuChart = echarts.init(cpuChartRef.value)
  if (memoryChartRef.value && !memoryChart) memoryChart = echarts.init(memoryChartRef.value)
  if (trendChartRef.value && !trendChart) trendChart = echarts.init(trendChartRef.value)
  updateCharts()
  if (!resizeObserver)
    resizeObserver = new ResizeObserver(() =>
      [cpuChart, memoryChart, trendChart].forEach((chart) => chart?.resize()),
    )
  ;[cpuChartRef.value, memoryChartRef.value, trendChartRef.value].forEach((element) => {
    if (element) resizeObserver?.observe(element)
  })
}

function toggleContainer(id: string, checked: boolean) {
  const current = new Set(store.overviewSelectedContainerIds)
  if (checked) current.add(id)
  else current.delete(id)
  store.updateOverviewSelectedContainers(Array.from(current))
}

watch(
  () => [
    store.resourceUsage,
    store.overviewHistoryMap,
    store.overviewSelectedContainerIds,
    metricType.value,
    theme.currentTheme,
    locale.value,
  ],
  () => updateCharts(),
  { deep: true },
)

onMounted(() => void nextTick(initCharts))
onUnmounted(() => {
  resizeObserver?.disconnect()
  ;[cpuChart, memoryChart, trendChart].forEach((chart) => chart?.dispose())
})
/** 用户主动重试时重新允许本次失败提示。 */
function retryOverview() {
  store.overviewError = null
  void store.loadOverviewData()
}
/** 用户主动重试时重新允许本次失败提示。 */
function retryHistory() {
  store.overviewHistoryError = null
  void store.fetchOverviewHistoryAll()
}
</script>

<template>
  <div class="docker-overview" data-page="docker-overview">
    <div class="overview-summary" data-ui="overview-summary">
      <div class="summary-item" data-slot="service-status">
        <span class="summary-icon"><VeyIcon name="settings" :size="19" decorative /></span>
        <span class="summary-label">{{ t('app.docker.overview.status') }}</span>
        <VeyTag :type="store.dockerStatus ? 'success' : 'danger'" size="small">
          {{
            store.dockerStatus ? t('app.docker.overview.running') : t('app.docker.overview.stopped')
          }}
        </VeyTag>
      </div>
      <div class="summary-item" data-slot="project-states">
        <span class="summary-icon"><VeyIcon name="folder" :size="19" decorative /></span>
        <span class="summary-label">{{ t('app.docker.overview.projects') }}</span>
        <span
          class="summary-value"
          :class="{ attention: store.projectStates.total > store.projectStates.healthy }"
          >{{
            store.overviewCollectedAt == null
              ? '—'
              : store.projectStates.healthy + '/' + store.projectStates.total
          }}</span
        >
      </div>
      <div class="summary-item" data-slot="container-states">
        <span class="summary-icon"><VeyIcon name="package" :size="19" decorative /></span>
        <span class="summary-label">{{ t('app.docker.overview.containers') }}</span>
        <span
          class="summary-value"
          :class="{ attention: store.containerStates.total > store.containerStates.running }"
          >{{
            store.overviewCollectedAt == null
              ? '—'
              : store.containerStates.running + '/' + store.containerStates.total
          }}</span
        >
      </div>
      <div class="summary-item" data-slot="image-states">
        <span class="summary-icon"><VeyIcon name="image" :size="19" decorative /></span>
        <span class="summary-label">{{ t('app.docker.overview.images') }}</span>
        <span class="summary-value">{{
          store.overviewCollectedAt == null ? '—' : store.imageCounts.total
        }}</span>
      </div>
    </div>

    <div class="overview-content" data-slot="resources">
      <DockerLoadFailure
        v-if="store.overviewError && store.overviewCollectedAt == null"
        @retry="retryOverview"
      />
      <div v-show="!store.overviewError || store.overviewCollectedAt != null" class="resource-grid">
        <VeyCard shadow="never" class="resource-card">
          <div class="gauge">
            <strong>{{ t('app.docker.overview.cpuHostUsage') }}</strong>
            <div ref="cpuChartRef" class="resource-chart" data-ui="cpu-host-chart"></div>
          </div>
        </VeyCard>
        <VeyCard shadow="never" class="resource-card">
          <div class="gauge">
            <strong>{{ t('app.docker.overview.memUsage') }}</strong>
            <div ref="memoryChartRef" class="resource-chart" data-ui="memory-chart"></div>
          </div>
        </VeyCard>
        <VeyCard
          shadow="never"
          class="resource-card resource-wide"
          :content-style="{ display: 'flex', flexDirection: 'column', flex: '1 0 auto' }"
        >
          <div class="resource-toolbar" data-ui="trend-toolbar">
            <VeyTabs
              :model-value="metricType"
              :tabs="metricTabs.map((tab) => ({ label: tab.label, name: tab.type }))"
              @update:model-value="metricType = $event as MetricType"
            />
            <div class="range-actions" data-slot="time-range">
              <VeyButton
                v-for="hours in [1, 6, 12] as const"
                :key="hours"
                size="small"
                :type="store.overviewHistoryHours === hours ? 'primary' : 'secondary'"
                @click="store.setOverviewHistoryHours(hours)"
              >
                {{ t('app.docker.overview.hours', { count: hours }) }}
              </VeyButton>
            </div>
            <div class="selector-wrap" @keydown.esc="isContainerSelectorOpen = false">
              <VeyButton
                size="small"
                :aria-expanded="isContainerSelectorOpen"
                data-ui="toggle-container-selector"
                @click="isContainerSelectorOpen = !isContainerSelectorOpen"
              >
                {{ t('app.docker.overview.containerSelector') }} ({{
                  store.overviewSelectedContainerIds.length
                }}/{{ MAX_OVERVIEW_CONTAINERS }})
              </VeyButton>
              <div
                v-if="isContainerSelectorOpen"
                class="selector-panel"
                data-ui="container-selector"
              >
                <div v-if="store.overviewContainers.length" class="selector-list">
                  <VeyCheckbox
                    v-for="container in store.overviewContainers"
                    :key="container.id"
                    :model-value="store.overviewSelectedContainerIds.includes(container.id)"
                    :disabled="
                      !store.overviewSelectedContainerIds.includes(container.id) &&
                      store.overviewSelectedContainerIds.length >= MAX_OVERVIEW_CONTAINERS
                    "
                    @update:model-value="toggleContainer(container.id, $event)"
                  >
                    <span class="selector-label">{{ container.name }}</span>
                    <VeyTag
                      :type="container.state.toLowerCase() === 'running' ? 'success' : 'info'"
                      size="small"
                    >
                      {{ containerStateLabel(container.state) }}
                    </VeyTag>
                  </VeyCheckbox>
                </div>
                <VeyEmpty v-else :description="t('app.docker.overview.noContainers')" />
              </div>
            </div>
          </div>

          <div class="trend-body">
            <DockerLoadFailure
              v-if="!hasTrend && store.overviewHistoryError"
              @retry="retryHistory"
            />
            <div v-if="!hasTrend && !store.overviewHistoryError" class="trend-empty">
              {{ t('app.docker.overview.noData') }}
            </div>
            <div
              ref="trendChartRef"
              v-show="hasTrend || !store.overviewHistoryError"
              class="resource-chart resource-chart-wide"
              data-ui="trend-chart"
            ></div>
          </div>
        </VeyCard>
      </div>
    </div>
  </div>
</template>

<style scoped>
.docker-overview {
  display: flex;
  flex: 1;
  min-height: 0;
  flex-direction: column;
  overflow: hidden;
  color: var(--vdl-text-primary);
}

.overview-summary {
  display: grid;
  flex-shrink: 0;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: var(--vdl-space-3);
}

.summary-item {
  display: flex;
  min-width: 0;
  min-height: 72px;
  flex-direction: column;
  justify-content: center;
  gap: var(--vdl-space-1);
  padding: var(--vdl-space-3) var(--vdl-space-4);
  position: relative;
  box-sizing: border-box;
  border: 1px solid var(--vdl-border-subtle);
  background: var(--vdl-bg-panel);
  border-radius: var(--vdl-radius-lg);
}
.summary-icon {
  position: absolute;
  right: var(--vdl-space-3);
  top: 50%;
  transform: translateY(-50%);
  display: grid;
  place-items: center;
  border-radius: var(--vdl-radius-md);
  width: 2.25rem;
  height: 2.25rem;
  color: var(--vdl-primary);
  background: var(--vdl-bg-active);
}
.summary-item[data-slot='service-status'] :deep(.vl-tag) {
  align-self: flex-start;
}
.summary-label {
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-body-sm);
}
.summary-value.attention {
  color: var(--vdl-warning);
}
.summary-value {
  font-size: 22px;
  font-weight: 650;
  line-height: 1.1;
}
.resource-toolbar :deep(.vl-tabs-nav) {
  padding: 0 var(--vdl-space-4);
}

.overview-content {
  flex: 1;
  min-height: 0;
  overflow: auto;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  padding-top: var(--vdl-space-3);
}

.resource-grid {
  display: grid;
  flex: 1 0 auto;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  grid-template-rows: auto 1fr;
  gap: var(--vdl-space-3);
}
.resource-card {
  min-width: 0;
}
.resource-wide {
  grid-column: 1 / -1;
}
.gauge {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 48%;
  align-items: center;
  padding-inline-start: var(--vdl-space-3);
  font-size: var(--vdl-font-body-sm);
}
.trend-body {
  position: relative;
  flex: 1;
  min-height: 210px;
}
.trend-empty {
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-body-sm);
}
.resource-chart {
  width: 100%;
  height: 128px;
}
.resource-chart-wide {
  /* 让容器决定绘图区高度，避免旧画布尺寸阻碍窗口缩小。 */
  position: absolute;
  inset: 0;
  height: 100%;
}
.resource-toolbar {
  background: var(--vdl-bg-panel);
  border: 1px solid var(--vdl-border-default);
  padding: var(--vdl-space-2);
  border-radius: var(--vdl-radius-md);
  position: relative;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--vdl-space-3);
  margin-bottom: var(--vdl-space-2);
}
.resource-toolbar :deep(.vl-tabs) {
  min-width: 0;
  flex: 1;
}
.range-actions {
  display: flex;
  gap: var(--vdl-space-1);
}
.selector-wrap {
  position: relative;
}
.selector-panel {
  position: absolute;
  z-index: 20;
  top: calc(100% + var(--vdl-space-2));
  right: 0;
  width: min(300px, 90cqi);
  max-height: 280px;
  overflow: auto;
  padding: var(--vdl-space-3);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-panel);
  box-shadow: var(--vdl-shadow-panel);
}
.selector-list {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-2);
}
.selector-list :deep(.vl-checkbox) {
  width: 100%;
}
.selector-list :deep(.vl-checkbox-label) {
  display: flex;
  min-width: 0;
  flex: 1;
  align-items: center;
  justify-content: space-between;
  gap: var(--vdl-space-2);
}
.selector-label {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

@container docker-content (max-width: 760px) {
  .overview-summary {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .summary-icon {
    width: 2rem;
    height: 2rem;
  }
}
@container docker-content (max-width: 390px) {
  .summary-icon {
    display: none;
  }
}
@container docker-content (max-width: 640px) {
  .resource-grid {
    grid-template-columns: 1fr;
    grid-template-rows: auto auto 1fr;
  }
  .resource-wide {
    grid-column: auto;
  }
  .resource-toolbar {
    align-items: stretch;
    flex-direction: column;
  }
  .selector-wrap,
  .selector-wrap :deep(.vl-button) {
    width: 100%;
  }
  .selector-panel {
    right: auto;
    left: 0;
    width: min(300px, 90cqi);
  }
}
</style>
