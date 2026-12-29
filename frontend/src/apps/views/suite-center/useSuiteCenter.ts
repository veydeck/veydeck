import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { localizeErrorSummary } from '@/api/error'
import type {
  SuiteCatalogItem,
  SuiteHealth,
  SuitePackageOccupant,
  SuiteInstallTaskResponse,
  SuiteInstanceStatus,
  SuiteInstanceSummary,
} from '@/api/interface/suites'
import { suiteRuntimeStatus } from './suiteHealth'
import { useSuiteDocker } from './useSuiteDocker'
import { dockerApi } from '@/api/modules/docker'
import { suitesApi } from '@/api/modules/suites'
import { useNodeStore } from '@/stores/node'
import { useToastStore } from '@/stores/toast'
import { useWindowManagerStore } from '@/stores/window-manager'

const MAX_PACKAGE_SIZE = 50 * 1024 * 1024
const POLL_BACKOFF = [1000, 2000, 5000] as const
const INSTANCE_STATUSES = new Set<SuiteInstanceStatus>([
  'installing',
  'upgrading',
  'installed',
  'enabling',
  'enabled',
  'disabling',
  'disabled',
  'uninstalling',
  'error',
])
const sharedTasksById = ref<Record<string, SuiteInstallTaskResponse>>({})
const sharedPollingErrors = ref<Record<string, string>>({})
const sharedActiveOperations = ref<Record<string, boolean>>({})
const sharedPollTimers = new Map<string, ReturnType<typeof window.setTimeout>>()
const sharedPollingTasks = new Set<string>()
const refreshSubscribers = new Set<(nodeId: string) => Promise<void>>()

export type SuiteCenterPhase = 'loading' | 'ready' | 'empty' | 'error'

export interface SuitePackageValidation {
  valid: boolean
  reason?: 'extension' | 'size'
}

interface RefreshSuitesOptions {
  clearInstances?: boolean
  manual?: boolean
}

/** 校验套件包扩展名与前端允许的体积上限。 */
export function validateSuitePackage(file: File): SuitePackageValidation {
  if (!file.name.toLowerCase().endsWith('.vsp')) return { valid: false, reason: 'extension' }
  if (file.size > MAX_PACKAGE_SIZE) return { valid: false, reason: 'size' }
  return { valid: true }
}

/** 将未知后端实例状态收敛为安全展示值。 */
export function normalizeSuiteInstanceStatus(status?: string): SuiteInstanceStatus {
  return status && INSTANCE_STATUSES.has(status as SuiteInstanceStatus)
    ? (status as SuiteInstanceStatus)
    : 'unknown'
}

/** 仅供测试隔离模块级后台任务运行时。 */
export function resetSuiteCenterRuntimeForTests() {
  sharedPollTimers.forEach((timer) => window.clearTimeout(timer))
  sharedPollTimers.clear()
  sharedPollingTasks.clear()
  refreshSubscribers.clear()
  sharedTasksById.value = {}
  sharedPollingErrors.value = {}
  sharedActiveOperations.value = {}
}

