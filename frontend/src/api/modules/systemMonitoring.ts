/**
 * @file systemMonitoring.ts
 * @description 系统监控领域 API，仅通过 Master 的单节点语义网关访问。
 */

import http from '@/api'
import type {
  SystemMonitoringCurrent,
  SystemMonitoringSeriesPage,
  SystemMonitoringSettings,
} from '@/api/generated'

export type SystemMonitoringRange = '1h' | '6h' | '24h' | '3d' | '7d'

export interface SystemMonitoringSettingsUpdate {
  historyCollectionEnabled: boolean
  retentionDays: 1 | 3 | 7
  sampleIntervalMinutes: number
}

/** 节点侧后台清理任务摘要。 */
export interface MonitoringCleanupTask {
  id: string
  createdAt: string
  finishedAt: string | null
  status: 'queued' | 'running' | 'succeeded' | 'failed'
  error: string | null
}

export interface ClearSystemMonitoringHistoryResult {
  clearedSampleCount: number
}

const nodePath = (nodeId: string, suffix: string) =>
  `/node/${encodeURIComponent(nodeId || 'local')}/system-monitoring${suffix}`

export const systemMonitoringApi = {
  /** 读取当前指标组的实时缓存，不触发主机采样。 */
  fetchCurrent(nodeId: string, group: SystemMonitoringCurrent['group']) {
    return http.get<SystemMonitoringCurrent>(nodePath(nodeId, '/current'), { group })
  },
  fetchSeries(
    nodeId: string,
    range: SystemMonitoringRange,
    group: SystemMonitoringSeriesPage['group'],
  ) {
    return http.get<SystemMonitoringSeriesPage>(nodePath(nodeId, '/series'), {
      range,
      group,
      sort: 'asc',
      limit: 20200,
    })
  },
  fetchSettings(nodeId: string) {
    return http.get<SystemMonitoringSettings>(nodePath(nodeId, '/settings'))
  },
  updateSettings(nodeId: string, payload: SystemMonitoringSettingsUpdate) {
    return http.put<SystemMonitoringSettings>(nodePath(nodeId, '/settings'), payload)
  },
  fetchCleanupTasks(nodeId: string) {
    return http.get<MonitoringCleanupTask[]>(nodePath(nodeId, '/cleanup-tasks'))
  },
  clearHistory(nodeId: string) {
    return http.delete<ClearSystemMonitoringHistoryResult>(nodePath(nodeId, '/history'))
  },
}
