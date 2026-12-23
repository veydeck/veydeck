import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { DiskDetail, DiskInventory } from '@/api/generated/disks'
import { disksApi } from '@/api/modules/disks'
import { useToastStore } from '@/stores/toast'
import { VeyActionMenu } from '@/components/ui'
import DiskManagerView from '@/apps/views/DiskManagerView.vue'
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
vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({ updateWindowRuntimeState: vi.fn() }),
}))

const inventory: DiskInventory = {
  node: { nodeId: 'local', nodeName: 'Local' },
  status: 'ready',
  collectedAt: '2026-07-16T00:00:00Z',
  sourceStatuses: [],
  warnings: [],
  disks: [
    {
      diskId: 'disk-system',
      deviceName: 'sda',
      fingerprint: 'a'.repeat(64),
      sizeBytes: 1024,
      identityConfidence: 'durable',
      topologyStatus: 'simple',
      ownership: 'system',
      protectionReasons: ['systemDevice'],
      capabilities: {
        canCreatePartition: false,
        canEraseAndCreatePartition: false,
        canViewDetail: true,
      },
    },
  ],
}

const adoptableDiskDetail: DiskDetail = {
  diskId: 'disk-external',
  deviceName: 'sdb',
  fingerprint: '795dfeed3c9ae7c0a4ba3f89416b4de1',
  sizeBytes: 10 * 1024 * 1024 * 1024,
  model: 'QEMU HARDDISK',
  serial: 'drive-scsi1',
  mediaType: 'hdd',
  identityConfidence: 'durable',
  topologyStatus: 'simple',
  ownership: 'external',
  protectionReasons: [],
  capabilities: {
    canCreatePartition: false,
    canEraseAndCreatePartition: true,
    canViewDetail: true,
  },
  eraseConfirmationText: 'ERASE 81 sdb 416b4de1',
  partitions: [
    {
      partitionId: 'part-external',
      deviceName: 'sdb1',
      partUuid: '009ff2bc-aa21-4260-904c-102464f90e0d',
      sizeBytes: 10 * 1024 * 1024 * 1024 - 2 * 1024 * 1024,
      filesystem: {
        filesystemType: 'ext4',
        uuid: '70004d7f-662c-46c0-ac84-b5e76ce2f527',
      },
      mounts: [],
      ownership: 'external',
      protectionReasons: [],
      capabilities: {
        canFormat: true,
        canAdoptFilesystem: true,
        canAdoptMounted: false,
        canMount: false,
        canUnmount: false,
        canChangeMountLocation: false,
        canRemoveManagedVolume: false,
      },
      formatConfirmationText: 'FORMAT sdb1 416b4de1',
    },
  ],
  references: [],
}

const disabledManagedDiskDetail: DiskDetail = {
  ...adoptableDiskDetail,
  ownership: 'managed',
  partitions: [
    {
      ...adoptableDiskDetail.partitions[0],
      ownership: 'managed',
      capabilities: {
        canFormat: true,
        canAdoptFilesystem: false,
        canAdoptMounted: false,
        canMount: true,
        canUnmount: false,
        canChangeMountLocation: false,
        canRemoveManagedVolume: true,
      },
      managedVolume: {
        volumeId: 'volume-managed',
        filesystemUuid: '70004d7f-662c-46c0-ac84-b5e76ce2f527',
        desiredState: 'unmounted',
        runtimeState: 'unmounted',
      },
    },
  ],
}

const mountedExternalDiskDetail: DiskDetail = {
  ...adoptableDiskDetail,
  protectionReasons: ['externalMount', 'externalFstab'],
  partitions: [
    {
      ...adoptableDiskDetail.partitions[0],
      mounts: ['/mnt/ggggg'],
      protectionReasons: ['externalMount', 'externalFstab'],
      capabilities: {
        canFormat: true,
        canAdoptFilesystem: false,
        canAdoptMounted: true,
        canMount: false,
        canUnmount: false,
        canChangeMountLocation: false,
        canRemoveManagedVolume: false,
      },
    },
  ],
  references: [
    { kind: 'mount', summary: '/mnt/ggggg' },
    { kind: 'fstab', summary: '/dev/sdb1' },
  ],
}

