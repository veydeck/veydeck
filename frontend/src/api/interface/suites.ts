export type SuiteInstanceStatus =
  | 'upgrading'
  | 'installing'
  | 'installed'
  | 'enabling'
  | 'enabled'
  | 'disabling'
  | 'disabled'
  | 'uninstalling'
  | 'error'
  | 'unknown'

export type SuiteInstallTaskStatus =
  | 'queued'
  | 'running'
  | 'canceling'
  | 'success'
  | 'failed'
  | 'canceled'
  | 'unknown'

export type SuiteInstallStep =
  | 'queued'
  | 'prepare'
  | 'pull_registry_image'
  | 'start_services'
  | 'enabling'
  | 'enable_failed'
  | 'completed'
  | 'canceling'
  | 'canceled'
  | 'failed'
  | 'recovery_failed'
  | 'unknown'

/** 中心保存的不可变套件版本包。 */
export interface SuitePackageItem {
  conflictingChecksum?: string | null
  online?: boolean
  upgradeable?: boolean
  prerelease: boolean
  installable: boolean
  sizeBytes: number
  nodeIds: string[]
  packageId: string
  version: string
  name: string
  summary: string
  icon: string
  checksum: string
  createdAt: string
  instanceCount: number
}

/** 阻止删除包的节点实例或安装任务。 */
export interface SuitePackageOccupant {
  packageId: string
  version: string
  nodeId: string
  instanceId: string
  taskId: string | null
}

export interface SuiteCatalogItem {
  composeProjectName: string
  recommendedPackageId: string | null
  hasUpdate: boolean
  versions: SuitePackageItem[]
  suiteId: string
  version: string
  name: string
  summary: string
  icon: string
  status: string
  checksum: string
  createdAt: string
  updatedAt: string
  instanceCount: number
  category?: string
}

export interface SuiteInstanceSummary {
  packageId: string
  instanceId: string
  suiteId: string
  version: string
  nodeId: string
  composeProjectName: string
  status: SuiteInstanceStatus
  lastError?: string
  createdAt: string
  updatedAt: string
}

export interface SuiteListResponse {
  onlineEnabled?: boolean
  refreshedAt?: number | null
  testChannel: boolean
  hiddenPrereleaseSuites: number
  hiddenPrereleases: number
  catalog: SuiteCatalogItem[]
  instances: SuiteInstanceSummary[]
}

export interface SuiteInstallTaskResponse {
  autoEnable: boolean
  packageId: string
  version: string
  checksum: string
  taskId: string
  instanceId: string
  suiteId: string
  nodeId: string
  progressPercent: number
  status: SuiteInstallTaskStatus
  currentStep: SuiteInstallStep
  currentImage?: string
  isFinished: boolean
  error?: string
  errorCode?: string
  cancelRequested: boolean
  recoveryStartedAt?: string
  createdAt: string
  updatedAt: string
  finishedAt?: string
}

export type SuiteInstallProgress = SuiteInstallTaskResponse

export interface SuiteUninstallRequest {
  removeData: boolean
}

/** 只含诊断需要的字段，不携带 Compose 环境变量。 */
export interface SuiteContainer {
  id: string
  name: string
  service: string
  state: string
  health: string | null
}

/** 按实例核对项目和服务，卸载重装后不得复用旧快照。 */
export interface SuiteHealth {
  instanceId: string
  project: string
  expected: string[]
  containers: SuiteContainer[]
}

/** 已分配的业务目录或命名卷，未测量或超时的容量为 null。 */
export interface SuiteStorage {
  project: string
  volume: string | null
  path: string
  retained: boolean
  bytes: number | null
}

/** 备份由节点按实际归属查找，不允许指定宿主机路径。 */
export interface SuiteBackupResource {
  project: string
  instanceId: string
  version: string
  volume: string | null
}
/** 同实例的节点本地快照。 */
export interface SuiteBackup {
  id: string
  createdAt: number
  resource: SuiteBackupResource
  bytes: number
  sha256: string
}
/** 未收到节点提交结果时保留原目标，供管理员重新确认。 */
export interface SuiteUpgradeTask {
  taskId: string
  fromVersion: string
  toVersion: string
  startedAt: number
  finishedAt: number | null
  status: 'running' | 'pending' | 'failed' | 'succeeded'
  error: string | null
}
