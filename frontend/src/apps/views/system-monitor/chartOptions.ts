/** 监控曲线与摘要共用同一组设备选择、缺失值和单位规则。 */
import type { DeviceActivity, MonitorSnapshot } from '@/api/generated'
import type { Observation } from '@/composables/useSystemMonitor'
import type { buildChartTheme } from '@/stores/theme'
import { formatBytes, formatScaledThroughput, resolveThroughputUnit } from '@/utils/units'

export type Resource = 'cpu' | 'memory' | 'diskIo' | 'network'
export type Reading = number | null
export interface Trace {
  name: string
  color: string
  values: Reading[]
}

/** 聚合设备不忽略未知速率，避免把缺采当作整机零流量。 */
export function aggregate(
  devices: DeviceActivity[],
  key: 'inputPerSecond' | 'outputPerSecond' | 'iops' | 'inputBytes' | 'outputBytes',
  selected = '',
): Reading {
  const scope = devices.filter((d) => (selected ? d.name === selected : d.included))
  if (!scope.length) return null
  let total = 0
  for (const device of scope) {
    const value = device[key]
    if (value === null) return null
    total += value
  }
  return total
}

/** 选定设备在某个时间点不存在时保留断点。 */
export function readings(
  frame: MonitorSnapshot,
  resource: Resource,
  selected = '',
  swap = false,
): Reading[] {
  if (resource === 'cpu') return [frame.cpu.cpuPercent]
  if (resource === 'memory') return [swap ? frame.memory.swapPercent : frame.memory.usagePercent]
  const devices = resource === 'diskIo' ? frame.disks : frame.interfaces
  return [
    aggregate(devices, 'inputPerSecond', selected),
    aggregate(devices, 'outputPerSecond', selected),
  ]
}

/** 使用与主图一致的断点，只生成有效线段。 */
export function sparkline(samples: Observation[], values: Reading[], maximum: number) {
  const start = samples[0]?.frame.sampledAt ?? 0
  const duration = Math.max(2000, (samples.at(-1)?.frame.sampledAt ?? start) - start)
  let pen = false
  return samples
    .map(({ gap, frame }, index) => {
      const value = values[index]
      if (value == null) {
        pen = false
        return ''
      }
      const command = pen && !gap ? 'L' : 'M'
      pen = true
      return (
        command +
        (((frame.sampledAt - start) / duration) * 100).toFixed(1) +
        ' ' +
        (30 - (value / Math.max(1, maximum)) * 28).toFixed(1)
      )
    })
    .join(' ')
}

/** 保留零值并为首次采样提供占位。 */
export function formatReading(
  value: Reading | undefined,
  unit: 'percent' | 'bytes' | 'rate' | 'number' = 'percent',
) {
  if (value == null) return '—'
  if (unit === 'bytes') return formatBytes(value)
  if (unit === 'rate') {
    const scale = resolveThroughputUnit([value])
    return formatScaledThroughput(value, scale.base) + ' ' + scale.unit
  }
  return unit === 'percent' ? value.toFixed(1) + '%' : String(+value.toFixed(2))
}

/** 以实际时间绘制。重连前插入空值，让 ECharts 在两个有效样本之间断开。 */
export function chartOptions(
  samples: Observation[],
  traces: Trace[],
  percent: boolean,
  theme: ReturnType<typeof buildChartTheme>,
) {
  const last = samples.at(-1)?.frame.sampledAt ?? Date.now()
  const span = Math.max(30000, Math.min(300000, last - (samples[0]?.frame.sampledAt ?? last)))
  const scale = resolveThroughputUnit(traces.flatMap((t) => t.values.map((v) => v ?? 0)))
  return {
    animation: false,
    grid: { left: 8, right: 16, top: 12, bottom: 6, containLabel: true },
    tooltip: {
      trigger: 'axis',
      confine: true,
      backgroundColor: theme.tooltipBackground,
      borderColor: theme.tooltipBorder,
      textStyle: { color: theme.titleColor },
      valueFormatter: (value: unknown) =>
        formatReading(typeof value === 'number' ? value : null, percent ? 'percent' : 'rate'),
    },
    xAxis: {
      type: 'time',
      min: last - span,
      max: last,
      splitNumber: 3,
      axisLabel: {
        hideOverlap: true,
        color: theme.textColor,
        fontSize: 10,
        formatter: '{HH}:{mm}:{ss}',
      },
      axisLine: { lineStyle: { color: theme.gridLineColor } },
      axisTick: { show: false },
    },
    yAxis: {
      type: 'value',
      min: 0,
      max: percent ? 100 : undefined,
      interval: percent ? 25 : undefined,
      splitNumber: 3,
      axisLabel: {
        fontSize: 10,
        color: theme.textColor,
        formatter: (v: number) =>
          percent ? v + '%' : formatScaledThroughput(v, scale.base) + ' ' + scale.unit,
      },
      splitLine: { lineStyle: { color: theme.gridLineColor } },
    },
    series: traces.map((trace) => ({
      type: 'line',
      name: trace.name,
      showSymbol: samples.length <= 2,
      symbolSize: 5,
      connectNulls: false,
      itemStyle: { color: trace.color },
      lineStyle: { width: 2 },
      areaStyle: { opacity: 0.08 },
      data: samples.flatMap(({ frame, gap }, i) => {
        const point = [frame.sampledAt, trace.values[i]]
        return gap && i > 0 ? [[frame.sampledAt - 1, null], point] : [point]
      }),
    })),
  }
}