describe('DiskManagerView', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    sessionStorage.clear()
    vi.mocked(disksApi.inventory).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: inventory,
    })
  })

  afterEach(() => vi.useRealTimers())

  /** 保留真实菜单和表格，用可关闭的抽屉替身检查轮询与详情切换。 */
  const mountDisks = () =>
    mount(DiskManagerView, {
      props: { payload: { nodeId: 'local' } },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
        stubs: {
          VeyDrawer: {
            props: ['modelValue'],
            template: `<section v-if="modelValue"><button data-test="close" @click="$emit('update:modelValue',false)"/><slot/></section>`,
          },
        },
      },
    })

  it('切换设备读取失败后仅提供当前设备的重试入口', async () => {
    const other = { ...adoptableDiskDetail, diskId: 'other', deviceName: 'sdc', partitions: [] }
    vi.mocked(disksApi.inventory).mockResolvedValueOnce({
      success: true,
      code: 200,
      message: '',
      data: { ...inventory, disks: [adoptableDiskDetail, other] },
    })
    vi.mocked(disksApi.detail)
      .mockResolvedValueOnce({ success: true, code: 200, message: '', data: adoptableDiskDetail })
      .mockRejectedValueOnce(new Error('详情错误'))
      .mockResolvedValueOnce({ success: true, code: 200, message: '', data: other })
    const wrapper = mountDisks()
    await flushPromises()
    const menus = wrapper.findAllComponents(VeyActionMenu)
    menus[0]!.props('actions')[0]!.handler()
    await flushPromises()
    expect(wrapper.get('[data-slot="detail"]').text()).toContain('/dev/sdb1')
    await wrapper.get('[data-test="close"]').trigger('click')
    menus[1]!.props('actions')[0]!.handler()
    await flushPromises()
    expect(wrapper.find('[data-ui="volume-actions"]').exists()).toBe(false)
    expect(wrapper.get('[data-slot="detail"]').text()).not.toContain('/dev/sdb1')
    expect(wrapper.text()).not.toContain('详情错误')
    expect(useToastStore().activeNotifications[0]?.message).toBe('详情错误')
    await wrapper.get('[data-ui="detail-retry"]').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-slot="detail"]').text()).toContain('/dev/sdc')
    wrapper.unmount()
  })

  it('首次失败可重试，刷新失败保留清单并禁用变更', async () => {
    vi.mocked(disksApi.inventory)
      .mockRejectedValueOnce(new Error('首次失败'))
      .mockResolvedValueOnce({
        success: true,
        code: 200,
        message: '',
        data: { ...inventory, disks: [adoptableDiskDetail] },
      })
      .mockRejectedValueOnce(new Error('刷新异常'))
    const wrapper = mountDisks()
    await flushPromises()
    expect(wrapper.text()).not.toContain('首次失败')
    await wrapper.get('[data-ui="inventory-retry"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-ui="disk-refresh"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('/dev/sdb')
    expect(wrapper.text()).not.toContain('刷新异常')
    expect(wrapper.getComponent(VeyActionMenu).props('actions')[1]?.disabled).toBe(true)
    expect(useToastStore().activeNotifications).toHaveLength(2)
    wrapper.unmount()
  })

  it('任务轮询不重开已关闭的抽屉，故障去重并保留详情入口', async () => {
    vi.useFakeTimers()
    sessionStorage.setItem('veydeck.diskManager.activeOperation.local', 'task')
    vi.mocked(disksApi.inventory).mockResolvedValueOnce({
      success: true,
      code: 200,
      message: '',
      data: { ...inventory, disks: [adoptableDiskDetail] },
    })
    const task = {
      success: true,
      code: 200,
      message: '',
      data: {
        operationId: 'task',
        nodeId: 'local',
        kind: 'createPartition',
        status: 'queued',
        target: {},
        completedSteps: 0,
        totalSteps: 2,
        createdAt: '',
        updatedAt: '',
        capabilities: { canCancel: true },
      },
    } as const
    vi.mocked(disksApi.operation)
      .mockResolvedValueOnce(task)
      .mockResolvedValueOnce({ ...task, data: { ...task.data, status: 'preparing' } })
      .mockRejectedValue(new Error('轮询异常'))
    const wrapper = mountDisks()
    await vi.advanceTimersByTimeAsync(0)
    await wrapper.get('[data-test="close"]').trigger('click')
    await vi.advanceTimersByTimeAsync(6000)
    expect(wrapper.find('[data-test="close"]').exists()).toBe(false)
    expect(useToastStore().activeNotifications).toHaveLength(1)
    const actions = wrapper.getComponent(VeyActionMenu).props('actions')
    expect(actions[0]?.disabled).toBe(false)
    expect(actions[1]?.disabled).toBe(true)
    await wrapper.get('[data-ui="operation-progress"]').trigger('click')
    expect(wrapper.find('[data-test="close"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('提供稳定页面标记且受保护磁盘没有变更入口', async () => {
    const wrapper = mount(DiskManagerView, {
      props: { payload: { nodeId: 'local' } },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
      },
    })
    await flushPromises()

    expect(wrapper.attributes('data-page')).toBe('disk-manager')
    expect(wrapper.find('[data-ui="toolbar"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="table"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="toolbar"]').text()).not.toContain('Local')
    expect(wrapper.text()).toContain('/dev/sda')
    expect(wrapper.text()).toContain('磁盘类型')
    expect(wrapper.text()).toContain('未知')
    const menu = wrapper.findComponent(VeyActionMenu)
    expect(menu.props('actions').map((action: { label: string }) => action.label)).toEqual([
      '查看详情',
    ])
    wrapper.unmount()
  })

  it('在磁盘详情中可以独立接管未挂载的 ext4 文件系统', async () => {
    vi.mocked(disksApi.inventory).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: {
        ...inventory,
        disks: [adoptableDiskDetail],
      },
    })
    vi.mocked(disksApi.detail).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: adoptableDiskDetail,
    })
    const wrapper = mount(DiskManagerView, {
      props: { payload: { nodeId: 'local' } },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
        stubs: {
          VeyDrawer: {
            props: ['modelValue', 'title'],
            template:
              '<section v-if="modelValue" data-test="drawer"><h2>{{ title }}</h2><slot /></section>',
          },
          VeyDialog: {
            props: ['visible', 'title'],
            template:
              '<section v-if="visible" data-test="dialog"><h2>{{ title }}</h2><slot /></section>',
          },
        },
      },
    })
    await flushPromises()

    expect(wrapper.find('.table-shell').text()).not.toContain('QEMU HARDDISK')
    const menu = wrapper.findComponent(VeyActionMenu)
    await menu.props('actions')[0].handler()
    await flushPromises()
    expect(wrapper.find('[data-test="drawer"]').text()).toContain('QEMU HARDDISK')
    expect(wrapper.find('[data-test="drawer"]').text()).toContain('序列号')
    expect(wrapper.find('[data-test="drawer"]').text()).toContain('drive-scsi1')

    const partitionMenu = wrapper.find('[data-ui="volume-actions"]').findComponent(VeyActionMenu)
    const adoptAction = partitionMenu
      .props('actions')
      .find((action: { label: string }) => action.label === '登记现有文件系统')
    expect(adoptAction).toBeDefined()
    await adoptAction?.handler()
    await flushPromises()

    const dialog = wrapper.find('[data-test="dialog"]')
    expect(dialog.exists()).toBe(true)
    expect(dialog.text()).toContain('登记现有文件系统')
    expect(dialog.text()).toContain('不格式化、不挂载')
    expect(dialog.text()).toContain('/dev/sdb1')
    expect(dialog.text()).toContain('Local')
    expect(dialog.text()).toContain('10.0 GB')
    wrapper.unmount()
  })

  it('为未挂载数据卷提供独立挂载和移除管理入口', async () => {
    vi.mocked(disksApi.inventory).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: { ...inventory, disks: [disabledManagedDiskDetail] },
    })
    vi.mocked(disksApi.detail).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: disabledManagedDiskDetail,
    })
    const wrapper = mount(DiskManagerView, {
      props: { payload: { nodeId: 'local' } },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
        stubs: {
          VeyDrawer: {
            props: ['modelValue', 'title'],
            template: '<div v-if="modelValue" data-test="drawer"><slot /></div>',
          },
          VeyDialog: {
            props: ['visible', 'title'],
            template: '<div v-if="visible" data-test="dialog"><h2>{{ title }}</h2><slot /></div>',
          },
        },
      },
    })
    await flushPromises()
    await wrapper.findComponent(VeyActionMenu).props('actions')[0].handler()
    await flushPromises()

    const partitionMenu = wrapper.find('[data-ui="volume-actions"]').findComponent(VeyActionMenu)
    const actionTexts = partitionMenu
      .props('actions')
      .map((action: { label: string }) => action.label)
    expect(actionTexts).toEqual(['格式化分区', '挂载数据卷', '解除 Veydeck 管理'])

    await partitionMenu.get('button').trigger('click')
    await flushPromises()
    const dropdown = document.body.querySelector<HTMLElement>('.vl-dropdown[role="menu"]')
    expect(dropdown).not.toBeNull()

    const mountAction = partitionMenu
      .props('actions')
      .find((action: { label: string }) => action.label === '挂载数据卷')
    await mountAction?.handler()
    await flushPromises()
    expect(wrapper.find('[data-test="dialog"]').text()).toContain('选择数据卷名称')
    wrapper.unmount()
  })

  it('允许显式接管挂载在受管目录下的普通 ext4 数据卷', async () => {
    vi.mocked(disksApi.inventory).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: { ...inventory, disks: [mountedExternalDiskDetail] },
    })
    vi.mocked(disksApi.detail).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: mountedExternalDiskDetail,
    })
    const wrapper = mount(DiskManagerView, {
      props: { payload: { nodeId: 'local' } },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
        stubs: {
          VeyDrawer: {
            props: ['modelValue', 'title'],
            template: '<div v-if="modelValue" data-test="drawer"><slot /></div>',
          },
          VeyDialog: {
            props: ['visible', 'title'],
            template: '<div v-if="visible" data-test="dialog"><h2>{{ title }}</h2><slot /></div>',
          },
        },
      },
    })
    await flushPromises()
    await wrapper.findComponent(VeyActionMenu).props('actions')[0].handler()
    await flushPromises()

    const detail = wrapper.find('[data-test="drawer"]').text()
    expect(detail).toContain('挂载路径：/mnt/ggggg')
    expect(detail).toContain('自动挂载配置：/dev/sdb1')
    expect(wrapper.text()).toContain('HDD')
    const partitionMenu = wrapper.find('[data-ui="volume-actions"]').findComponent(VeyActionMenu)
    const adoptAction = partitionMenu
      .props('actions')
      .find((action: { label: string }) => action.label === '纳入自动挂载管理')
    expect(adoptAction).toBeDefined()
    await adoptAction?.handler()
    await flushPromises()
    expect(wrapper.find('[data-test="dialog"]').text()).toContain(
      '保持当前 ext4 数据卷和挂载路径不变',
    )
    wrapper.unmount()
  })

  it('格式化是独立高风险操作且不要求挂载名称', async () => {
    vi.mocked(disksApi.inventory).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: { ...inventory, disks: [adoptableDiskDetail] },
    })
    vi.mocked(disksApi.detail).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: adoptableDiskDetail,
    })
    const wrapper = mount(DiskManagerView, {
      props: { payload: { nodeId: 'local' } },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
        stubs: {
          VeyDrawer: {
            props: ['modelValue', 'title'],
            template: '<div v-if="modelValue" data-test="drawer"><slot /></div>',
          },
          VeyDialog: {
            props: ['visible', 'title'],
            template: '<div v-if="visible" data-test="dialog"><h2>{{ title }}</h2><slot /></div>',
          },
        },
      },
    })
    await flushPromises()
    await wrapper.findComponent(VeyActionMenu).props('actions')[0].handler()
    await flushPromises()

    const partitionMenu = wrapper.find('[data-ui="volume-actions"]').findComponent(VeyActionMenu)
    const formatAction = partitionMenu
      .props('actions')
      .find((action: { label: string }) => action.label === '格式化分区')
    expect(formatAction?.className).toBe('app-btn-delete')
    await formatAction?.handler()
    await flushPromises()

    const dialog = wrapper.find('[data-ui="format-form"]')
    expect(dialog.text()).toContain('完成后保持未挂载状态')
    expect(dialog.find('[name="diskMountName"]').exists()).toBe(false)
    expect(dialog.find('[name="diskFormatConfirmation"]').exists()).toBe(true)
    wrapper.unmount()
  })
})