/** 编排套件目录、实例、后台安装任务与资源级操作状态。 */
export function useSuiteCenter() {
  const { t, locale } = useI18n()
  const nodeStore = useNodeStore()
  const toastStore = useToastStore()
  const windowStore = useWindowManagerStore()

  const libraryMode = ref(false)
  const onlineEnabled = ref(false)
  const syncing = ref(false)
  let syncSequence = 0
  let sourceFailed = false
  const refreshedAt = ref<number | null>(null)
  const downloads = ref<Record<string, AbortController>>({})
  const testChannel = ref(false)
  const hiddenPrereleaseSuites = ref(0)
  const savingChannel = ref(false)
  const catalog = ref<SuiteCatalogItem[]>([])
  const deleteOccupants = ref<SuitePackageOccupant[]>([])
  const instances = ref<SuiteInstanceSummary[]>([])
  const tasksById = sharedTasksById
  const pollingErrors = sharedPollingErrors
  const activeOperations = sharedActiveOperations
  const phase = ref<SuiteCenterPhase>('loading')
  let loadedContext = ''
  let failedContext = ''
  const refreshing = ref(false)
  const requestSequence = ref(0)

  const pollTimers = sharedPollTimers
  const pollingTasks = sharedPollingTasks

  const currentNodeId = computed(() => nodeStore.currentNodeId || 'local')
  const currentNodeUnavailable = computed(() => {
    const node = nodeStore.nodes.find((item) => item.id === currentNodeId.value)
    return (
      nodeStore.currentNodeUnavailable || (!!node && !['online', 'degraded'].includes(node.status))
    )
  })
  const docker = useSuiteDocker(currentNodeId, currentNodeUnavailable, libraryMode)

  /** 下载和确认可能跨越节点切换，写入前必须重新核对目标和当前运行环境。 */
  function canOperate(node: string) {
    return !disposed && node === currentNodeId.value && !libraryMode.value && docker.available
  }
  const currentNodeTasks = computed(() =>
    Object.values(tasksById.value).filter(
      (task) => task.nodeId === currentNodeId.value && !task.isFinished,
    ),
  )

  function operationKey(suiteId: string, nodeId = currentNodeId.value) {
    return `suite:${nodeId}:${suiteId}`
  }

  function isOperating(suiteId: string, nodeId = currentNodeId.value) {
    return activeOperations.value[operationKey(suiteId, nodeId)] === true
  }

  function setOperating(suiteId: string, nodeId: string, busy: boolean) {
    const key = operationKey(suiteId, nodeId)
    activeOperations.value = { ...activeOperations.value, [key]: busy }
    if (!busy) {
      const next = { ...activeOperations.value }
      delete next[key]
      activeOperations.value = next
    }
  }

  function normalizeInstances(items: SuiteInstanceSummary[]) {
    return items.map((item) => ({
      ...item,
      status: normalizeSuiteInstanceStatus(item.status),
    }))
  }

  const health = ref<Record<string, SuiteHealth>>({})
  const checkingHealth = ref(false)
  const healthUpdatedAt = ref<number>()
  const healthError = ref('')
  let healthSequence = 0
  let healthTimer: ReturnType<typeof setTimeout> | undefined
  let disposed = false

  /** 节点或视图切换时，同时撤销待执行的轮询和已在途的旧快照。 */
  function resetHealth() {
    clearTimeout(healthTimer)
    healthSequence++
    healthUpdatedAt.value = undefined
    healthError.value = ''
    checkingHealth.value = false
    health.value = {}
  }

  /** 每次目录刷新后独立获取节点快照，诊断失败不能阻断本地套件。 */
  async function refreshHealth(manual = false) {
    if (disposed) return
    clearTimeout(healthTimer)
    const seq = ++healthSequence
    const node = currentNodeId.value
    if (!canOperate(node) || !instances.value.some((item) => item.nodeId === node)) {
      resetHealth()
      return
    }
    checkingHealth.value = true
    try {
      const response = await dockerApi.forNode(node).suiteHealth()
      if (seq !== healthSequence || node !== currentNodeId.value) return
      if (!response.success || !response.data) {
        void docker.recheck()
        const message =
          localizeErrorSummary(response.errorCode, response.message) ||
          t('app.suiteCenter.readError')
        if (manual || !healthError.value) toastStore.error(message)
        healthError.value = message
        return
      }
      healthError.value = ''
      health.value = Object.fromEntries(response.data.map((row) => [row.instanceId, row]))
      healthUpdatedAt.value = Date.now()
    } catch {
      if (seq !== healthSequence || node !== currentNodeId.value) return
      void docker.recheck()
      if (manual || !healthError.value) toastStore.error(t('app.suiteCenter.readError'))
      healthError.value = t('app.suiteCenter.readError')
    } finally {
      if (seq === healthSequence) {
        checkingHealth.value = false
        // 安装完成只表示启用成功，Docker 健康探针可能尚未完成第一次检查。
        const pending = instances.value.some((instance) => {
          if (instance.nodeId !== node) return false
          const status = suiteRuntimeStatus(instance, health.value[instance.instanceId])
          return status === 'enabled' || status === 'restarting'
        })
        if (pending) healthTimer = setTimeout(refreshHealth, 3000)
      }
    }
  }
  watch(
    () => docker.available,
    (available) => {
      if (available) void refreshHealth()
      else resetHealth()
    },
    { flush: 'sync' },
  )
  /** 加载当前节点目录，忽略节点或语言切换产生的过期响应。 */
  /** 只有同一目录的成功快照才能复用，空目录也属于有效快照。 */
  function catalogContext() {
    return JSON.stringify([currentNodeId.value, libraryMode.value, testChannel.value])
  }

  async function refreshSuites(options: RefreshSuitesOptions = {}) {
    if (disposed) return
    const sequence = ++requestSequence.value
    const context = catalogContext()
    const current = () => sequence === requestSequence.value && context === catalogContext()
    if (options.clearInstances) {
      instances.value = []
      resetHealth()
    }
    if (loadedContext !== context) {
      loadedContext = ''
      catalog.value = []
      hiddenPrereleaseSuites.value = 0
      phase.value = 'loading'
    }
    refreshing.value = !!options.manual || !loadedContext
    try {
      const response = await suitesApi.fetchSuites(currentNodeId.value, libraryMode.value)
      if (!current()) return
      if (!response.success || !response.data) throw new Error()
      onlineEnabled.value = !!response.data.onlineEnabled
      if (!libraryMode.value) refreshedAt.value = response.data.refreshedAt ?? null
      testChannel.value = response.data.testChannel
      hiddenPrereleaseSuites.value = response.data.hiddenPrereleaseSuites
      catalog.value = response.data.catalog
      for (const task of Object.values(tasksById.value)) {
        if (!task.isFinished && task.nodeId === currentNodeId.value) registerInstallOperation(task)
      }
      instances.value = normalizeInstances(response.data.instances)
      loadedContext = catalogContext()
      failedContext = ''
      void refreshHealth()
      phase.value = catalog.value.length > 0 ? 'ready' : 'empty'
    } catch {
      if (!current()) return
      if (!loadedContext) phase.value = 'error'
      if (options.manual || failedContext !== context)
        toastStore.error(t('app.suiteCenter.messages.loadFailed'))
      failedContext = context
    } finally {
      if (sequence === requestSequence.value) refreshing.value = false
    }
  }

  /** 通道切换后重新确认当前可用版本。 */
  async function saveChannel(enabled: boolean) {
    if (savingChannel.value) return false
    savingChannel.value = true
    try {
      const response = await suitesApi.setChannel(enabled)
      if (!response.success) throw new Error(response.message)
      testChannel.value = enabled
      catalog.value = []
      await refreshSuites()
      return true
    } catch {
      toastStore.error(t('app.suiteCenter.channelError'))
      return false
    } finally {
      savingChannel.value = false
    }
  }

  /** 同一任务只接受首次终态，先同步写入共享状态，再执行异步刷新。 */
  async function applyInstallTask(
    task: SuiteInstallTaskResponse,
    source: 'install' | 'restore' | 'poll' | 'cancel',
  ) {
    const previous = tasksById.value[task.taskId]
    if (previous?.isFinished) return
    tasksById.value[task.taskId] = task
    if (task.isFinished) {
      // 首次加载的历史任务只用于展示，不重放已结束的操作。
      if (source !== 'restore' || previous) await finishTask(task)
      return
    }
    if (source === 'install' || source === 'restore') {
      setOperating(task.suiteId, task.nodeId, true)
      registerInstallOperation(task)
      startInstallPolling(task.taskId)
    } else {
      windowStore.updateGlobalOperation(`suite-install:${task.taskId}`, {
        cancellable: task.currentStep !== 'enabling' && !task.cancelRequested,
      })
      if (source === 'poll') {
        delete pollingErrors.value[task.taskId]
        schedulePoll(task.taskId, 1000, 0)
      }
    }
  }

  /** 目录与任务并行加载，目录返回后补全已恢复任务的本地化名称。 */
  function registerInstallOperation(task: SuiteInstallTaskResponse) {
    const suite = catalog.value.find((item) => item.suiteId === task.suiteId)
    const name =
      suite?.versions.find((item) => item.packageId === task.packageId)?.name || suite?.name
    windowStore.registerGlobalOperation({
      operationId: `suite-install:${task.taskId}`,
      nodeId: task.nodeId,
      sourceAppId: 'suite-center',
      title: t('app.suiteCenter.installOperationTitle', {
        name: [name, task.version].filter(Boolean).join(' · '),
      }),
      cancellable: task.currentStep !== 'enabling' && !task.cancelRequested,
      blocksNodeSwitch: false,
    })
  }

  /** 恢复当前节点尚未结束的持久化安装任务。 */
  async function restoreActiveTasks(nodeId = currentNodeId.value) {
    try {
      const response = await suitesApi.fetchInstallTasks(nodeId, false)
      if (disposed || nodeId !== currentNodeId.value) return
      if (!response.success || !response.data) throw new Error()
      await Promise.all(response.data.map((task) => applyInstallTask(task, 'restore')))
    } catch {
      if (!disposed && nodeId === currentNodeId.value)
        toastStore.error(t('app.suiteCenter.restoreTasksFailed'))
    }
  }

  async function loadCurrentNode(clearInstances = true) {
    const node = currentNodeId.value
    await Promise.all([refreshSuites({ clearInstances }), restoreActiveTasks(node)])
    if (disposed || currentNodeId.value !== node || phase.value === 'error') return
    if (
      onlineEnabled.value &&
      !libraryMode.value &&
      (!refreshedAt.value || Date.now() / 1000 - refreshedAt.value >= 86400)
    )
      void syncOnline(false)
  }

  /** 刷新失败不清空已经展示的版本，也不阻断本地操作。 */
  async function syncOnline(force = true) {
    if (disposed || syncing.value) return
    if (force) void docker.recheck(true)
    const ticket = ++syncSequence
    syncing.value = true
    try {
      if (onlineEnabled.value && !libraryMode.value) {
        const result = await suitesApi.refreshOnline(force)
        if (!result.success) throw new Error()
        if (ticket === syncSequence) sourceFailed = false
      }
    } catch {
      if (!disposed && ticket === syncSequence) {
        if (force || !sourceFailed) toastStore.error(t('app.suiteCenter.syncError'))
        sourceFailed = true
      }
    } finally {
      if (!disposed && ticket === syncSequence) {
        await refreshSuites({ manual: force })
        if (ticket === syncSequence) syncing.value = false
      }
    }
  }

  /** 官方源与测试通道相互独立，开启源不改变版本偏好。 */
  async function toggleOnline() {
    if (disposed || syncing.value) return
    const ticket = ++syncSequence
    syncing.value = true
    try {
      const result = await suitesApi.setOnline(!onlineEnabled.value)
      if (disposed || ticket !== syncSequence) return
      if (!result.success) throw new Error(result.message)
      sourceFailed = false
      onlineEnabled.value = !onlineEnabled.value
      await refreshSuites()
    } catch {
      if (!disposed && ticket === syncSequence) toastStore.error(t('app.suiteCenter.sourceError'))
      return
    } finally {
      if (ticket === syncSequence) syncing.value = false
    }
    if (ticket === syncSequence && onlineEnabled.value) void syncOnline(false)
  }

  /** 只清除尚未发出的轮询，在途请求返回后由共享任务状态判定是否过期。 */
  function clearInstallPoll(taskId: string) {
    const timer = pollTimers.get(taskId)
    if (timer === undefined) return
    window.clearTimeout(timer)
    pollTimers.delete(taskId)
  }

  /** 按任务安排下一次进度查询或故障重试。 */
  function schedulePoll(taskId: string, delay: number, failures: number) {
    clearInstallPoll(taskId)
    pollTimers.set(
      taskId,
      window.setTimeout(() => {
        pollTimers.delete(taskId)
        void pollInstallTask(taskId, failures)
      }, delay),
    )
  }

  /** 停止跟踪已结束的安装任务，并向桌面和当前打开的套件中心同步结果。 */
  async function finishTask(task: SuiteInstallTaskResponse) {
    clearInstallPoll(task.taskId)
    setOperating(task.suiteId, task.nodeId, false)
    windowStore.finishGlobalOperation(`suite-install:${task.taskId}`)
    delete pollingErrors.value[task.taskId]
    if (task.status === 'success') {
      toastStore.success(t('app.suiteCenter.messages.installSuccess'))
    } else if (task.status === 'canceled') {
      toastStore.success(t('app.suiteCenter.messages.cancelInstallSuccess'))
    } else {
      toastStore.error(
        localizeErrorSummary(task.errorCode, task.error) ||
          t('app.suiteCenter.messages.installFailed'),
      )
    }
    await Promise.all([...refreshSubscribers].map((refresh) => refresh(task.nodeId)))
    await windowStore.refreshDesktopState()
  }

  /** 取消请求可能在查询期间结束任务，此时不再处理迟到的进度或安排重试。 */
  async function pollInstallTask(taskId: string, failures = 0) {
    if (pollingTasks.has(taskId) || tasksById.value[taskId]?.isFinished) return
    pollingTasks.add(taskId)
    try {
      const response = await suitesApi.fetchInstallProgress(taskId)
      if (!response.success || !response.data) throw new Error(response.message)
      await applyInstallTask(response.data, 'poll')
    } catch {
      if (tasksById.value[taskId]?.isFinished) return
      const nextFailures = failures + 1
      if (nextFailures >= 3 && !pollingErrors.value[taskId]) {
        toastStore.error(t('app.suiteCenter.messages.pollFailed'))
        pollingErrors.value = {
          ...pollingErrors.value,
          [taskId]: t('app.suiteCenter.messages.pollFailed'),
        }
      }
      schedulePoll(taskId, POLL_BACKOFF[Math.min(nextFailures - 1, 2)], nextFailures)
    } finally {
      pollingTasks.delete(taskId)
    }
  }

  function startInstallPolling(taskId: string) {
    if (pollTimers.has(taskId) || pollingTasks.has(taskId)) return
    void pollInstallTask(taskId)
  }

  function retryInstallPolling(taskId: string) {
    const next = { ...pollingErrors.value }
    delete next[taskId]
    pollingErrors.value = next
    clearInstallPoll(taskId)
    void pollInstallTask(taskId, 2)
  }

  /** 下载完成后才把真实的本地包 ID 交给安装和升级接口。 */
  async function resolvePackage(suite: SuiteCatalogItem, id: string, node: string) {
    const item = suite.versions.find((v) => v.packageId === id)
    if (!item?.online) return id
    const key = operationKey(suite.suiteId, node)
    const controller = new AbortController()
    downloads.value[key] = controller
    try {
      const result = await suitesApi.download(item.checksum, controller.signal)
      if (!result.success || !result.data) throw new Error(result.message)
      return controller.signal.aborted ? null : result.data.packageId
    } catch {
      if (!controller.signal.aborted) toastStore.error(t('app.suiteCenter.downloadError'))
      return null
    } finally {
      delete downloads.value[key]
    }
  }

  /** 进入切换阶段后不允许取消，重连只重放已登记的目标。 */
  async function upgradeSuite(
    suite: SuiteCatalogItem,
    instance: SuiteInstanceSummary,
    id?: string,
  ) {
    const node = instance.nodeId
    if (isOperating(suite.suiteId, node) || !canOperate(node)) return
    if (id && !suite.versions.some((v) => v.packageId === id && v.upgradeable)) return
    setOperating(suite.suiteId, node, true)
    try {
      const local = id ? await resolvePackage(suite, id, node) : undefined
      if (local === null || !canOperate(node)) return
      const result = await suitesApi.upgrade(instance.instanceId, local)
      if (!result.success) throw new Error(result.message)
      toastStore.success(t('app.suiteCenter.upgradeAccepted'))
    } catch {
      if (node === currentNodeId.value) void docker.recheck()
      toastStore.error(t('app.suiteCenter.upgradeError'))
    } finally {
      setOperating(suite.suiteId, node, false)
      await refreshSuites()
      await windowStore.refreshDesktopState()
    }
  }

  async function installSuite(
    suite: SuiteCatalogItem,
    packageId: string,
    adoptRetainedData = false,
    autoEnable = true,
  ) {
    const nodeId = currentNodeId.value
    if (
      !suite.versions.some((item) => item.packageId === packageId && item.installable) ||
      !canOperate(nodeId) ||
      isOperating(suite.suiteId, nodeId)
    )
      return false
    setOperating(suite.suiteId, nodeId, true)
    try {
      const local = await resolvePackage(suite, packageId, nodeId)
      if (!local || !canOperate(nodeId)) {
        setOperating(suite.suiteId, nodeId, false)
        return false
      }
      const response = await suitesApi.installSuite(
        suite.suiteId,
        nodeId,
        local,
        adoptRetainedData,
        autoEnable,
      )
      if (!response.success || !response.data) {
        if (nodeId === currentNodeId.value) void docker.recheck()
        toastStore.error(response.message || t('app.suiteCenter.messages.installFailed'))
        setOperating(suite.suiteId, nodeId, false)
        return false
      }
      await applyInstallTask(response.data, 'install')
      return true
    } catch {
      if (nodeId === currentNodeId.value) void docker.recheck()
      toastStore.error(t('app.suiteCenter.messages.installFailed'))
      setOperating(suite.suiteId, nodeId, false)
      return false
    }
  }

  /** 进度查询可能先于取消响应确认终态，迟到的请求错误不能覆盖已知结果。 */
  async function cancelInstall(taskId: string) {
    const task = tasksById.value[taskId]
    if (!task || task.cancelRequested || task.isFinished) return false
    const response = await suitesApi.cancelInstall(taskId).catch(() => null)
    const current = tasksById.value[taskId]
    if (current?.isFinished) return current.status === 'canceled'
    if (!response?.success || !response.data) {
      toastStore.error(response?.message || t('app.suiteCenter.messages.cancelInstallFailed'))
      return false
    }
    await applyInstallTask(response.data, 'cancel')
    return true
  }

  /** 独立上传一份制品，批次工作台统一汇总结果及刷新目录。 */
  async function importSuite(file: File) {
    try {
      const response = await suitesApi.importSuite(file)
      if (!response.success || !response.data) {
        return {
          valid: false,
          message:
            response.errorCode === 'SUITE_VERSION_ALREADY_EXISTS'
              ? t('app.suiteCenter.conflict')
              : response.message,
        }
      }
      return {
        valid: true,
        skipped: response.data.skipped,
        message: response.data.version,
      }
    } catch {
      return { valid: false, message: t('app.suiteCenter.messages.importFailed') }
    }
  }

  async function runInstanceAction(
    suite: SuiteCatalogItem,
    instance: SuiteInstanceSummary,
    action: 'enable' | 'disable' | 'uninstall',
    removeData = false,
  ) {
    if (!canOperate(instance.nodeId) || isOperating(suite.suiteId, instance.nodeId)) return false
    const pendingStatus: Record<typeof action, SuiteInstanceStatus> = {
      enable: 'enabling',
      disable: 'disabling',
      uninstall: 'uninstalling',
    }
    const previousInstance =
      instances.value.find((item) => item.instanceId === instance.instanceId) ?? instance
    const restorePreviousStatus = () => {
      instances.value = instances.value.map((item) =>
        item.instanceId === previousInstance.instanceId ? previousInstance : item,
      )
    }
    instances.value = instances.value.map((item) =>
      item.instanceId === instance.instanceId ? { ...item, status: pendingStatus[action] } : item,
    )
    setOperating(suite.suiteId, instance.nodeId, true)
    try {
      const response =
        action === 'enable'
          ? await suitesApi.enableInstance(instance.instanceId)
          : action === 'disable'
            ? await suitesApi.disableInstance(instance.instanceId)
            : await suitesApi.uninstallInstance(instance.instanceId, { removeData })
      if (!response.success) {
        restorePreviousStatus()
        if (instance.nodeId === currentNodeId.value) void docker.recheck()
        toastStore.error(response.message || t(`app.suiteCenter.messages.${action}Failed`))
        return false
      }
      toastStore.success(t(`app.suiteCenter.messages.${action}Success`))
      if (action !== 'enable') windowStore.closeWindowsBySuiteInstanceId(instance.instanceId)
      if (action === 'uninstall') {
        instances.value = instances.value.filter((item) => item.instanceId !== instance.instanceId)
      } else {
        const completedStatus: SuiteInstanceStatus = action === 'enable' ? 'enabled' : 'disabled'
        instances.value = instances.value.map((item) =>
          item.instanceId === instance.instanceId ? { ...item, status: completedStatus } : item,
        )
      }
      await refreshSuites()
      await windowStore.refreshDesktopState()
      return true
    } catch {
      restorePreviousStatus()
      if (instance.nodeId === currentNodeId.value) void docker.recheck()
      toastStore.error(t(`app.suiteCenter.messages.${action}Failed`))
      return false
    } finally {
      setOperating(suite.suiteId, instance.nodeId, false)
    }
  }

  async function deleteSuite(suite: SuiteCatalogItem, packageId?: string) {
    if (isOperating(suite.suiteId)) return false
    const nodeId = currentNodeId.value
    deleteOccupants.value = []
    setOperating(suite.suiteId, nodeId, true)
    try {
      const response = packageId
        ? await suitesApi.deletePackage(packageId)
        : await suitesApi.deleteSuite(suite.suiteId)
      if (!response.success) {
        if (response.errorCode === 'SUITE_RESOURCE_IN_USE' && Array.isArray(response.data)) {
          deleteOccupants.value = response.data
        }
        toastStore.error(response.message || t('app.suiteCenter.messages.deleteFailed'))
        return false
      }
      toastStore.success(t('app.suiteCenter.messages.deleteSuccess'))
      await refreshSuites()
      return true
    } catch {
      toastStore.error(t('app.suiteCenter.messages.deleteFailed'))
      return false
    } finally {
      setOperating(suite.suiteId, nodeId, false)
    }
  }

  const refreshCompletedTaskNode = async (nodeId: string) => {
    if (nodeId === currentNodeId.value) await refreshSuites()
  }

  /** 仅轮询当前节点的活动升级。失联任务停在待确认，管理员决定何时重试。 */
  const upgrades = ref<Record<string, import('@/api/interface/suites').SuiteUpgradeTask>>({})
  const interruptedUpgrades = new Set<string>()
  let upgradeSequence = 0
  let upgradeTimer: ReturnType<typeof setTimeout> | undefined
  watch([instances, currentNodeId], (_, previous) => {
    const epoch = ++upgradeSequence
    clearTimeout(upgradeTimer)
    if (previous[1] !== currentNodeId.value) {
      upgrades.value = {}
      interruptedUpgrades.clear()
    }
    const ids = instances.value
      .filter((i) => i.status === 'upgrading' && i.nodeId === currentNodeId.value)
      .map((i) => i.instanceId)
    // 同一实例刷目录时保留进度，退出升级的实例立即清除。
    const active = new Set(ids)
    for (const id of Object.keys(upgrades.value)) if (!active.has(id)) delete upgrades.value[id]
    for (const id of interruptedUpgrades) if (!active.has(id)) interruptedUpgrades.delete(id)
    if (!ids.length) return

    /** 一次故障只提醒一次，任何有效进度都表示连接已恢复。 */
    async function poll() {
      let again = false
      let done = false
      await Promise.all(
        ids.map(async (id) => {
          try {
            const result = await suitesApi.upgrades(id)
            if (epoch !== upgradeSequence) return
            const task = result.data?.[0]
            if (!result.success || !task) throw new Error()
            interruptedUpgrades.delete(id)
            upgrades.value[id] = task
            if (task.status === 'running') again = true
            if (task.finishedAt !== null) done = true
          } catch {
            if (epoch !== upgradeSequence) return
            if (!interruptedUpgrades.has(id)) {
              interruptedUpgrades.add(id)
              toastStore.error(t('app.suiteCenter.upgradePollFailed'))
            }
            again = true
          }
        }),
      )
      if (epoch !== upgradeSequence) return
      if (done) {
        await refreshSuites()
        await windowStore.refreshDesktopState()
      }
      if (epoch === upgradeSequence && (again || done)) upgradeTimer = setTimeout(poll, 2500)
    }
    void poll()
  })
  onMounted(() => {
    refreshSubscribers.add(refreshCompletedTaskNode)
    void loadCurrentNode()
  })
  watch(
    [currentNodeId, libraryMode],
    () => {
      syncSequence++
      sourceFailed = false
      syncing.value = false
      failedContext = ''
    },
    { flush: 'sync' },
  )
  watch(currentNodeId, () => void loadCurrentNode(true))
  watch(locale, () => void refreshSuites())
  onBeforeUnmount(() => {
    disposed = true
    resetHealth()
    upgradeSequence++
    clearTimeout(upgradeTimer)
    refreshSubscribers.delete(refreshCompletedTaskNode)
    requestSequence.value += 1
  })

  return {
    activeOperations,
    docker,
    upgrades,
    health,
    refreshHealth,
    checkingHealth,
    healthUpdatedAt,
    healthError,
    onlineEnabled,
    syncOnline,
    syncing,
    refreshedAt,
    toggleOnline,
    upgradeSuite,
    downloadFor: (id: string) => downloads.value[operationKey(id)],
    libraryMode,
    testChannel,
    hiddenPrereleaseSuites,
    saveChannel,
    savingChannel,
    catalog,
    currentNodeId,
    currentNodeTasks,
    currentNodeUnavailable,
    deleteSuite,
    deleteOccupants,
    importSuite,
    installSuite,
    instances,
    isOperating,
    phase,
    pollingErrors,
    refreshSuites,
    retryInstallPolling,
    runInstanceAction,
    cancelInstall,
    tasksById,
    refreshing,
  }
}
