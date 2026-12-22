<script setup lang="ts">
/** 节点实时监控窗口。导航只切换观察视角，全部资源始终使用同一份快照。 */
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { LineChart } from 'echarts/charts'
import { GridComponent, TooltipComponent } from 'echarts/components'
import { use } from 'echarts/core'
import { CanvasRenderer } from 'echarts/renderers'
import { buildChartTheme, useThemeStore } from '@/stores/theme'
import { useToastStore } from '@/stores/toast'
import { useNodeStore } from '@/stores/node'
import { useWindowManagerStore } from '@/stores/window-manager'
import { useSystemMonitor } from '@/composables/useSystemMonitor'
import { VeyButton, VeySelect } from '@/components/ui'
import CpuCoreGrid from './CpuCoreGrid.vue'
import MonitorChartPanel from './MonitorChartPanel.vue'
import {
  aggregate,
  chartOptions,
  formatReading as fmt,
  readings,
  sparkline,
  type Resource,
} from './chartOptions'

use([LineChart, GridComponent, TooltipComponent, CanvasRenderer])
const props = defineProps<{
  windowId?: string
  isMaximized?: boolean
  payload?: Record<string, unknown>
}>()
const { t } = useI18n()
/** 监控分区与指标使用同一组翻译键。 */
const label = (key: string) => t('app.systemMonitor.' + key)
const windows = useWindowManagerStore()
const nodes = useNodeStore()
const nodeId =
  typeof props.payload?.nodeId === 'string' ? props.payload.nodeId : nodes.currentNodeId || 'local'
const nodeName = computed(() => nodes.nodes.find((node) => node.id === nodeId)?.name || nodeId)
const paused = computed(
  () => windows.openWindows.find((w) => w.id === props.windowId)?.isMinimized ?? false,
)
const { samples, current, status } = useSystemMonitor(nodeId, paused)
const toast = useToastStore()
/** 重试期间只计时一次，恢复、最小化或关闭时撤销待发提醒。 */
watch(
  status,
  (state, _, cleanup) => {
    if (state !== 'reconnecting') return
    const timer = setTimeout(() => toast.warning(label('streamInterrupted')), 5000)
    cleanup(() => clearTimeout(timer))
  },
  { immediate: true },
)
const themeStore = useThemeStore()
const theme = computed(() => buildChartTheme(themeStore.currentTheme))
const resources: Resource[] = ['cpu', 'memory', 'diskIo', 'network']
const active = ref<Resource | 'overview'>('overview')
const cpuMode = ref<'overall' | 'cores'>('overall')
const showCores = computed(() => active.value === 'cpu' && cpuMode.value === 'cores')
const chartArea = ref<HTMLElement>()
/** 面板切换会销毁原图表，键盘焦点跟随当前选中的视图。 */
async function selectCpuMode(mode: 'overall' | 'cores') {
  if (mode === cpuMode.value) return
  cpuMode.value = mode
  await nextTick()
  chartArea.value
    ?.querySelector<HTMLButtonElement>('.cpu-mode [aria-pressed="true"]')
    ?.focus({ preventScroll: true })
}
const device = ref('')
const memoryType = ref('physical')
const swap = computed(() => memoryType.value === 'swap')
const devices = computed(() =>
  active.value === 'diskIo' ? (current.value?.disks ?? []) : (current.value?.interfaces ?? []),
)
const deviceOptions = computed(() => [
  { value: '', label: label(active.value === 'diskIo' ? 'allDisks' : 'allInterfaces') },
  ...devices.value.map((d) => ({ value: d.name, label: d.name })),
])
const hasSwap = computed(() => (current.value?.memory.swapTotalBytes ?? 0) > 0)
watch(active, () => {
  device.value = ''
  memoryType.value = 'physical'
})
watch(devices, (list) => {
  if (!list.some((d) => d.name === device.value)) device.value = ''
})
watch(hasSwap, (available) => {
  if (!available) memoryType.value = 'physical'
})
if (props.windowId)
  windows.updateWindowRuntimeState(props.windowId, {
    allowsNodeSwitch: false,
    blockLevel: 'open',
    blockReason: label('guardOpen'),
    busy: false,
  })

