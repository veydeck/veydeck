/** 主机与设备曲线的数据口径。 */
import { it, expect } from 'vitest'
import { aggregate, chartOptions, formatReading, sparkline } from '../chartOptions'
import { buildChartTheme } from '@/stores/theme'
import type { MonitorSnapshot } from '@/api/generated'

const device = {
  name: 'eth0',
  inputBytes: 0,
  outputBytes: 20,
  inputPerSecond: 0,
  outputPerSecond: 10,
  iops: null,
  included: true,
}
it('整机统计排除虚拟接口，仍能单独观察指定网卡', () => {
  const list = [device, { ...device, name: 'br0', included: false, outputPerSecond: 50 }]
  expect(aggregate(list, 'outputPerSecond')).toBe(10)
  expect(aggregate(list, 'outputPerSecond', 'br0')).toBe(50)
  expect(aggregate(list, 'outputPerSecond', 'removed')).toBeNull()
  expect(aggregate(list, 'inputPerSecond')).toBe(0)
  expect(aggregate(list, 'iops')).toBeNull()
})
it('真零、未知速率与小于每秒一字节分别显示', () => {
  expect(formatReading(null, 'rate')).toBe('—')
  expect(formatReading(0)).toBe('0.0%')
  expect(formatReading(0.5, 'rate')).toBe('0.50 B/s')
})
it('主图和导航缩略图均保留断点', () => {
  const samples = [1000, 3000, 6000].map((sampledAt, i) => ({
    frame: { sampledAt } as MonitorSnapshot,
    gap: i === 2,
  }))
  const values = [0, 10, 20]
  const options = chartOptions(
    samples,
    [{ name: 'CPU', values, color: 'blue' }],
    true,
    buildChartTheme('light'),
  )
  expect(options.series[0]?.data).toEqual([
    [1000, 0],
    [3000, 10],
    [5999, null],
    [6000, 20],
  ])
  expect(options.series[0]?.connectNulls).toBe(false)
  expect(sparkline(samples, values, 100).match(/M/g)).toHaveLength(2)
})
