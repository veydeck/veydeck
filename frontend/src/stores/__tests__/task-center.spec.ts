import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises } from '@vue/test-utils'
import { useTaskCenterStore } from '@/stores/task-center'
import type { FileOperationTask } from '@/api/interface/fs'

const mocks = vi.hoisted(() => ({
  forNode: vi.fn(),
  nodes: [
    { id: 'a', name: 'A', status: 'online' },
    { id: 'b', name: 'B', status: 'online' },
  ],
  info: vi.fn(),
  error: vi.fn(),
  openSuite: vi.fn(),
  focus: vi.fn(),
  windows: [] as unknown[],
}))
vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({
    openWindow: vi.fn(),
    openWindowWithPayload: mocks.openSuite,
    openWindows: mocks.windows,
    focusWindow: mocks.focus,
  }),
}))
vi.mock('@/api/modules/fs', () => ({ fsApi: { forNode: mocks.forNode } }))
vi.mock('@/stores/node', () => ({ useNodeStore: () => ({ nodes: mocks.nodes }) }))
vi.mock('@/stores/toast', () => ({
  useToastStore: () => ({ info: mocks.info, error: mocks.error }),
}))

const ok = <T>(data: T) => ({ success: true, data, message: '' })
/** 创建可被测试控制的异步请求。 */
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((done) => {
    resolve = done
  })
  return { promise, resolve }
}
const operation = (
  taskId: string,
  status: FileOperationTask['status'] = 'running',
): FileOperationTask => ({
  taskId,
  nodeId: 'a',
  operation: 'copy',
  status,
  stage: 'copying',
  progressPercent: 42,
  totalItemCount: 2,
  completedItemCount: 0,
  failedItemCount: 0,
  totalBytes: 100,
  processedBytes: 42,
  items: [{ path: '/source/file', targetPath: '/dest/file', status: 'running' }],
  createdAt: new Date().toISOString(),
})
const selection = (name: string) => ({
  kind: 'files' as const,
  displayName: name,
  files: [{ file: new File(['abc'], name), relativePath: name }],
})

