<script setup lang="ts">
/** 逻辑核心共用采样时轴和 0–100% 纵轴，使用轻量 SVG 避免每核创建图表实例。 */
import { computed, onMounted, onBeforeUnmount, ref } from 'vue'
import type { Observation } from '@/composables/useSystemMonitor'
import { formatReading } from './chartOptions'

const props = defineProps<{ cores: [string, number | null][]; samples: Observation[] }>()
const grid = ref<HTMLElement>()
const size = ref({ width: 0, height: 0 })
let observer: ResizeObserver | undefined
onMounted(() => {
  if (!grid.value) return
  observer = new ResizeObserver(([entry]) => {
    if (entry) size.value = { width: entry.contentRect.width, height: entry.contentRect.height }
  })
  observer.observe(grid.value)
})
onBeforeUnmount(() => observer?.disconnect())

/** 优先使用完整行，按宽高比和空位选择列数。核心过多时滚动网格，保留底部摘要。 */
const columns = computed(() => {
  const { width, height } = size.value
  const count = props.cores.length
  const limit = Math.min(count, Math.floor((width + 8) / 96))
  let best = 1
  let score = Infinity
  for (let cols = 1; cols <= limit; cols++) {
    const rows = Math.ceil(count / cols)
    const aspect = width / cols / Math.max(1, height / rows)
    const cost = Math.abs(Math.log(aspect / 1.65)) + ((rows * cols - count) / count) * 5
    if (cost < score) {
      score = cost
      best = cols
    }
  }
  return best
})

/** 同一时刻的各核共用横坐标。缺采期间不拉伸曲线。 */
const times = computed(() => {
  const start = props.samples[0]?.frame.sampledAt ?? 0
  const duration = Math.max(2000, (props.samples.at(-1)?.frame.sampledAt ?? start) - start)
  return props.samples.map(({ frame }) => ((frame.sampledAt - start) * 100) / duration)
})

/** 逐段封闭面积，在重连与核心下线处中断，缺失值不参与填充。 */
const traces = computed(() =>
  props.cores.map(([name, value]) => {
    let line = '',
      area = '',
      segment = '',
      end = 0
    /** 仅闭合当前连续区间的填充，折线本身不连接基线。 */
    function finish() {
      if (segment) area += segment + 'L' + end + ' 100Z'
      segment = ''
    }
    props.samples.forEach(({ frame, gap }, i) => {
      const reading = frame.cores[name]
      if (gap || reading == null) finish()
      if (reading == null) return
      end = Number(times.value[i]!.toFixed(2))
      const point = end + ' ' + (100 - reading).toFixed(2)
      line += (segment ? 'L' : 'M') + point
      if (!segment) segment = 'M' + end + ' 100'
      segment += 'L' + point
    })
    finish()
    return { name, value, line, area }
  }),
)

const hover = ref<{ name: string; ratio: number }>()
/** 按实际采样时间找最近点，提示信息随新采样同步更新。 */
const cursor = computed(() => {
  const pointer = hover.value
  if (!pointer || !times.value.length) return
  const x = pointer.ratio * 100
  const index = times.value.reduce(
    (best, time, i) => (Math.abs(time - x) < Math.abs(times.value[best]! - x) ? i : best),
    0,
  )
  const frame = props.samples[index]!.frame
  return {
    name: pointer.name,
    x: times.value[index]!,
    time: new Date(frame.sampledAt).toLocaleTimeString([], { hour12: false }),
    value: formatReading(frame.cores[pointer.name]),
  }
})
/** 使用绘图区相对位置，缩放窗口后无需缓存每个核心的像素宽度。 */
function inspect(event: PointerEvent, name: string) {
  const rect = (event.currentTarget as SVGSVGElement).getBoundingClientRect()
  hover.value = { name, ratio: (event.clientX - rect.left) / rect.width }
}
</script>

<template>
  <div
    ref="grid"
    class="cpu-grid"
    data-ui="cpu-cores"
    :style="{ gridTemplateColumns: 'repeat(' + columns + ',minmax(0,1fr))' }"
  >
    <div
      v-for="core in traces"
      :key="core.name"
      class="core"
      data-ui="cpu-core"
      :data-core="core.name"
    >
      <div class="caption">
        <span>CPU {{ core.name.slice(3) }}</span
        ><strong>{{ formatReading(core.value) }}</strong>
      </div>
      <svg
        viewBox="0 0 100 100"
        preserveAspectRatio="none"
        aria-hidden="true"
        @pointermove="inspect($event, core.name)"
        @pointerleave="hover = undefined"
      >
        <path :d="core.area" fill="currentColor" opacity=".13" />
        <path
          :d="core.line"
          stroke="currentColor"
          stroke-width="1.5"
          vector-effect="non-scaling-stroke"
          fill="none"
        />
        <line
          v-if="cursor?.name === core.name"
          :x1="cursor.x"
          :x2="cursor.x"
          y1="0"
          y2="100"
          stroke="currentColor"
          vector-effect="non-scaling-stroke"
        />
      </svg>
      <div v-if="cursor?.name === core.name" class="tip" data-ui="core-sample">
        {{ cursor.time }} · {{ cursor.value }}
      </div>
    </div>
  </div>
</template>
<style scoped>
.cpu-grid {
  flex: 1;
  min-height: 0;
  overflow: auto;
  display: grid;
  gap: 8px;
  grid-auto-rows: minmax(68px, 1fr);
  align-content: stretch;
}
.core {
  container-type: inline-size;
  position: relative;
  min-width: 0;
  display: flex;
  flex-direction: column;
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-sm);
  overflow: hidden;
}
.caption,
.tip {
  font-size: var(--vdl-font-caption);
  padding: 4px 6px;
  line-height: 16px;
}
.caption {
  display: flex;
  justify-content: space-between;
  gap: 2px;
  color: var(--vdl-text-secondary);
}
strong {
  color: var(--vdl-text-primary);
}
svg {
  display: block;
  width: 100%;
  flex: 1;
  min-height: 0;
  color: var(--vdl-primary);
  cursor: crosshair;
  background-image:
    linear-gradient(to right, var(--vdl-border-subtle) 1px, transparent 1px),
    linear-gradient(to bottom, var(--vdl-border-subtle) 1px, transparent 1px);
  background-size: 12.5% 25%;
}
.tip {
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  padding-inline: 1px;
  pointer-events: none;
  background: var(--vdl-bg-sunken);
  color: var(--vdl-text-primary);
  text-align: center;
}
@container (max-width: 105px) {
  .caption,
  .tip {
    font-size: 11px;
    padding-inline: 2px;
  }
}
</style>
