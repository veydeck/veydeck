import http from '@/api'

/** 主控按注册平台和当前制品缓存生成的升级检查结果。 */
export interface UpgradePreflight {
  currentVersion: string
  targetVersion: string
  nodes: Array<{ nodeId: string; name: string; online: boolean; targetTriple: string | null }>
  compatibility: SuiteCompatibilityReport | null
  blockers: string[]
}

export interface UpgradeReleaseAsset {
  name: string
  downloadUrl: string
  size?: number
  contentType?: string
  component?: string
  targetTriple?: string
  sha256?: string
  signatureName?: string
  signatureStatus?: string
}

/** 主控返回同一通道下的本地版本目录。 */
export interface UpgradeReleaseCatalog {
  includePrerelease: boolean
  releases: UpgradeReleaseRecord[]
}

export interface UpgradeReleaseRecord {
  releaseId: string
  version: string
  tagName: string
  channel: string
  source: string
  releaseUrl: string
  assets: string
  checksumStatus: string
  signatureStatus: string
  supportedSuiteContractVersions: string
  upgradeEligible: boolean
  nodeSyncEligible: boolean
  upgradeBlockReason?: string
  syncedAt: string
  publishedAt?: string
  createdAt: string
  updatedAt: string
}

export interface SuiteCompatibilityInstance {
  instanceId: string
  suiteId: string
  suiteName: string
  nodeId: string
  nodeName: string
  platformContractVersion: number
  status: 'compatible' | 'incompatible'
  reason: 'supported' | 'contractVersionNotSupported'
}

export interface SuiteCompatibilityReport {
  releaseVersion: string
  supportedSuiteContractVersions: number[]
  compatible: boolean
  summary: {
    total: number
    compatible: number
    incompatible: number
  }
  instances: SuiteCompatibilityInstance[]
}

export interface UpgradePlanRecord {
  planId: string
  targetVersion: string
  component: string
  scope: string
  strategy: string
  status: string
  requestedBy: string
  startedAt?: string
  finishedAt?: string
  createdAt: string
  updatedAt: string
}

export interface UpgradeTargetRecord {
  targetId: string
  planId: string
  targetType: string
  nodeId?: string
  currentVersion?: string
  targetVersion: string
  status: string
  subStatus?: string
  retryCount: number
  errorDetail?: string
  startedAt?: string
  finishedAt?: string
  createdAt: string
  updatedAt: string
}

export interface UpgradeEventRecord {
  eventId: string
  planId: string
  targetId?: string
  eventType: string
  message: string
  metadata: string
  createdAt: string
}

export interface UpgradePlanDetail {
  plan: UpgradePlanRecord
  targets: UpgradeTargetRecord[]
  events: UpgradeEventRecord[]
  nodeNames?: Record<string, string>
}

export interface UpgradePlanCreatePayload {
  targetVersion: string
  component: 'cluster' | 'agent'
  nodeIds?: string[]
  includeOffline?: boolean
  maxConcurrency?: number
  failureThresholdPercent?: number
}

export const upgradesApi = {
  listReleases: () => http.get<UpgradeReleaseCatalog>('/upgrades/releases/list'),
  updateChannel: (includePrerelease: boolean) =>
    http.put<UpgradeReleaseCatalog>('/upgrades/releases/channel', { includePrerelease }),
  syncReleases: () => http.post<UpgradeReleaseCatalog>('/upgrades/releases/sync'),
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  uploadRelease: (payload: FormData, onProgress?: (progressEvent: any) => void) =>
    http.upload<UpgradeReleaseRecord>('/upgrades/releases/upload', payload, {
      headers: { 'Content-Type': 'multipart/form-data' },
      timeout: 300000,
      onUploadProgress: onProgress,
    }),
  preflight: (payload: UpgradePlanCreatePayload) =>
    http.post<UpgradePreflight>('/upgrades/plan/preflight', payload, { timeout: 900000 }),
  createPlan: (payload: UpgradePlanCreatePayload) =>
    http.post<UpgradePlanDetail>('/upgrades/plan/create', payload, { timeout: 900000 }),
  startPlan: (planId: string) =>
    http.post<UpgradePlanDetail>(`/upgrades/plan/${planId}/start`, undefined, { timeout: 900000 }),
  detail: (planId: string) => http.get<UpgradePlanDetail>(`/upgrades/plan/${planId}/detail`),
  latestPlan: () => http.get<UpgradePlanDetail>('/upgrades/plan/latest'),
  cancelPlan: (planId: string) => http.post<UpgradePlanDetail>(`/upgrades/plan/${planId}/cancel`),
  deleteRelease: (version: string) => http.delete<void>(`/upgrades/release/${version}/delete`),
  checkSuiteCompatibility: (version: string, nodeIds?: string[]) =>
    http.post<SuiteCompatibilityReport>(
      `/upgrades/release/${version}/compatibility/check`,
      {
        nodeIds,
      },
      { timeout: 900000 },
    ),
}