/** 验证全局队列、会话边界与服务端事实恢复。 */
describe('task center', () => {
  let center: ReturnType<typeof useTaskCenterStore>
  let client: ReturnType<typeof createClient>
  function createClient() {
    return {
      createCaptureImport: vi.fn(),
      createTrafficImport: vi
        .fn()
        .mockImplementation(({ taskId }) => Promise.resolve(ok(importSnapshot(taskId)))),
      activeTrafficImports: vi.fn().mockResolvedValue(ok([])),
      trafficImportDetail: vi.fn(),
      cancelTrafficImport: vi.fn(),
      activeTasks: vi.fn().mockResolvedValue(ok([])),
      activeTransfers: vi.fn().mockResolvedValue(ok([])),
      taskDetail: vi.fn(),
      transferDetail: vi.fn(),
      cancelTask: vi.fn(),
      mkdir: vi.fn().mockResolvedValue(ok({})),
      createTransfer: vi
        .fn()
        .mockImplementation(({ path, sizeBytes }) =>
          Promise.resolve(
            ok({ transferId: path, transferredBytes: 0, sizeBytes, status: 'created' }),
          ),
        ),
      uploadChunk: vi.fn().mockResolvedValue(ok({ transferredBytes: 3 })),
      completeTransfer: vi.fn().mockResolvedValue(ok({ status: 'completed' })),
      cancelTransfer: vi.fn().mockResolvedValue(ok({ status: 'cancelled' })),
    }
  }
  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    mocks.windows.length = 0
    setActivePinia(createPinia())
    client = createClient()
    mocks.forNode.mockReturnValue(client)
    center = useTaskCenterStore()
  })
  afterEach(() => {
    center.reset()
    vi.useRealTimers()
  })

  const entry = { name: 'capture.PCAPNG', path: '/capture.PCAPNG', revision: 'v1', sizeBytes: 100 }
  /** 模拟已固定目标实例的导入快照。 */
  function importSnapshot(taskId: string, status = 'running') {
    return {
      taskId,
      status,
      path: entry.path,
      totalBytes: 100,
      transferredBytes: status === 'completed' ? 100 : 42,
      targetInstanceId: 'packet-instance',
      createdAt: new Date().toISOString(),
      ...(status === 'completed'
        ? {
            importId: 'new-capture',
            app: {
              appId: 'packet-app',
              nodeId: 'a',
              suiteInstanceId: 'packet-instance',
              appEntryId: 'main',
              entryTarget: '/suite/',
              title: '流量解析',
              icon: '/icon.png',
            },
          }
        : {}),
    }
  }

  it('成品提交合并至实际任务，完成后恢复原窗口且不刷新 iframe', async () => {
    const existing = {
      id: 'packet-app',
      isMinimized: true,
      payload: {
        nodeId: 'a',
        suiteInstanceId: 'packet-instance',
        appEntryId: 'main',
        url: '/suite/?pcapId=previous',
      },
    }
    mocks.windows.push(existing)
    const source = { artifactId: 'artifact', sourceInstanceId: 'sim' }
    client.createCaptureImport.mockResolvedValue(ok({ ...importSnapshot('shared'), ...source }))
    await center.sendCapture('a', 'sim', 'artifact')
    await center.sendCapture('a', 'sim', 'artifact')
    expect(center.tasks).toHaveLength(1)
    expect(center.tasks[0]).toMatchObject({ ...source, serverId: 'shared' })
    expect(client.createCaptureImport).toHaveBeenCalledWith({
      ...source,
      taskId: expect.any(String),
    })
    client.trafficImportDetail.mockResolvedValue(
      ok({ ...importSnapshot('shared', 'completed'), ...source }),
    )
    await vi.advanceTimersByTimeAsync(1000)
    expect(mocks.openSuite).not.toHaveBeenCalled()
    expect(mocks.focus).toHaveBeenCalledExactlyOnceWith('packet-app')
    expect(existing).toMatchObject({
      isMinimized: false,
      payload: { pcapId: 'new-capture', url: '/suite/?pcapId=previous' },
    })
    expect(sessionStorage.getItem('veydeck.pendingTrafficImports')).toBeNull()
  })

  it('同一文件只提交一次，按节点进度更新，断线恢复后只打开一次原实例', async () => {
    void center.sendToTrafficAnalysis('a', entry)
    void center.sendToTrafficAnalysis('a', entry)
    await flushPromises()
    expect(client.createTrafficImport).toHaveBeenCalledTimes(1)
    const taskId = client.createTrafficImport.mock.calls[0]![0].taskId
    expect(client.createTrafficImport).toHaveBeenCalledWith({
      taskId,
      path: entry.path,
      revision: 'v1',
    })
    expect(center.tasks[0]).toMatchObject({
      kind: 'trafficAnalysis',
      category: 'other',
      execution: 'server',
      status: 'running',
      progress: 42,
    })
    expect(center.hasBrowserUploads).toBe(false)
    client.trafficImportDetail
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValue(ok(importSnapshot(taskId, 'completed')))
    await vi.advanceTimersByTimeAsync(1000)
    expect(center.tasks[0]?.connectionError).toBe('offline')
    expect(mocks.openSuite).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(4000)
    expect(center.tasks[0]).toMatchObject({
      status: 'completed',
      progress: 100,
      transferredBytes: 100,
      completedFiles: 1,
    })
    expect(mocks.openSuite).toHaveBeenCalledTimes(1)
    expect(mocks.openSuite).toHaveBeenCalledWith(
      'suite-web-app',
      expect.objectContaining({
        url: expect.stringContaining('/suite/?pcapId=new-capture'),
        nodeId: 'a',
      }),
      expect.objectContaining({ instanceId: 'packet-app', nodeId: 'a' }),
    )
  })

  it('提交回执丢失时按原任务 ID 恢复，不重复发送文件', async () => {
    client.createTrafficImport.mockResolvedValue({ success: false, code: -1 })
    await center.sendToTrafficAnalysis('a', entry)
    const taskId = client.createTrafficImport.mock.calls[0]![0].taskId
    client.trafficImportDetail.mockResolvedValue(ok(importSnapshot(taskId, 'completed')))
    await vi.advanceTimersByTimeAsync(1000)
    expect(client.trafficImportDetail).toHaveBeenCalledWith(taskId)
    expect(client.createTrafficImport).toHaveBeenCalledTimes(1)
    expect(mocks.openSuite).toHaveBeenCalledTimes(1)
    expect(center.activeCount).toBe(0)
  })

  it('恢复未完成的导入时保留任务，短暂查询失败不影响其他文件任务', async () => {
    sessionStorage.setItem('veydeck.pendingTrafficImports', JSON.stringify([['a1', 'a']]))
    client.activeTasks.mockResolvedValueOnce(ok([operation('existing')]))
    client.trafficImportDetail.mockRejectedValueOnce(new Error('offline'))
    center.start()
    await flushPromises()
    expect(center.tasks.some((task) => task.serverId === 'existing')).toBe(true)
    expect(center.discoveryIncomplete).toBe(true)
    client.trafficImportDetail.mockResolvedValue(ok(importSnapshot('a1', 'completed')))
    await center.discover()
    expect(mocks.openSuite).toHaveBeenCalledTimes(1)
    expect(center.discoveryIncomplete).toBe(false)
  })

  it('发现其他窗口的导入后按节点取消，不调用文件操作取消接口', async () => {
    client.activeTrafficImports.mockResolvedValueOnce(ok([importSnapshot('a1')]))
    await center.discover()
    client.cancelTrafficImport.mockResolvedValue(ok(importSnapshot('a1', 'cancelled')))
    await center.cancel(center.tasks[0]!.id)
    expect(client.cancelTrafficImport).toHaveBeenCalledWith('a1')
    expect(client.cancelTask).not.toHaveBeenCalled()
    expect(center.tasks[0]?.status).toBe('cancelled')
    expect(mocks.openSuite).not.toHaveBeenCalled()
  })

  it('刷新时补查已完成的导入，目标被替换后不打开新实例', async () => {
    sessionStorage.setItem('veydeck.pendingTrafficImports', JSON.stringify([['a1', 'a']]))
    const done = importSnapshot('a1', 'completed')
    client.trafficImportDetail.mockResolvedValue(
      ok({ ...done, app: { ...done.app, suiteInstanceId: 'replacement' } }),
    )
    center.start()
    await flushPromises()
    expect(center.tasks[0]?.status).toBe('completed')
    expect(mocks.openSuite).not.toHaveBeenCalled()
    expect(sessionStorage.getItem('veydeck.pendingTrafficImports')).toBeNull()
  })

  it('提交阶段禁止取消，登出后不处理已返回的任务结果', async () => {
    await center.sendToTrafficAnalysis('a', entry)
    const taskId = center.tasks[0]!.serverId!
    client.trafficImportDetail.mockResolvedValueOnce(ok(importSnapshot(taskId, 'committing')))
    await vi.advanceTimersByTimeAsync(1000)
    expect(center.tasks[0]?.stage).toBe('committing')
    await center.cancel(center.tasks[0]!.id)
    expect(client.cancelTrafficImport).not.toHaveBeenCalled()
    const pending = deferred<ReturnType<typeof ok<unknown>>>()
    client.trafficImportDetail.mockReturnValue(pending.promise)
    await vi.advanceTimersByTimeAsync(1000)
    center.reset()
    pending.resolve(ok(importSnapshot(taskId, 'completed')))
    await flushPromises()
    expect(center.tasks).toHaveLength(0)
    expect(mocks.openSuite).not.toHaveBeenCalled()
  })

  it('提交失败保留错误，不打开解析窗口', async () => {
    client.createTrafficImport.mockResolvedValue({ success: false, message: '套件已停用' })
    await center.sendToTrafficAnalysis('a', entry)
    expect(center.tasks[0]).toMatchObject({
      category: 'other',
      status: 'failed',
      error: '套件已停用',
      failedFiles: 1,
    })
    expect(mocks.error).toHaveBeenCalledWith('套件已停用')
    expect(mocks.openSuite).not.toHaveBeenCalled()
  })
  it('同节点 FIFO、跨节点并行，窗口展示不影响上传', async () => {
    const blocked = deferred<ReturnType<typeof ok<{ transferredBytes: number }>>>()
    client.uploadChunk.mockReturnValue(blocked.promise)
    center.submitUpload('a', '/one', selection('first'))
    center.submitUpload('a', '/two', selection('second'))
    center.submitUpload('b', '/three', selection('third'))
    center.open('files')
    await flushPromises()
    expect(client.createTransfer.mock.calls.map(([request]) => request.path)).toEqual([
      '/one/first',
      '/three/third',
    ])
    expect(center.activeCount).toBe(3)
    expect(center.tasks[1]?.status).toBe('queued')
    expect(center.hasBrowserUploads).toBe(true)
    blocked.resolve(ok({ transferredBytes: 3 }))
    await flushPromises()
    expect(client.createTransfer.mock.calls.map(([request]) => request.path)).toContain(
      '/two/second',
    )
    expect(center.tasks.every((task) => task.status === 'completed')).toBe(true)
    expect(center.hasBrowserUploads).toBe(false)
    expect(center.tasks.every((task) => task.category === 'files')).toBe(true)
  })

  it('提交窗口的作用域销毁后仍持续更新上传结果', async () => {
    const commit = deferred<ReturnType<typeof ok<{ status: string }>>>()
    client.completeTransfer.mockReturnValue(commit.promise)
    const windowScope = effectScope()
    windowScope.run(() => center.submitUpload('a', '/target', selection('file')))
    await flushPromises()
    windowScope.stop()
    commit.resolve(ok({ status: 'completed' }))
    await flushPromises()
    expect(center.tasks[0]?.status).toBe('completed')
    expect(center.tasks[0]?.completedFiles).toBe(1)
    expect(center.hasBrowserUploads).toBe(false)
  })

  it('排队取消释放批次、不发起服务端传输；完成提交前不宣告成功', async () => {
    const commit = deferred<ReturnType<typeof ok<{ status: string }>>>()
    client.completeTransfer.mockReturnValue(commit.promise)
    center.submitUpload('a', '/one', selection('first'))
    center.submitUpload('a', '/two', selection('second'))
    await flushPromises()
    expect(center.tasks[0]?.progress).toBe(99)
    expect(center.tasks[0]?.stage).toBe('committing')
    expect(center.tasks[0]?.status).toBe('uploading')
    await center.cancel(center.tasks[0]!.id)
    expect(client.cancelTransfer).not.toHaveBeenCalled()
    await center.cancel(center.tasks[1]!.id)
    expect(center.tasks[1]?.status).toBe('cancelled')
    commit.resolve(ok({ status: 'completed' }))
    await flushPromises()
    expect(client.createTransfer).toHaveBeenCalledTimes(1)
    expect(center.tasks[0]?.progress).toBe(100)
    expect(center.tasks[0]?.operationItems?.[0]).toMatchObject({
      targetPath: '/one/first',
      status: 'succeeded',
    })
    expect(center.tasks[1]?.operationItems?.[0]?.status).toBe('cancelled')
  })

  it('服务端查询失败保留状态、串行退避并在恢复后发布目录事件', async () => {
    const listener = vi.fn()
    const unsubscribe = center.subscribe(listener)
    client.taskDetail
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce(ok(operation('task', 'succeeded')))
    center.registerOperation('a', operation('task'))
    center.registerOperation('a', operation('task'))
    expect(center.tasks).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(1000)
    expect(center.tasks[0]?.status).toBe('running')
    expect(center.tasks[0]?.connectionError).toBe('offline')
    await vi.advanceTimersByTimeAsync(1999)
    expect(client.taskDetail).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(center.tasks[0]?.status).toBe('succeeded')
    expect(center.tasks[0]?.connectionError).toBeUndefined()
    expect(listener).toHaveBeenCalledWith('a', ['/source', '/dest'])
    unsubscribe()
    center.registerOperation('a', operation('next', 'failed'))
    expect(listener).toHaveBeenCalledTimes(1)
  })

  it('单个任务请求尚未返回时不重叠轮询，reset 后丢弃迟到结果', async () => {
    const pending = deferred<ReturnType<typeof ok<FileOperationTask>>>()
    client.taskDetail.mockReturnValue(pending.promise)
    center.registerOperation('a', operation('task'))
    await vi.advanceTimersByTimeAsync(20000)
    expect(client.taskDetail).toHaveBeenCalledTimes(1)
    center.reset()
    pending.resolve(ok(operation('task', 'succeeded')))
    await flushPromises()
    expect(center.tasks).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('取消请求仅更新服务端返回状态，清理阶段不能被展示为取消完成', async () => {
    client.cancelTask.mockResolvedValue(
      ok({ ...operation('task'), status: 'cancelling', stage: 'rollingBack' }),
    )
    center.registerOperation('a', operation('task'))
    await center.cancel(center.tasks[0]!.id)
    expect(center.tasks[0]?.status).toBe('cancelling')
    await center.cancel(center.tasks[0]!.id)
    expect(client.cancelTask).toHaveBeenCalledTimes(1)
    expect(center.activeCount).toBe(1)
  })

  it('取消的迟到结果不能覆盖轮询已确认的终态', async () => {
    const request = deferred<ReturnType<typeof ok<FileOperationTask>>>()
    client.cancelTask.mockReturnValue(request.promise)
    client.taskDetail.mockResolvedValue(ok(operation('task', 'succeeded')))
    center.registerOperation('a', operation('task'))
    const cancelling = center.cancel(center.tasks[0]!.id)
    await vi.advanceTimersByTimeAsync(1000)
    expect(center.tasks[0]?.status).toBe('succeeded')
    request.resolve(ok({ ...operation('task'), status: 'cancelling' }))
    await cancelling
    expect(center.tasks[0]?.status).toBe('succeeded')
    expect(center.activeCount).toBe(0)
  })

  it('取消确认后忽略在途轮询的旧状态', async () => {
    const request = deferred<ReturnType<typeof ok<FileOperationTask>>>()
    client.taskDetail.mockReturnValue(request.promise)
    client.cancelTask.mockResolvedValue(ok(operation('task', 'cancelled')))
    center.registerOperation('a', operation('task'))
    await vi.advanceTimersByTimeAsync(1000)
    await center.cancel(center.tasks[0]!.id)
    request.resolve(ok(operation('task')))
    await flushPromises()
    expect(center.tasks[0]?.status).toBe('cancelled')
    expect(center.activeCount).toBe(0)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('取消被接受后，迟到的运行快照不能覆盖回滚阶段，后续仍能收取终态', async () => {
    const request = deferred<ReturnType<typeof ok<FileOperationTask>>>()
    client.taskDetail
      .mockReturnValueOnce(request.promise)
      .mockResolvedValueOnce(ok(operation('task', 'cancelled')))
    client.cancelTask.mockResolvedValue(
      ok({ ...operation('task', 'cancelling'), stage: 'rollingBack' }),
    )
    center.registerOperation('a', operation('task'))
    await vi.advanceTimersByTimeAsync(1000)
    await center.cancel(center.tasks[0]!.id)
    request.resolve(ok(operation('task')))
    await flushPromises()
    expect(center.tasks[0]).toMatchObject({ status: 'cancelling', stage: 'rollingBack' })
    await vi.advanceTimersByTimeAsync(1000)
    expect(center.tasks[0]?.status).toBe('cancelled')
  })

  it('取消被拒绝后通知并立即重新获取真实阶段', async () => {
    client.cancelTask.mockResolvedValue({ success: false, message: 'conflict' })
    client.taskDetail.mockResolvedValue(ok({ ...operation('task'), stage: 'cleaningUp' }))
    center.registerOperation('a', operation('task'))
    await center.cancel(center.tasks[0]!.id)
    await flushPromises()
    expect(mocks.error).toHaveBeenCalledWith(expect.stringContaining('conflict'))
    expect(center.tasks[0]).toMatchObject({ status: 'running', stage: 'cleaningUp' })
    expect(center.tasks[0]?.connectionError).toBeUndefined()
  })

  it('部分发现失败时按节点去重并保留成功结果，恢复后再次失败重新提示', async () => {
    client.activeTasks.mockResolvedValue(ok([operation('active')]))
    client.activeTransfers.mockRejectedValue(new Error('offline'))
    await center.discover()
    await center.discover()
    expect(center.discoveryIncomplete).toBe(true)
    expect(center.tasks).toHaveLength(2)
    expect(mocks.error).toHaveBeenCalledTimes(2)
    client.activeTransfers.mockResolvedValue(ok([]))
    await center.discover()
    expect(center.discoveryIncomplete).toBe(false)
    client.activeTransfers.mockResolvedValue({ success: false })
    await center.discover()
    expect(mocks.error).toHaveBeenCalledTimes(4)
  })

  it('活动发现只接入文件任务和下载，去重且不接管上传', async () => {
    client.activeTasks.mockResolvedValue(ok([operation('task')]))
    client.activeTransfers.mockResolvedValue(
      ok([
        {
          transferId: 'upload',
          direction: 'upload',
          status: 'receiving',
          path: '/file',
          sizeBytes: 100,
          transferredBytes: 10,
        },
        {
          transferId: 'download',
          direction: 'download',
          status: 'streaming',
          path: '/file',
          sizeBytes: 100,
          transferredBytes: 10,
        },
      ]),
    )
    center.start()
    await flushPromises()
    expect(center.tasks).toHaveLength(4)
    expect(center.tasks.some((task) => task.kind === 'upload')).toBe(false)
    center.start()
    expect(client.activeTasks).toHaveBeenCalledTimes(2)
  })

  it('最多保留 100 条终态，活动任务不可清除', () => {
    center.registerOperation('a', operation('active'))
    for (let i = 0; i < 105; i++) center.registerOperation('a', operation(String(i), 'succeeded'))
    expect(center.tasks).toHaveLength(101)
    center.remove('a:operation:active')
    expect(center.activeCount).toBe(1)
    center.clearFinished('files')
    expect(center.tasks).toHaveLength(1)
    expect(center.tasks[0]?.id).toBe('a:operation:active')
  })

  it('拒绝目录逃逸，不创建任务', () => {
    const invalid = selection('file')
    invalid.files[0]!.relativePath = '../file'
    expect(center.submitUpload('a', '/target', invalid)).toBe(false)
    expect(center.tasks).toHaveLength(0)
  })
  it('上传下载速度根据真实字节增量采样，结束后不保留旧速度', async () => {
    let time = 0
    vi.spyOn(performance, 'now').mockImplementation(() => time)
    client.transferDetail.mockImplementation(async (id: string) =>
      ok({
        transferId: id,
        status: 'streaming',
        sizeBytes: 10000,
        transferredBytes: time,
        path: '/download',
      }),
    )
    center.registerDownload('a', {
      transferId: 'download',
      nodeId: 'a',
      direction: 'download',
      status: 'streaming',
      path: '/download',
      sizeBytes: 10000,
      transferredBytes: 0,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
      expiresAt: new Date().toISOString(),
    })
    center.start()
    time = 1000
    await vi.advanceTimersByTimeAsync(1000)
    time = 2000
    await vi.advanceTimersByTimeAsync(1000)
    expect(center.tasks[0]?.bytesPerSecond).toBe(1000)
    center.tasks[0]!.status = 'completed'
    time = 3000
    await vi.advanceTimersByTimeAsync(1000)
    expect(center.tasks[0]?.bytesPerSecond).toBeUndefined()
  })
})
