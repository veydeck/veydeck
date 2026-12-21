import http from '@/api'
import type * as suites from '../interface/suites'

export const suitesApi = {
  setOnline: (enabled: boolean) => http.put<void>('/suites/online', { enabled }),
  refreshOnline: (force: boolean) =>
    http.post<void>('/suites/online/refresh', { force }, { timeout: 150000 }),
  download: (checksum: string, signal: AbortSignal) =>
    http.post<{ packageId: string }>(
      '/suites/online/download',
      { checksum },
      { signal, timeout: 150000 },
    ),
  upgrades: (id: string) =>
    http.get<suites.SuiteUpgradeTask[]>('/suite-instances/' + encodeURIComponent(id) + '/upgrades'),
  upgrade: (id: string, packageId?: string) =>
    http.post<{ taskId: string }>(
      `/suite-instances/${encodeURIComponent(id)}/upgrade`,
      { packageId },
      { timeout: 1900000 },
    ),
  fetchSuites: (nodeId: string, library = false) => {
    return http.get<suites.SuiteListResponse>('/suites/list', { nodeId, library })
  },
  setChannel: (testChannel: boolean) => http.put<void>('/suites/channel', { testChannel }),
  preflight: (nodeId: string) => http.get<void>('/suites/preflight', { nodeId }),
  importSuite: (file: File) => {
    const formData = new FormData()
    formData.append('file', file)
    return http.upload<{
      skipped: boolean
      suiteId: string
      version: string
      packageId: string
      checksum: string
    }>('/suites/import', formData, {
      headers: { 'Content-Type': 'multipart/form-data' },
      timeout: 300000,
    })
  },
  installSuite: (
    suiteId: string,
    nodeId: string,
    packageId: string,
    adoptRetainedData = false,
    autoEnable = true,
  ) => {
    return http.post<suites.SuiteInstallTaskResponse>(
      `/suites/${encodeURIComponent(suiteId)}/install`,
      { nodeId, packageId, adoptRetainedData, autoEnable },
    )
  },
  fetchInstallProgress: (taskId: string) => {
    return http.get<suites.SuiteInstallTaskResponse>(
      `/suite-install-tasks/${encodeURIComponent(taskId)}/progress`,
    )
  },
  fetchInstallTasks: (nodeId: string, activeOnly = true) => {
    return http.get<suites.SuiteInstallTaskResponse[]>('/suite-install-tasks/list', {
      nodeId,
      activeOnly,
    })
  },
  cancelInstall: (taskId: string) => {
    return http.post<suites.SuiteInstallTaskResponse>(
      `/suite-install-tasks/${encodeURIComponent(taskId)}/cancel`,
    )
  },
  deleteSuite: (suiteId: string) => {
    return http.delete<suites.SuitePackageOccupant[]>(`/suites/${encodeURIComponent(suiteId)}`)
  },
  deletePackage: (packageId: string) => {
    return http.delete<suites.SuitePackageOccupant[]>(
      `/suite-packages/${encodeURIComponent(packageId)}`,
    )
  },
  enableInstance: (instanceId: string) => {
    return http.post<suites.SuiteInstanceSummary>(
      `/suite-instances/${encodeURIComponent(instanceId)}/enable`,
      undefined,
      { timeout: 300000 },
    )
  },
  disableInstance: (instanceId: string) => {
    return http.post<suites.SuiteInstanceSummary>(
      `/suite-instances/${encodeURIComponent(instanceId)}/disable`,
      undefined,
      { timeout: 300000 },
    )
  },
  uninstallInstance: (instanceId: string, payload: suites.SuiteUninstallRequest) => {
    return http.post<unknown>(
      `/suite-instances/${encodeURIComponent(instanceId)}/uninstall`,
      payload,
      {
        timeout: 300000,
      },
    )
  },
}
