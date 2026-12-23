import { defineComponent } from 'vue'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { DiskDetail, DiskInventory, DiskOperation } from '@/api/generated/disks'
import { disksApi } from '@/api/modules/disks'
import { useDiskManager } from '@/composables/useDiskManager'
import en from '@/locales/en'
import zh from '@/locales/zh'

vi.mock('@/api/modules/disks', () => ({
  disksApi: {
    inventory: vi.fn(),
    detail: vi.fn(),
    createOperation: vi.fn(),
    operation: vi.fn(),
    cancelOperation: vi.fn(),
  },
}))

const api = vi.mocked(disksApi)
const response = <T>(data: T) => ({ success: true, code: 200, message: '', data })
const inventory = (deviceName: string): DiskInventory => ({
  node: { nodeId: 'local', nodeName: 'Local' },
  status: 'ready',
  collectedAt: '2026-07-16T00:00:00Z',
  sourceStatuses: [],
  warnings: [],
  disks: [
    {
      diskId: `disk-${deviceName}`,
      deviceName,
      fingerprint: 'a'.repeat(64),
      sizeBytes: 1024,
      identityConfidence: 'durable',
      topologyStatus: 'blank',
      ownership: 'unknown',
      protectionReasons: [],
      capabilities: {
        canCreatePartition: true,
        canEraseAndCreatePartition: true,
        canViewDetail: true,
      },
    },
  ],
})
const operation = (): DiskOperation => ({
  operationId: 'operation-1',
  nodeId: 'local',
  kind: 'createPartition',
  status: 'queued',
  target: {},
  completedSteps: 0,
  totalSteps: 5,
  createdAt: '2026-07-16T00:00:00Z',
  updatedAt: '2026-07-16T00:00:00Z',
  capabilities: { canCancel: true },
})
const deferred = <T>() => {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((done) => (resolve = done))
  return { promise, resolve }
}
const Harness = defineComponent({ setup: () => useDiskManager('local'), template: '<div />' })
const mountHarness = () =>
  mount(Harness, {
    global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })] },
  })

describe('useDiskManager', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    sessionStorage.clear()
    api.inventory.mockResolvedValue(response(inventory('sda')))
  })
  afterEach(() => {
    vi.useRealTimers()
    vi.clearAllMocks()
  })

  it('旧刷新响应不能覆盖最新设备事实', async () => {
    const oldRequest = deferred<ReturnType<typeof response<DiskInventory>>>()
    const newRequest = deferred<ReturnType<typeof response<DiskInventory>>>()
    api.inventory
      .mockImplementationOnce(() => oldRequest.promise)
      .mockImplementationOnce(() => newRequest.promise)
    const wrapper = mountHarness()
    const latest = wrapper.vm.refresh()
    newRequest.resolve(response(inventory('sdb')))
    await latest
    oldRequest.resolve(response(inventory('sda')))
    await flushPromises()
    expect(wrapper.vm.inventory?.disks[0]?.deviceName).toBe('sdb')
    wrapper.unmount()
  })

  it('切换设备立即清空原详情，来自旧请求或错误设备的响应均不可操作', async () => {
    const detail: DiskDetail = { ...inventory('sda').disks[0]!, partitions: [], references: [] }
    const pending = deferred<ReturnType<typeof response<DiskDetail>>>()
    api.detail
      .mockResolvedValueOnce(response(detail))
      .mockImplementationOnce(() => pending.promise)
      .mockResolvedValueOnce(response(detail))
    const wrapper = mountHarness()
    await wrapper.vm.loadDetail('disk-sda')
    expect(wrapper.vm.detail?.diskId).toBe('disk-sda')
    const old = wrapper.vm.loadDetail('disk-sdb')
    expect(wrapper.vm.detail).toBeNull()
    await wrapper.vm.loadDetail('disk-sdc')
    pending.resolve(response({ ...detail, diskId: 'disk-sdb' }))
    await old
    expect(wrapper.vm.selectedDiskId).toBe('disk-sdc')
    expect(wrapper.vm.detail).toBeNull()
    expect(wrapper.vm.detailState.initialLoading).toBe(false)
    expect(wrapper.vm.detailState.error).toBeTruthy()
    wrapper.unmount()
  })

  it('关闭详情废弃在途响应', async () => {
    const wrapper = mountHarness()
    api.detail.mockResolvedValueOnce(
      response({ ...inventory('sda').disks[0]!, partitions: [], references: [] }),
    )
    const request = wrapper.vm.loadDetail('disk-sda')
    wrapper.vm.closeDetail()
    await request
    expect(wrapper.vm.selectedDiskId).toBeNull()
    expect(wrapper.vm.detail).toBeNull()
    wrapper.unmount()
  })

  it('恢复中的任务阻止变更，任务不存在后释放锁并停止轮询', async () => {
    const key = 'veydeck.diskManager.activeOperation.local'
    sessionStorage.setItem(key, 'operation-1')
    api.operation.mockResolvedValueOnce({
      success: false,
      code: 404,
      errorCode: 'DISK_OPERATION_NOT_FOUND',
      message: '任务不存在',
    })
    const wrapper = mountHarness()
    expect(wrapper.vm.activeOperation).toBe(true)
    await vi.advanceTimersByTimeAsync(5000)
    expect(api.operation).toHaveBeenCalledTimes(1)
    expect(sessionStorage.getItem(key)).toBeNull()
    expect(wrapper.vm.activeOperation).toBe(false)
    wrapper.unmount()
  })

  it('任务结束后等待清单重新采样，再开放下一次变更', async () => {
    const next = deferred<ReturnType<typeof response<DiskInventory>>>()
    sessionStorage.setItem('veydeck.diskManager.activeOperation.local', 'operation-1')
    api.operation.mockResolvedValueOnce(response({ ...operation(), status: 'succeeded' }))
    const wrapper = mountHarness()
    api.inventory.mockImplementationOnce(() => next.promise)
    await vi.advanceTimersByTimeAsync(0)
    expect(wrapper.vm.activeOperation).toBe(true)
    next.resolve(response(inventory('sdb')))
    await flushPromises()
    expect(wrapper.vm.inventory?.disks[0]?.deviceName).toBe('sdb')
    expect(wrapper.vm.activeOperation).toBe(false)
    wrapper.unmount()
  })

  it('重复提交只创建一个磁盘 operation', async () => {
    api.createOperation.mockResolvedValue(response(operation()))
    const wrapper = mountHarness()
    await flushPromises()
    const request = {
      kind: 'createPartition' as const,
      diskId: 'disk-sda',
      expectedFingerprint: 'a'.repeat(64),
    }
    await Promise.all([wrapper.vm.submit(request), wrapper.vm.submit(request)])
    expect(api.createOperation).toHaveBeenCalledTimes(1)
    wrapper.unmount()
  })
})