/** 保留窗口节点，触发新窗口和已打开窗口相同的诊断动作。 */
function inspect() {
  windows.openWindowWithPayload('process-manager', { nodeId, monitorTarget: active.value })
}

/** 左栏总是整机读数，详情的设备选择只影响右侧图表。 */
function seriesFor(key: Resource, selected = '', useSwap = false) {
  const colors = theme.value
  const names =
    key === 'diskIo' ? ['read', 'write'] : key === 'network' ? ['receive', 'send'] : ['usage']
  const palette =
    key === 'memory'
      ? [colors.success]
      : key === 'network'
        ? [colors.success, colors.primary]
        : key === 'diskIo'
          ? [colors.warning, colors.primary]
          : [colors.primary]
  const rows = samples.value.map(({ frame }) => readings(frame, key, selected, useSwap))
  const percent = names.length === 1
  const traces = names.map((name, i) => ({
    name: label(name),
    color: palette[i]!,
    values: rows.map((row) => row[i] ?? null),
  }))
  const maximum = percent
    ? 100
    : Math.max(1, ...traces.flatMap((trace) => trace.values.map((v) => v ?? 0)))
  return {
    key,
    traces,
    percent,
    summary: traces.map((trace) => ({
      name: trace.name,
      color: trace.color,
      value: fmt(trace.values.at(-1), percent ? 'percent' : 'rate'),
      path: sparkline(samples.value, trace.values, maximum),
    })),
  }
}
const navigation = computed(() => resources.map((key) => seriesFor(key)))
const charts = computed(() => {
  const key = active.value
  const items = key === 'overview' ? navigation.value : [seriesFor(key, device.value, swap.value)]
  return items.map((item) => ({
    ...item,
    options: chartOptions(samples.value, item.traces, item.percent, theme.value),
  }))
})
const uptime = computed(() => {
  const seconds = current.value?.uptimeSeconds
  return seconds == null
    ? '—'
    : t('app.systemMonitor.duration', {
        d: Math.floor(seconds / 86400),
        h: Math.floor(seconds / 3600) % 24,
        m: Math.floor(seconds / 60) % 60,
      })
})
const cores = computed(() =>
  Object.entries(current.value?.cores ?? {}).sort(
    ([a], [b]) => Number(a.slice(3)) - Number(b.slice(3)),
  ),
)
const load = computed(() => current.value?.load.map((n) => fmt(n, 'number')).join(' / ') ?? '—')
const memory = computed(() => current.value?.memory)
const segments = computed(() => {
  const m = memory.value
  if (!m?.totalBytes) return []
  const fields = [
    ['other', m.otherUsedBytes, theme.value.primary],
    ['buffers', m.buffersBytes, theme.value.warning],
    ['cached', m.cachedBytes, theme.value.success],
    ['free', m.freeBytes, theme.value.pieTrack],
  ] as const
  if (fields.some(([, value]) => value == null)) return []
  return fields.map(([key, value, color]) => ({
    name: label(key),
    value: fmt(value, 'bytes'),
    color,
    width: (value! / m.totalBytes!) * 100 + '%',
  }))
})
/** 详情区的数字与曲线使用相同的资源范围。 */
const facts = computed<[string, string][]>(() => {
  const frame = current.value
  if (!frame) return []
  const m = frame.memory
  switch (active.value) {
    case 'overview':
      return [
        [label('load') + ' · ' + label('loadHint'), load.value],
        [label('cores'), String(cores.value.length || '—')],
        [label('uptime'), uptime.value],
      ]
    case 'cpu':
      return [
        [label('user'), fmt(frame.cpu.userPercent)],
        [label('system'), fmt(frame.cpu.systemPercent)],
        [label('wait'), fmt(frame.cpu.ioWaitPercent)],
        [label('cores'), String(cores.value.length || '—')],
        [label('load') + ' · ' + label('loadHint'), load.value],
      ]
    case 'memory':
      return swap.value
        ? [
            [label('total'), fmt(m.swapTotalBytes, 'bytes')],
            [label('used'), fmt(m.swapUsedBytes, 'bytes')],
            [label('free'), fmt(m.swapFreeBytes, 'bytes')],
          ]
        : [
            [label('total'), fmt(m.totalBytes, 'bytes')],
            [label('used'), fmt(m.usedBytes, 'bytes')],
            [label('available'), fmt(m.availableBytes, 'bytes')],
            [label('swap'), fmt(m.swapUsedBytes, 'bytes')],
          ]
    case 'diskIo':
      return [['IOPS', fmt(aggregate(frame.disks, 'iops', device.value), 'number')]]
    case 'network':
      return [
        [label('rxTotal'), fmt(aggregate(frame.interfaces, 'inputBytes', device.value), 'bytes')],
        [label('txTotal'), fmt(aggregate(frame.interfaces, 'outputBytes', device.value), 'bytes')],
      ]
  }
  return []
})
const isIo = computed(() => active.value === 'diskIo' || active.value === 'network')
const missing = computed(() =>
  charts.value.some((chart) => chart.traces.some((trace) => trace.values.at(-1) == null)),
)
</script>

