/** 桌面会话级任务中心；运行控制与文件引用只保存在内存中。 */
import { computed, effectScope, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import type {
  FileOperationTask,
  FileTransfer,
  FsEntry,
  TrafficImportTask,
} from '@/api/interface/fs'
import { fsApi } from '@/api/modules/fs'
import {
  createFileUploadRunner,
  type FileUploadSelection,
  type FileUploadTaskState,
} from '@/services/file-upload'
import { useWindowManagerStore } from '@/stores/window-manager'
import { useNodeStore } from '@/stores/node'
import { useToastStore } from '@/stores/toast'
import i18n from '@/i18n'

/** 展示分类与具体任务操作分离，允许后续接入其它业务适配器。 */
export type TaskCategory = 'files' | 'other'
/** 任务中心统一摘要，服务端状态保留原有语义。 */
export interface CenterTask {
  sourceInstanceId?: string
  artifactId?: string
  id: string
  category: TaskCategory
  kind: 'upload' | 'download' | 'copy' | 'move' | 'remove' | 'trafficAnalysis'
  nodeId: string
  name: string
  path: string
  status: string
  stage?: string
  progress?: number
  totalBytes: number
  transferredBytes: number
  /** 最近采样得到的每秒传输字节，未得到有效采样时留空。 */
  bytesPerSecond?: number
  totalFiles: number
  completedFiles: number
  failedFiles: number
  currentFile?: string
  failures: Array<{ path: string; message: string }>
  error?: string
  connectionError?: string
  cleanupWarning?: string
  createdAt: string
  finishedAt?: string
  execution: 'browser' | 'server'
  serverId?: string
  operationItems?: FileOperationTask['items']
  affectedDirectories: string[]
}

const terminal = new Set(['completed', 'succeeded', 'partial', 'failed', 'cancelled', 'expired'])
/** 判断任务是否仍占用执行或等待队列。 */
export const isTaskActive = (task: CenterTask) => !terminal.has(task.status)
/** 仅允许在文件尚可回滚时发起取消。 */
export function canCancelTask(task: CenterTask) {
  return (
    isTaskActive(task) &&
    task.kind !== 'download' &&
    (task.kind !== 'trafficAnalysis' || !!task.serverId) &&
    !['cleaningUp', 'completed', 'committing'].includes(task.stage || '')
  )
}
/** 获取绝对路径的父目录。 */
const parentPath = (path: string) => path.slice(0, path.lastIndexOf('/')) || '/'

/** 全局任务注册、上传队列和服务端进度跟踪。 */
export const useTaskCenterStore = defineStore('task-center', () => {
  const tasks = ref<CenterTask[]>([])
  const selectedTab = ref<TaskCategory>('files')
  const activeCount = computed(() => tasks.value.filter(isTaskActive).length)
  const hasBrowserUploads = computed(() =>
    tasks.value.some((task) => task.execution === 'browser' && isTaskActive(task)),
  )
  const sortedTasks = computed(() =>
    [...tasks.value].sort((a, b) => {
      if (isTaskActive(a) !== isTaskActive(b)) return isTaskActive(a) ? -1 : 1
      return isTaskActive(a)
        ? a.createdAt.localeCompare(b.createdAt)
        : (b.finishedAt || b.createdAt).localeCompare(a.finishedAt || a.createdAt)
    }),
  )
  const uploads = new Map<
    string,
    { run: () => Promise<void>; cancel: () => Promise<void>; dispose: () => void }
  >()
  const runningNodes = new Set<string>()
  const listeners = new Set<(nodeId: string, directories: string[]) => void>()
  const operationListeners = new Set<(task: CenterTask) => void>()
  const polls = new Map<string, { timer?: ReturnType<typeof setTimeout>; refresh: () => void }>()
  const speedSamples = new Map<string, { bytes: number; time: number }>()
  let speedTimer: ReturnType<typeof setInterval> | undefined
  let discoveryTimer: ReturnType<typeof setInterval> | undefined
  let stopNodeWatch: (() => void) | undefined
  let session = 0
  const discovering = ref(false)
  const discoveryFailures = ref(new Set<string>())
  let rediscover = false

  /** 打开指定分类，未指定时保持会话内选择。 */
  function open(tab?: TaskCategory) {
    if (tab) selectedTab.value = tab
    useWindowManagerStore().openWindow('task-center')
  }

  /** 按真实字节增量采样速度，重连、排队和终态不沿用旧速率。 */
  function sampleSpeeds() {
    const now = performance.now()
    for (const task of tasks.value) {
      if (
        !['upload', 'download', 'trafficAnalysis'].includes(task.kind) ||
        !isTaskActive(task) ||
        !['uploading', 'streaming', 'receiving', 'running'].includes(task.status) ||
        task.stage === 'committing' ||
        task.connectionError
      ) {
        task.bytesPerSecond = undefined
        speedSamples.delete(task.id)
        continue
      }
      const previous = speedSamples.get(task.id)
      if (previous && now > previous.time) {
        task.bytesPerSecond =
          (Math.max(0, task.transferredBytes - previous.bytes) * 1000) / (now - previous.time)
      }
      speedSamples.set(task.id, { bytes: task.transferredBytes, time: now })
    }
    for (const id of speedSamples.keys())
      if (!tasks.value.some((task) => task.id === id)) speedSamples.delete(id)
  }

  /** 清理已结束记录；运行中的记录永不被移除。 */
  function remove(id: string) {
    tasks.value = tasks.value.filter((task) => task.id !== id || isTaskActive(task))
  }
  /** 清除指定分类的终态记录。 */
  function clearFinished(category: TaskCategory) {
    tasks.value = tasks.value.filter((task) => task.category !== category || isTaskActive(task))
  }
  /** 订阅目录变更；调用方卸载时释放订阅。 */
  function subscribe(listener: (nodeId: string, directories: string[]) => void) {
    listeners.add(listener)
    return () => {
      listeners.delete(listener)
    }
  }
  /** 订阅服务端文件任务的逐项终态，供会话剪贴板清理成功项。 */
  function subscribeOperation(listener: (task: CenterTask) => void) {
    operationListeners.add(listener)
    return () => {
      operationListeners.delete(listener)
    }
  }
  /** 发布终态变更并限制会话历史数量。 */
  function finish(task: CenterTask) {
    if (task.finishedAt) return
    if (task.kind === 'upload') {
      for (const item of task.operationItems || []) {
        if (item.status === 'pending' || item.status === 'running') item.status = 'cancelled'
      }
    } else if (task.operationItems) for (const listener of operationListeners) listener(task)
    task.finishedAt = new Date().toISOString()
    task.bytesPerSecond = undefined
    speedSamples.delete(task.id)
    for (const listener of listeners) listener(task.nodeId, task.affectedDirectories)
    const ended = tasks.value
      .filter((task) => !isTaskActive(task))
      .sort((a, b) => (b.finishedAt || b.createdAt).localeCompare(a.finishedAt || a.createdAt))
    const discard = new Set(ended.slice(100).map((task) => task.id))
    tasks.value = tasks.value.filter((task) => !discard.has(task.id))
  }

  /** 为摘要填入共同初始值。 */
  function baseTask(nodeId: string, kind: CenterTask['kind'], id: string): CenterTask {
    return {
      id,
      category: 'files',
      kind,
      nodeId,
      name: '',
      path: '',
      status: 'queued',
      progress: undefined,
      totalBytes: 0,
      transferredBytes: 0,
      totalFiles: 0,
      completedFiles: 0,
      failedFiles: 0,
      failures: [],
      createdAt: new Date().toISOString(),
      execution: 'server',
      affectedDirectories: [],
    }
  }

  /** 依次调度固定节点上的上传，其它节点可同时执行。 */
  function drain(nodeId: string) {
    if (runningNodes.has(nodeId)) return
    const task = tasks.value.find(
      (task) => task.nodeId === nodeId && task.kind === 'upload' && task.status === 'queued',
    )
    if (!task) return
    const job = uploads.get(task.id)
    if (!job) return
    runningNodes.add(nodeId)
    const generation = session
    void job.run().finally(() => {
      if (generation !== session) return
      uploads.delete(task.id)
      runningNodes.delete(nodeId)
      drain(nodeId)
    })
  }

  /** 校验并接收上传批次；文件引用由执行闭包持有直至结束。 */
  function submitUpload(nodeId: string, directory: string, selection: FileUploadSelection) {
    if (
      !selection.files.length ||
      selection.files.some(
        ({ relativePath }) =>
          !relativePath ||
          relativePath.includes('\\') ||
          relativePath.includes('\0') ||
          relativePath.split('/').some((part) => !part || part === '.' || part === '..'),
      )
    ) {
      useToastStore().error(i18n.global.t('app.fileManager.uploadInvalidPath'))
      return false
    }
    selection = { ...selection, files: selection.files.map((source) => ({ ...source })) }
    const runner = createFileUploadRunner(nodeId, i18n.global.t)
    const task = baseTask(nodeId, 'upload', crypto.randomUUID())
    task.execution = 'browser'
    task.name = selection.displayName
    task.path = directory
    task.affectedDirectories = [
      ...new Set([
        directory,
        ...selection.files.flatMap(({ relativePath }) => {
          const segments = relativePath.split('/').slice(0, -1)
          return segments.map(
            (_, index) =>
              `${directory.replace(/\/+$/, '')}/${segments.slice(0, index + 1).join('/')}`,
          )
        }),
      ]),
    ]
    task.operationItems = selection.files.map(({ relativePath }) => ({
      path: relativePath,
      targetPath: directory.replace(/\/+$/, '') + '/' + relativePath,
      status: 'pending',
    }))
    task.totalFiles = selection.files.length
    task.totalBytes = selection.files.reduce((sum, source) => sum + source.file.size, 0)
    tasks.value.push(task)
    const record = tasks.value.find((item) => item.id === task.id)!
    const generation = session
    uploads.set(task.id, {
      cancel: runner.cancelUpload,
      dispose: runner.dispose,
      run: async () => {
        const scope = effectScope(true)
        scope.run(() =>
          watch(
            runner.uploadTask,
            (state: FileUploadTaskState) => {
              if (generation !== session) return
              if (state.connectionError && !record.connectionError)
                useToastStore().error(state.connectionError)
              Object.assign(record, {
                stage: state.committing ? 'committing' : undefined,
                status: state.status,
                progress: state.status === 'preparing' ? undefined : state.progressPercent,
                totalBytes: state.totalBytes,
                transferredBytes: state.transferredBytes,
                totalFiles: state.totalFiles,
                completedFiles: state.completedFiles,
                failedFiles: state.failedFiles,
                currentFile: state.currentFile,
                failures: state.failures,
                error: state.errorSummary,
                connectionError: state.connectionError,
              })
            },
            { deep: true, flush: 'sync' },
          ),
        )
        try {
          await runner.startUpload(directory, selection, (index, status, errorSummary) => {
            const item = record.operationItems?.[index]
            if (item) Object.assign(item, { status, errorSummary })
          })
        } finally {
          scope.stop()
          if (generation === session) finish(record)
        }
      },
    })
    drain(nodeId)
    return true
  }

  // 只保存本标签页主动发起的任务 ID。恢复时仍由 Agent 校验身份，不缓存路径和入口。
  const pendingImports = new Map<string, string>()
  const storageKey = 'veydeck.pendingTrafficImports'

  /** 禁用会话存储时，当前页面仍跟踪节点任务。 */
  function savePendingImports() {
    try {
      if (pendingImports.size)
        sessionStorage.setItem(storageKey, JSON.stringify([...pendingImports]))
      else sessionStorage.removeItem(storageKey)
    } catch {
      /* 服务端发现仍然可用。 */
    }
  }

  /** 同一标签页只自动打开一次，且必须是原节点上的同一安装实例。 */
  function openImport(nodeId: string, source: TrafficImportTask) {
    const { app, importId } = source
    if (
      !app?.entryTarget ||
      !importId ||
      app.nodeId !== nodeId ||
      app.suiteInstanceId !== source.targetInstanceId ||
      app.appEntryId !== 'main'
    ) {
      useToastStore().error(i18n.global.t('fileBrowser.trafficEntryUnavailable'))
      return
    }
    const manager = useWindowManagerStore()
    const existing = manager.openWindows?.find((item) => item.id === app.appId)
    if (
      existing?.payload?.nodeId === nodeId &&
      existing.payload.suiteInstanceId === app.suiteInstanceId &&
      existing.payload.appEntryId === 'main'
    ) {
      // 保持 iframe 地址和窗口几何信息不变，通过消息切换已导入的文件。
      existing.payload = { ...existing.payload, pcapId: importId, selectionId: crypto.randomUUID() }
      existing.isMinimized = false
      manager.focusWindow(existing.id)
      return
    }
    const url = new URL(app.entryTarget, window.location.origin)
    url.searchParams.set('pcapId', importId)
    useWindowManagerStore().openWindowWithPayload(
      'suite-web-app',
      {
        url: url.href,
        title: app.title,
        suiteInstanceId: app.suiteInstanceId,
        nodeId,
        appEntryId: app.appEntryId,
      },
      {
        instanceId: app.appId,
        title: app.title,
        icon: app.icon,
        width: app.defaultWidth,
        height: app.defaultHeight,
        minWidth: app.minWidth,
        minHeight: app.minHeight,
        nodeId,
        nodeScope: 'explicit-node',
        nodeSwitchPolicy: 'allow',
      },
    )
  }

  /** 提交结束标记后等待套件确认，确认前进度最多显示 99%。 */
  function applyImport(task: CenterTask, source: TrafficImportTask) {
    const complete = source.status === 'completed'
    const failed = source.status === 'failed'
    Object.assign(task, {
      serverId: source.taskId,
      sourceInstanceId: source.sourceInstanceId ?? undefined,
      artifactId: source.artifactId ?? undefined,
      path: source.path,
      name: source.path.split('/').pop() || source.path,
      status: source.status === 'committing' ? 'running' : source.status,
      stage:
        source.status === 'committing'
          ? 'committing'
          : source.status === 'running'
            ? 'sendingToTrafficAnalysis'
            : undefined,
      totalFiles: 1,
      completedFiles: complete ? 1 : 0,
      failedFiles: failed ? 1 : 0,
      totalBytes: source.totalBytes,
      transferredBytes: source.transferredBytes,
      createdAt: source.createdAt,
      progress: complete
        ? 100
        : source.totalBytes
          ? Math.min(99, Math.floor((source.transferredBytes * 100) / source.totalBytes))
          : undefined,
      error: source.errorSummary || undefined,
      connectionError: undefined,
    })
    if (!isTaskActive(task) && pendingImports.get(source.taskId) === task.nodeId) {
      pendingImports.delete(source.taskId)
      savePendingImports()
      if (complete) {
        try {
          openImport(task.nodeId, source)
        } catch {
          // 打开窗口失败不改变节点已完成的导入结果。
          useToastStore().error(i18n.global.t('fileBrowser.trafficEntryUnavailable'))
        }
      } else if (failed)
        useToastStore().error(task.error || i18n.global.t('fileBrowser.operationFailed'))
    }
  }

  /** 发现其他窗口的活动导入时只展示进度，不抢占其导航。 */
  function registerImport(nodeId: string, source: TrafficImportTask) {
    const id = nodeId + ':traffic:' + source.taskId
    if (tasks.value.some((item) => item.id === id)) return
    const task = baseTask(nodeId, 'trafficAnalysis', id)
    task.category = 'other'
    tasks.value.push(task)
    const record = tasks.value.find((item) => item.id === id)!
    applyImport(record, source)
    if (isTaskActive(record)) track(record)
    else finish(record)
  }

  /** 只跟踪当前标签页主动打开的成品。Agent 合并并发请求后，改用实际任务 ID。 */
  async function sendCapture(nodeId: string, sourceInstanceId: string, artifactId: string) {
    const generation = session
    const taskId = crypto.randomUUID()
    let pendingId: string = taskId
    pendingImports.set(taskId, nodeId)
    savePendingImports()
    try {
      const client = fsApi.forNode(nodeId)
      let result = await client.createCaptureImport({ taskId, sourceInstanceId, artifactId })
      if (generation !== session) return
      if (!result.success && (result.code === -1 || result.code >= 500)) {
        result = await client.trafficImportDetail(taskId)
      }
      if (generation !== session) return
      const source = result.data
      if (
        !result.success ||
        !source ||
        source.artifactId !== artifactId ||
        source.sourceInstanceId !== sourceInstanceId
      )
        throw new Error(result.message || i18n.global.t('fileBrowser.operationFailed'))
      pendingImports.delete(taskId)
      pendingId = source.taskId
      pendingImports.set(pendingId, nodeId)
      savePendingImports()
      const existing = tasks.value.find(
        (item) =>
          item.nodeId === nodeId &&
          item.serverId === source.taskId &&
          item.kind === 'trafficAnalysis',
      )
      if (!existing) registerImport(nodeId, source)
      else if (!isTaskActive(existing)) {
        // 受理回执可能比发现任务的轮询更晚，按最新快照打开，避免回退终态。
        const latest = await client.trafficImportDetail(source.taskId)
        if (generation !== session) return
        if (latest.success && latest.data) applyImport(existing, latest.data)
        else throw new Error(latest.message)
      }
    } catch (error) {
      if (generation !== session) return
      pendingImports.delete(pendingId)
      savePendingImports()
      useToastStore().error(error instanceof Error ? error.message : String(error))
    }
  }

  /** 先创建本地占位，节点受理后由独立任务接管执行。 */
  async function sendToTrafficAnalysis(
    nodeId: string,
    entry: Pick<FsEntry, 'name' | 'path' | 'sizeBytes' | 'revision'>,
  ) {
    if (
      tasks.value.some(
        (task) =>
          task.kind === 'trafficAnalysis' &&
          task.nodeId === nodeId &&
          task.path === entry.path &&
          isTaskActive(task),
      )
    )
      return
    const taskId = crypto.randomUUID()
    const id = nodeId + ':traffic:' + taskId
    const task = baseTask(nodeId, 'trafficAnalysis', id)
    Object.assign(task, {
      category: 'other',
      name: entry.name,
      path: entry.path,
      totalFiles: 1,
      totalBytes: entry.sizeBytes || 0,
    })
    tasks.value.push(task)
    const record = tasks.value.find((item) => item.id === id)!
    const generation = session
    pendingImports.set(taskId, nodeId)
    savePendingImports()
    try {
      const result = await fsApi
        .forNode(nodeId)
        .createTrafficImport({ taskId, path: entry.path, revision: entry.revision })
      if (generation !== session) return
      // 受理回执丢失时按原 ID 查询，禁止重复创建导入。
      if (!result.success && (result.code === -1 || result.code >= 500)) {
        record.serverId = taskId
        track(record)
        return
      }
      if (!result.success || result.data?.taskId !== taskId)
        throw new Error(result.message || i18n.global.t('fileBrowser.operationFailed'))
      applyImport(record, result.data)
      if (isTaskActive(record)) track(record)
      else finish(record)
    } catch (error) {
      if (generation !== session) return
      pendingImports.delete(taskId)
      savePendingImports()
      record.status = 'failed'
      record.failedFiles = 1
      record.error = error instanceof Error ? error.message : String(error)
      useToastStore().error(record.error)
      finish(record)
    }
  }

  /** 将服务端任务事实映射为展示摘要。 */
  function applyOperation(task: CenterTask, source: FileOperationTask) {
    Object.assign(task, {
      operationItems: source.items,
      status: source.status,
      stage: source.stage,
      progress: ['queued', 'validating', 'preparing', 'scanning'].includes(source.stage)
        ? undefined
        : source.progressPercent,
      totalBytes: source.totalBytes,
      transferredBytes: source.processedBytes,
      totalFiles: source.totalItemCount,
      completedFiles: source.completedItemCount,
      failedFiles: source.failedItemCount,
      error: source.errorSummary,
      cleanupWarning: source.cleanupWarning,
      failures: source.items
        .filter((item) => item.errorSummary)
        .map((item) => ({ path: item.path, message: item.errorSummary! })),
      connectionError: undefined,
    })
  }
  /** 映射下载传输；仅宣告服务端传输结果。 */
  function applyDownload(task: CenterTask, source: FileTransfer) {
    Object.assign(task, {
      status: source.status,
      totalFiles: 1,
      completedFiles: source.status === 'completed' ? 1 : 0,
      failedFiles: ['failed', 'expired'].includes(source.status) ? 1 : 0,
      totalBytes: source.sizeBytes,
      transferredBytes: source.transferredBytes,
      progress:
        source.status === 'completed'
          ? 100
          : source.sizeBytes
            ? Math.min(100, Math.round((source.transferredBytes / source.sizeBytes) * 100))
            : undefined,
      error: source.errorSummary,
      connectionError: undefined,
    })
  }

  /** 单个任务使用串行轮询；异常保留事实并指数退避。 */
  function track(task: CenterTask) {
    if (polls.has(task.id) || !isTaskActive(task)) return
    const state = {
      timer: undefined as ReturnType<typeof setTimeout> | undefined,
      inFlight: false,
      refreshPending: false,
      refresh() {
        if (state.inFlight) state.refreshPending = true
        else {
          clearTimeout(state.timer)
          void tick()
        }
      },
      delay: 1000,
    }
    polls.set(task.id, state)
    const generation = session
    const tick = async () => {
      if (generation !== session || !polls.has(task.id)) return
      state.inFlight = true
      try {
        const client = fsApi.forNode(task.nodeId)
        if (task.kind === 'trafficAnalysis') {
          const response = await client.trafficImportDetail(task.serverId!)
          if (generation !== session || !isTaskActive(task)) return
          if (!response.success && response.code === 404) {
            pendingImports.delete(task.serverId!)
            savePendingImports()
            task.status = 'failed'
            task.failedFiles = 1
            task.stage = undefined
            task.connectionError = undefined
            task.error = response.message || i18n.global.t('fileBrowser.operationFailed')
            useToastStore().error(task.error)
          } else {
            if (!response.success || !response.data) throw new Error(response.message)
            if (
              task.status !== 'cancelling' ||
              !['queued', 'running'].includes(response.data.status)
            )
              applyImport(task, response.data)
          }
        } else if (task.kind === 'download') {
          const response = await client.transferDetail(task.serverId!)
          if (generation !== session || !isTaskActive(task)) return
          if (!response.success || !response.data) throw new Error(response.message)
          applyDownload(task, response.data)
        } else {
          const response = await client.taskDetail(task.serverId!)
          if (generation !== session || !isTaskActive(task)) return
          if (!response.success || !response.data) throw new Error(response.message)
          // 迟到的执行中快照不能覆盖取消意图，终态仍以服务端为准。
          if (task.status !== 'cancelling' || !['queued', 'running'].includes(response.data.status))
            applyOperation(task, response.data)
        }
        state.delay = 1000
        if (!isTaskActive(task)) {
          polls.delete(task.id)
          finish(task)
          return
        }
      } catch (error) {
        if (generation !== session || !isTaskActive(task)) return
        const message = error instanceof Error ? error.message : String(error)
        if (!task.connectionError)
          useToastStore().error(task.name + ' · ' + i18n.global.t('taskCenter.connectionError'))
        task.connectionError = message || i18n.global.t('taskCenter.connectionError')
        state.delay = Math.min(15000, state.delay * 2)
      } finally {
        state.inFlight = false
      }
      if (generation === session && polls.has(task.id))
        state.timer = setTimeout(() => void tick(), state.refreshPending ? 0 : state.delay)
      state.refreshPending = false
    }
    state.timer = setTimeout(() => void tick(), 1000)
  }

  /** 登记服务端文件任务，相同节点与 ID 只保留一条记录。 */
  function registerOperation(nodeId: string, source: FileOperationTask, targetDirectory?: string) {
    const id = `${nodeId}:operation:${source.taskId}`
    const existing = tasks.value.find((task) => task.id === id)
    if (existing) return
    const task = baseTask(nodeId, source.operation, id)
    task.serverId = source.taskId
    task.name = source.items[0]?.path.split('/').pop() || source.taskId
    task.path = targetDirectory || source.items[0]?.targetPath || source.items[0]?.path || ''
    task.createdAt = source.createdAt
    task.affectedDirectories = [
      ...new Set(
        source.items
          .flatMap((item) => [
            parentPath(item.path),
            ...(item.targetPath ? [parentPath(item.targetPath)] : []),
          ])
          .concat(targetDirectory ? [targetDirectory] : []),
      ),
    ]
    applyOperation(task, source)
    tasks.value.push(task)
    const record = tasks.value.find((task) => task.id === id)!
    if (isTaskActive(record)) track(record)
    else finish(record)
  }

  /** 登记浏览器已启动的下载，不重新发起浏览器下载请求。 */
  function registerDownload(nodeId: string, source: FileTransfer) {
    const id = `${nodeId}:download:${source.transferId}`
    if (tasks.value.some((task) => task.id === id)) return
    const task = baseTask(nodeId, 'download', id)
    Object.assign(task, {
      serverId: source.transferId,
      name: source.path.split('/').pop() || source.path,
      path: source.path,
      createdAt: source.createdAt,
    })
    applyDownload(task, source)
    tasks.value.push(task)
    const record = tasks.value.find((task) => task.id === id)!
    if (isTaskActive(record)) track(record)
    else finish(record)
  }

  /** 取消操作必须由服务端确认；冲突时继续跟踪真实状态。 */
  async function cancel(id: string) {
    const task = tasks.value.find((task) => task.id === id)
    if (!task || !canCancelTask(task) || task.status === 'cancelling') return
    if (task.execution === 'browser') {
      if (task.status === 'queued') {
        task.status = 'cancelled'
        uploads.delete(id)
        finish(task)
      } else await uploads.get(id)?.cancel()
      return
    }
    const generation = session
    const previousStatus = task.status
    task.status = 'cancelling'
    try {
      const client = fsApi.forNode(task.nodeId)
      if (task.kind === 'trafficAnalysis') {
        const response = await client.cancelTrafficImport(task.serverId!)
        if (generation !== session || !isTaskActive(task)) return
        if (!response.success || !response.data) throw new Error(response.message)
        applyImport(task, response.data)
      } else {
        const response = await client.cancelTask(task.serverId!)
        if (generation !== session || !isTaskActive(task)) return
        if (!response.success || !response.data) throw new Error(response.message)
        applyOperation(task, response.data)
      }
      if (!isTaskActive(task)) {
        const poll = polls.get(task.id)
        if (poll?.timer) clearTimeout(poll.timer)
        polls.delete(task.id)
        finish(task)
      }
    } catch (error) {
      if (generation !== session || !isTaskActive(task)) return
      if (task.stage !== 'rollingBack') task.status = previousStatus
      useToastStore().error(
        task.name +
          ' · ' +
          ((error instanceof Error && error.message) || i18n.global.t('taskCenter.cancelFailed')),
      )
      polls.get(id)?.refresh()
    }
  }

  /** 在最多四个节点上并行发现活动任务，不恢复浏览器上传。 */
  async function discover() {
    if (discovering.value) {
      rediscover = true
      return
    }
    discovering.value = true
    const generation = session
    const nodes = useNodeStore()
      .nodes.filter((node) => node.status === 'online')
      .map((node) => node.id)
    for (const id of discoveryFailures.value)
      if (!nodes.includes(id)) discoveryFailures.value.delete(id)
    const worker = async () => {
      while (nodes.length && generation === session) {
        const nodeId = nodes.shift()!
        const client = fsApi.forNode(nodeId)
        const results = await Promise.allSettled([
          client.activeTasks(),
          client.activeTransfers(),
          client.activeTrafficImports(),
        ])
        if (generation !== session) return
        if (
          results.some(
            (result) => result.status === 'rejected' || !result.value.success || !result.value.data,
          )
        ) {
          if (!discoveryFailures.value.has(nodeId))
            useToastStore().error(
              i18n.global.t('taskCenter.discoveryFailed', {
                node: useNodeStore().nodes.find((n) => n.id === nodeId)?.name || nodeId,
              }),
            )
          discoveryFailures.value.add(nodeId)
        } else discoveryFailures.value.delete(nodeId)
        const [operations, transfers, imports] = results
        if (imports?.status === 'fulfilled' && imports.value.success)
          for (const task of imports.value.data || []) registerImport(nodeId, task)
        // 页面刷新期间已完成的任务不再出现在活动列表里，按 ID 补取终态。
        for (const [taskId, ownerNode] of pendingImports) {
          if (
            ownerNode !== nodeId ||
            tasks.value.some((item) => item.id === nodeId + ':traffic:' + taskId)
          )
            continue
          const result = await client.trafficImportDetail(taskId).catch(() => undefined)
          if (generation !== session) return
          if (!result || (!result.success && result.code !== 404)) {
            discoveryFailures.value.add(nodeId)
            continue
          }
          if (result.success && result.data) registerImport(nodeId, result.data)
          else if (result.code === 404) {
            pendingImports.delete(taskId)
            savePendingImports()
          }
        }
        if (operations?.status === 'fulfilled' && operations.value.success)
          for (const task of operations.value.data || []) registerOperation(nodeId, task)
        if (transfers?.status === 'fulfilled' && transfers.value.success)
          for (const transfer of transfers.value.data || [])
            if (transfer.direction === 'download') registerDownload(nodeId, transfer)
      }
    }
    try {
      await Promise.all(Array.from({ length: Math.min(nodes.length, 4) }, worker))
    } finally {
      if (generation === session) {
        discovering.value = false
        if (rediscover) {
          rediscover = false
          void discover()
        }
      }
    }
  }

  /** 桌面挂载时启动发现任务；节点上线立即触发一次补充发现。 */
  function start() {
    if (discoveryTimer) return
    try {
      const saved: unknown = JSON.parse(sessionStorage.getItem(storageKey) || '[]')
      if (Array.isArray(saved))
        for (const pair of saved) {
          if (Array.isArray(pair) && typeof pair[0] === 'string' && typeof pair[1] === 'string')
            pendingImports.set(pair[0], pair[1])
        }
    } catch {
      /* 忽略不可用的本地状态。 */
    }
    void discover()
    discoveryTimer = setInterval(() => void discover(), 30000)
    speedTimer = setInterval(sampleSpeeds, 1000)
    stopNodeWatch = watch(
      () =>
        useNodeStore()
          .nodes.map((node) => `${node.id}:${node.status}`)
          .join(','),
      () => void discover(),
    )
  }
  /** 捕获提交所属会话，防止登出前的响应回流到下一次登录。 */
  function captureSession() {
    return session
  }
  /** 判断短请求返回时是否仍属于原桌面会话。 */
  function isCurrentSession(generation: number) {
    return session === generation
  }
  /** 会话结束后停止所有跟踪并清空个人摘要，不取消服务端任务。 */
  function reset() {
    session += 1
    pendingImports.clear()
    savePendingImports()
    if (discoveryTimer) clearInterval(discoveryTimer)
    discoveryTimer = undefined
    if (speedTimer) clearInterval(speedTimer)
    speedTimer = undefined
    speedSamples.clear()
    stopNodeWatch?.()
    stopNodeWatch = undefined
    for (const state of polls.values()) if (state.timer) clearTimeout(state.timer)
    polls.clear()
    for (const job of uploads.values()) job.dispose()
    uploads.clear()
    runningNodes.clear()
    discovering.value = false
    rediscover = false
    discoveryFailures.value.clear()
    tasks.value = []
    selectedTab.value = 'files'
    listeners.clear()
    operationListeners.clear()
  }

  return {
    tasks,
    selectedTab,
    sortedTasks,
    activeCount,
    hasBrowserUploads,
    open,
    remove,
    clearFinished,
    subscribe,
    subscribeOperation,
    submitUpload,
    sendToTrafficAnalysis,
    sendCapture,
    registerOperation,
    captureSession,
    isCurrentSession,
    registerDownload,
    cancel,
    discover,
    discovering,
    discoveryIncomplete: computed(() => discoveryFailures.value.size > 0),
    start,
    reset,
  }
})