<template>
  <div data-page="system-monitor" class="monitor">
    <nav data-ui="resource-navigation" :aria-label="label('appName')">
      <button
        type="button"
        data-ui="monitor-overview"
        :aria-pressed="active === 'overview'"
        @click="active = 'overview'"
      >
        <span class="overview-icon" aria-hidden="true"><i v-for="n in 4" :key="n" /></span
        >{{ label('overview') }}
      </button>
      <button
        v-for="item in navigation"
        :key="item.key"
        type="button"
        data-ui="monitor-resource"
        :data-resource="item.key"
        :aria-pressed="active === item.key"
        @click="active = item.key"
      >
        <strong>{{ label(item.key) }}</strong>
        <svg viewBox="0 0 100 32" preserveAspectRatio="none" aria-hidden="true">
          <path
            v-for="trace in item.summary"
            :key="trace.name"
            :d="trace.path"
            :stroke="trace.color"
            fill="none"
            stroke-width="1.6"
            vector-effect="non-scaling-stroke"
          />
        </svg>
        <span v-for="trace in item.summary" :key="trace.name" class="readout"
          ><i :style="{ background: trace.color }" />{{ item.percent ? '' : trace.name }}
          {{ trace.value }}</span
        >
      </button>
    </nav>
    <div class="workspace">
      <header data-ui="monitor-header">
        <h2>{{ label(active) }}</h2>
        <span class="node" :title="nodeName">{{ nodeName }}</span>
        <span role="status" :data-status="status"><i />{{ label(status) }}</span>
        <VeyButton
          v-if="active === 'cpu' || active === 'memory' || active === 'network'"
          data-ui="monitor-inspect"
          @click="inspect"
          >{{ label(active + 'Action') }}</VeyButton
        >
      </header>
      <main :class="{ detail: active !== 'overview' }" data-ui="monitor-content">
        <div class="tools">
          <span>{{ label('session') }}</span>
          <time
            v-if="current"
            data-ui="monitor-sampled-at"
            :datetime="new Date(current.sampledAt).toISOString()"
            >{{ new Date(current.sampledAt).toLocaleTimeString([], { hour12: false }) }}</time
          >
          <span v-if="status === 'live' && missing" data-ui="missing-sample">{{
            label(samples.at(-1)?.gap ? 'waiting' : 'unavailable')
          }}</span>
          <span
            v-if="active === 'cpu' && current?.cpuModel"
            class="cpu-model"
            data-ui="cpu-model"
            :title="current.cpuModel"
            >{{ current.cpuModel }}</span
          >
          <VeySelect
            v-if="isIo"
            v-model="device"
            :disabled="!devices.length"
            class="picker"
            data-ui="monitor-device"
            :aria-label="label(active === 'diskIo' ? 'selectDisk' : 'selectInterface')"
            :options="deviceOptions"
          />
          <VeySelect
            v-if="active === 'memory' && hasSwap"
            v-model="memoryType"
            class="picker"
            data-ui="monitor-memory"
            :aria-label="label('memory')"
            :options="[
              { value: 'physical', label: label('memory') },
              { value: 'swap', label: label('swap') },
            ]"
          />
        </div>
        <div ref="chartArea" class="charts" data-ui="resource-charts">
          <MonitorChartPanel
            v-for="chart in charts"
            :key="showCores ? 'cores' : chart.key"
            :data-resource="chart.key"
            :title="
              active === 'cpu'
                ? label('cpuUsage')
                : label(chart.key === 'memory' && swap ? 'swap' : chart.key)
            "
            :options="chart.options"
          >
            <template #default>
              <div class="values">
                <span v-for="trace in chart.summary" :key="trace.name" class="readout"
                  ><i :style="{ background: trace.color }" />{{ chart.percent ? '' : trace.name }}
                  <b>{{ trace.value }}</b></span
                >
              </div>
              <div
                v-if="active === 'cpu'"
                class="cpu-mode"
                role="group"
                :aria-label="label('cpuUsage')"
                data-ui="cpu-mode"
              >
                <VeyButton
                  size="small"
                  :type="cpuMode === 'overall' ? 'primary' : 'secondary'"
                  data-ui="cpu-overall"
                  :aria-pressed="cpuMode === 'overall'"
                  @click="selectCpuMode('overall')"
                >
                  {{ label('overall') }}
                </VeyButton>
                <VeyButton
                  size="small"
                  :type="showCores ? 'primary' : 'secondary'"
                  data-ui="cpu-logical"
                  :aria-pressed="showCores"
                  @click="selectCpuMode('cores')"
                >
                  {{ label('cores') }}
                </VeyButton>
              </div>
            </template>
            <template v-if="showCores" #body>
              <CpuCoreGrid v-if="cores.length" :cores="cores" :samples="samples" />
              <span v-else data-ui="cpu-empty">{{
                label(current ? 'unavailable' : 'waiting')
              }}</span>
            </template>
          </MonitorChartPanel>
        </div>
        <dl class="facts" data-ui="monitor-facts">
          <div v-for="[name, value] in facts" :key="name">
            <dt>{{ name }}</dt>
            <dd>{{ value }}</dd>
          </div>
        </dl>
        <section
          v-if="active === 'memory' && !swap && segments.length"
          data-ui="memory-composition"
        >
          <h3>{{ label('composition') }}</h3>
          <div class="bar">
            <div
              v-for="segment in segments"
              :key="segment.name"
              :style="{ width: segment.width, background: segment.color }"
            />
          </div>
          <div class="values">
            <span class="readout" v-for="segment in segments" :key="segment.name"
              ><i :style="{ background: segment.color }" />{{ segment.name }}
              {{ segment.value }}</span
            >
          </div>
        </section>
        <section v-if="isIo" data-ui="device-list">
          <h3>{{ label(active === 'diskIo' ? 'selectDisk' : 'selectInterface') }}</h3>
          <span v-if="!devices.length && status === 'live'" data-ui="monitor-no-device">{{
            label('noDevice')
          }}</span>
          <div v-if="devices.length" class="devices">
            <button
              type="button"
              v-for="item in devices"
              :key="item.name"
              :aria-pressed="device === item.name"
              @click="device = device === item.name ? '' : item.name"
            >
              <strong>{{ item.name }}</strong
              ><span
                >{{ label(active === 'diskIo' ? 'read' : 'receive') }}
                {{ fmt(item.inputPerSecond, 'rate') }}</span
              ><span
                >{{ label(active === 'diskIo' ? 'write' : 'send') }}
                {{ fmt(item.outputPerSecond, 'rate') }}</span
              >
            </button>
          </div>
          <p v-if="devices.length">
            {{ label('included') }} ·
            {{
              devices
                .filter((d) => d.included)
                .map((d) => d.name)
                .join(', ') || '—'
            }}
          </p>
        </section>
      </main>
    </div>
  </div>
</template>
<style scoped>
.monitor {
  display: flex;
  height: 100%;
  min-height: 0;
  container-type: inline-size;
  background: var(--vdl-bg-panel);
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-body-sm);
  font-variant-numeric: tabular-nums;
}
nav {
  flex: 0 0 180px;
  overflow: auto;
  padding: var(--vdl-space-3);
  border-right: 1px solid var(--vdl-border-default);
  background: var(--vdl-bg-muted);
}
:is(nav, .devices) button {
  font: inherit;
  color: inherit;
  cursor: pointer;
  text-align: left;
  background: transparent;
  border: 1px solid transparent;
  border-radius: var(--vdl-radius-md);
}
nav button {
  width: 100%;
  display: flex;
  flex-direction: column;
  gap: 5px;
  padding: 10px 12px;
  margin-bottom: 4px;
}
:is(nav, .devices) button:hover {
  background: var(--vdl-bg-card);
  border-color: var(--vdl-border-default);
}
:is(nav, .devices) button[aria-pressed='true'] {
  background: var(--vdl-bg-active);
  border-color: var(--vdl-primary);
}
:is(nav, .devices) button:focus-visible {
  outline: 2px solid var(--vdl-primary);
}
nav button:first-child {
  flex-direction: row;
  align-items: center;
  gap: 10px;
  font-weight: 600;
}
.overview-icon {
  display: grid;
  grid-template-columns: repeat(2, 6px);
  gap: 2px;
}
.overview-icon i {
  height: 6px;
  border-radius: 1px;
  background: var(--vdl-primary);
}
svg {
  width: 100%;
  height: 32px;
}
.readout,
.values,
header,
.tools,
[role='status'] {
  display: flex;
  align-items: center;
  gap: 6px;
}
.readout {
  white-space: nowrap;
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-secondary);
}
.readout i,
[role='status'] i {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: currentColor;
}
.workspace {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
}
header {
  padding: var(--vdl-space-3) var(--vdl-space-4);
  min-height: 52px;
  gap: 14px;
  border-bottom: 1px solid var(--vdl-border-default);
  flex-wrap: wrap;
}
h2,
h3,
p,
dl,
dd {
  margin: 0;
}
h2 {
  font-size: 16px;
}
h3 {
  font-size: var(--vdl-font-body);
  margin-bottom: 12px;
}
.node {
  flex: 1;
  min-width: 3em;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.node,
.tools,
dt,
section span,
p {
  color: var(--vdl-text-secondary);
}
[role='status'] {
  color: var(--vdl-warning);
}
[data-status='live'] {
  color: var(--vdl-success);
}
main {
  padding: 12px 16px 16px;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  overflow: auto;
  flex: 1;
}
.tools {
  gap: var(--vdl-space-3);
  flex-wrap: wrap;
}
.picker {
  width: 190px;
  margin-left: auto;
}
.charts {
  min-height: 340px;
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  grid-template-rows: repeat(2, minmax(164px, 1fr));
  flex: 1;
  gap: var(--vdl-space-3);
}
.detail .charts {
  min-height: 220px;
  display: flex;
  flex: 1 0 220px;
}
.values {
  gap: var(--vdl-space-3);
  flex-wrap: wrap;
}
.values b {
  font-size: var(--vdl-font-body);
  color: var(--vdl-text-primary);
}
.facts {
  display: flex;
  gap: 14px 26px;
  flex-wrap: wrap;
  justify-content: space-between;
  padding: 12px 0 0;
  border-top: 1px solid var(--vdl-border-default);
}
dd {
  font-size: 16px;
  font-weight: 600;
  margin-top: 5px;
}
section {
  padding-top: 8px;
}
.cpu-model {
  margin-left: auto;
  min-width: 0;
  max-width: 100%;
  text-align: right;
  color: var(--vdl-text-primary);
  font-weight: 600;
  overflow-wrap: anywhere;
}
.cpu-mode {
  display: flex;
  gap: var(--vdl-space-1);
  margin-left: auto;
  flex-wrap: wrap;
}
.bar {
  display: flex;
  overflow: hidden;
  height: 18px;
  border-radius: var(--vdl-radius-sm);
  margin-bottom: 10px;
}
.devices {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(205px, 1fr));
  gap: 8px;
}
.devices button {
  display: grid;
  gap: 5px;
  padding: var(--vdl-space-3);
  border-color: var(--vdl-border-default);
  overflow-wrap: anywhere;
}
p {
  margin-top: 12px;
  overflow-wrap: anywhere;
}
@container (max-width:900px) {
  nav {
    flex-basis: 155px;
    padding: 6px;
  }
  nav button {
    padding: 8px;
  }
  main {
    padding: var(--vdl-space-3);
  }
  .charts {
    gap: 8px;
  }
}
@container (max-width:760px) {
  .charts {
    grid-template-columns: 1fr;
    grid-template-rows: repeat(4, 200px);
    min-height: 824px;
  }
}
</style>
