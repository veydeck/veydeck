/** 套件诊断和数据路径必须跟随实际实例和节点。 */
import { createPinia } from 'pinia'
import { mount, flushPromises } from '@vue/test-utils'
import { createI18n } from 'vue-i18n'
import { describe, expect, it, vi } from 'vitest'
import type { SuiteHealth, SuiteInstanceSummary } from '@/api/interface/suites'
import zh from '@/locales/zh'
import { suiteRuntimeStatus } from '../suiteHealth'
import SuiteStoragePanel from '../SuiteStoragePanel.vue'
import SuiteDiagnostics from '../SuiteDiagnostics.vue'
import { suiteDocker } from './suiteDocker'

const mocks = vi.hoisted(() => ({
  open: vi.fn(),
  storage: vi.fn(),
  backup: vi.fn(),
  restore: vi.fn(),
  list: vi.fn(),
}))
vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({ openWindowWithPayload: mocks.open }),
}))
vi.mock('@/api/modules/docker', () => ({
  dockerApi: {
    forNode: (id: string) => ({
      suiteBackups: mocks.list,
      backupSuite: mocks.backup,
      restoreSuite: mocks.restore,
      suiteStorage: (measure: boolean) => mocks.storage(id, measure),
    }),
  },
}))
const instance: SuiteInstanceSummary = {
  instanceId: 'demo',
  packageId: 'pkg',
  suiteId: 'suite',
  version: '1.0.0',
  nodeId: 'node-2',
  composeProjectName: 'project',
  status: 'enabled',
  createdAt: '',
  updatedAt: '',
}
const snapshot: SuiteHealth = {
  instanceId: 'demo',
  project: 'project',
  expected: ['web'],
  containers: [
    { id: 'container-1', name: 'demo-web', service: 'web', state: 'running', health: 'healthy' },
  ],
}
const global = {
  plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
}

describe('套件运行诊断', () => {
  it('识别未检测、缺失服务、探针异常、无探针和停用状态', () => {
    expect(suiteRuntimeStatus(instance)).toBe('unobserved')
    expect(suiteRuntimeStatus(instance, { ...snapshot, instanceId: 'previous' })).toBe('unobserved')
    expect(suiteRuntimeStatus(instance, snapshot)).toBe('healthy')
    expect(suiteRuntimeStatus(instance, { ...snapshot, expected: ['web', 'worker'] })).toBe(
      'abnormal',
    )
    for (const [health, status] of [
      ['unhealthy', 'abnormal'],
      ['starting', 'enabled'],
      [null, 'active'],
    ] as const) {
      expect(
        suiteRuntimeStatus(instance, {
          ...snapshot,
          containers: [{ ...snapshot.containers[0]!, health }],
        }),
      ).toBe(status)
    }
    for (const [state, expected] of [
      ['restarting', 'restarting'],
      ['exited', 'abnormal'],
    ] as const) {
      expect(
        suiteRuntimeStatus(instance, {
          ...snapshot,
          containers: [{ ...snapshot.containers[0]!, state, health: 'unhealthy' }],
        }),
      ).toBe(expected)
    }
    expect(suiteRuntimeStatus({ ...instance, status: 'disabled' }, snapshot)).toBe('abnormal')
    expect(
      suiteRuntimeStatus({ ...instance, status: 'disabled' }, { ...snapshot, containers: [] }),
    ).toBe('stopped')
  })
  it('手动刷新有进度和结果，读取失败保留日志，确认容器消失后关闭', async () => {
    const wrapper = mount(SuiteDiagnostics, {
      props: { instance, snapshot, suiteName: '测试套件', offline: false },
      global: { ...global, stubs: { DockerContainerLogsPanel: true } },
    })
    await wrapper.get('[data-ui=suite-show-logs]').trigger('click')
    await wrapper.get('[data-ui=suite-refresh-health]').trigger('click')
    expect(wrapper.emitted('refresh')).toHaveLength(1)
    await wrapper.setProps({ updatedAt: new Date(2026, 0, 1, 9, 12, 0).getTime() })
    await wrapper.setProps({ loading: true })
    expect(wrapper.text()).toContain('更新于 09:12:00')
    const refresh = wrapper.get('[data-ui=suite-refresh-health]')
    expect(refresh.attributes('aria-busy')).toBe('true')
    expect(refresh.attributes('disabled')).toBeDefined()
    expect(refresh.text()).toBe('')
    expect(refresh.findAll('svg')).toHaveLength(1)
    await wrapper.setProps({ loading: false, updatedAt: new Date(2026, 0, 1, 9, 12, 13).getTime() })
    expect(wrapper.text()).toContain('更新于 09:12:13')
    await wrapper.setProps({ snapshot: undefined, error: '节点连接超时' })
    expect(wrapper.get('[role=alert]').text()).not.toContain('节点连接超时')
    expect(wrapper.text()).not.toContain('更新于')
    expect(wrapper.find('[data-ui=suite-logs]').exists()).toBe(true)
    await wrapper.setProps({ error: '', snapshot: { ...snapshot, containers: [] } })
    expect(wrapper.find('[data-ui=suite-logs]').exists()).toBe(false)
    wrapper.unmount()
  })
  it('只在当前节点显示对应实例，跳转时携带项目名', async () => {
    const wrapper = mount(SuiteDiagnostics, {
      props: { instance, snapshot, suiteName: '测试套件', offline: false },
      global,
    })
    expect(wrapper.text()).not.toMatch(/健康|运行中|demo-web|project/)
    expect(wrapper.findAll('header button')).toHaveLength(3)
    await wrapper.setProps({
      snapshot: { ...snapshot, containers: [{ ...snapshot.containers[0]!, health: 'unhealthy' }] },
    })
    expect(wrapper.get('[role=alert]').text()).toContain('健康检查未通过')
    await wrapper.setProps({ snapshot: { ...snapshot, expected: ['web', 'worker'] } })
    expect(wrapper.get('[role=alert]').text()).toContain('后台任务')
    await wrapper.setProps({
      snapshot: {
        ...snapshot,
        expected: ['web', 'worker'],
        containers: [
          ...snapshot.containers,
          { ...snapshot.containers[0]!, id: 'c2', service: 'worker' },
        ],
      },
    })
    expect(wrapper.findAll('[data-ui=suite-show-logs]')).toHaveLength(2)
    expect(wrapper.text()).toContain('Web 服务')
    expect(wrapper.text()).toContain('后台任务')
    await wrapper.get('[data-ui=suite-open-project]').trigger('click')
    expect(mocks.open).toHaveBeenCalledWith('docker-manager', {
      nodeId: 'node-2',
      composeProject: 'project',
    })
    await wrapper.setProps({ offline: true })
    expect(wrapper.find('[data-ui=suite-container]').exists()).toBe(false)
    wrapper.unmount()
  })
  it('Docker 停止时仍可查看和统计业务目录，禁止备份，恢复后重读卷', async () => {
    const directory = {
      project: 'project',
      volume: null,
      path: '/data/suite',
      retained: false,
      bytes: null,
    }
    const volume = { ...directory, volume: 'data', path: '/data/volume' }
    mocks.storage
      .mockResolvedValueOnce({
        success: true,
        data: { items: [directory], partial: false, dockerStatus: 'notRunning' },
      })
      .mockResolvedValueOnce({
        success: true,
        data: {
          items: [{ ...directory, bytes: 1024 }],
          partial: false,
          dockerStatus: 'notRunning',
        },
      })
      .mockResolvedValueOnce({
        success: true,
        data: { items: [directory, volume], partial: false, dockerStatus: 'available' },
      })
    mocks.list.mockResolvedValueOnce({ success: true, data: [] })
    const docker = suiteDocker('notRunning')
    const wrapper = mount(SuiteStoragePanel, {
      props: {
        docker,
        nodeId: 'node-2',
        nodeName: 'N2',
        project: 'project',
        instance: { ...instance, status: 'disabled' },
        offline: false,
      },
      global,
    })
    await flushPromises()
    expect(wrapper.text()).not.toContain('卷信息不完整')
    expect(wrapper.get('[data-ui=suite-storage-item]').text()).toContain('/data/suite')
    await wrapper.get('[data-ui=suite-measure]').trigger('click')
    await flushPromises()
    expect(mocks.storage).toHaveBeenLastCalledWith('node-2', true)
    expect(wrapper.text()).toContain('1.0 KB')
    expect(wrapper.get('[data-ui=suite-backup]').attributes('disabled')).toBeDefined()
    await wrapper.get('[data-ui=suite-browse]').trigger('click')
    expect(mocks.open).toHaveBeenCalledWith(
      'file-manager',
      { nodeId: 'node-2', path: '/data/suite' },
      expect.anything(),
    )
    await wrapper.get('[data-ui=suite-start-docker]').trigger('click')
    expect(docker.start).toHaveBeenCalledOnce()
    await wrapper.setProps({ docker: suiteDocker() })
    await flushPromises()
    expect(wrapper.find('[data-ui=suite-docker-notice]').exists()).toBe(false)
    expect(wrapper.findAll('[data-ui=suite-storage-item]')).toHaveLength(2)
    expect(wrapper.get('[data-ui=suite-measure]').attributes('disabled')).toBeUndefined()
    expect(wrapper.get('[data-ui=suite-backup]').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })
  it('区分 Docker 未安装与运行中卷清单不完整，不显示误导性的空数据', async () => {
    const docker = suiteDocker('notInstalled')
    mocks.storage
      .mockResolvedValueOnce({
        success: true,
        data: { items: [], partial: false, dockerStatus: 'notInstalled' },
      })
      .mockResolvedValueOnce({
        success: true,
        data: { items: [], partial: true, dockerStatus: 'available' },
      })
    const wrapper = mount(SuiteStoragePanel, {
      props: { docker, nodeId: 'node-2', nodeName: 'N2', offline: false },
      global,
    })
    await flushPromises()
    expect(wrapper.find('[role=alert]').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('未找到匹配')
    expect(wrapper.get('[data-ui=suite-measure]').attributes('disabled')).toBeDefined()
    await wrapper.get('[data-ui=suite-open-docker]').trigger('click')
    expect(docker.openDocker).toHaveBeenCalledOnce()
    await wrapper.setProps({ docker: suiteDocker() })
    await flushPromises()
    expect(wrapper.get('[role=alert]').text()).toContain('卷信息不完整')
    expect(wrapper.find('[data-ui=suite-docker-notice]').exists()).toBe(false)
    wrapper.unmount()
  })
  it('统计和刷新原位更新，失败保留上次容量，切换节点丢弃迟到结果', async () => {
    const result = (path: string, bytes: number | null) => ({
      success: true,
      data: {
        dockerStatus: 'available',
        partial: false,
        items: [{ project: 'demo', path, volume: 'data', retained: true, bytes }],
      },
    })
    let finish!: (value: ReturnType<typeof result>) => void
    const defer = () =>
      mocks.storage.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = resolve
          }),
      )
    mocks.storage.mockResolvedValueOnce(result('/a', null))
    const wrapper = mount(SuiteStoragePanel, {
      props: { docker: suiteDocker(), nodeId: 'one', nodeName: 'one', offline: false },
      global,
    })
    await flushPromises()
    const card = wrapper.get('[data-ui=suite-storage-item]').element
    for (const action of ['suite-measure', 'suite-storage-refresh']) {
      defer()
      const button = wrapper.get('[data-ui=' + action + ']')
      await button.trigger('click')
      expect(button.attributes('aria-busy')).toBe('true')
      expect(button.findAll('svg')).toHaveLength(action === 'suite-measure' ? 0 : 1)
      expect(wrapper.get('[data-ui=suite-browse]').find('svg').exists()).toBe(false)
      expect(wrapper.text()).not.toContain('正在读取节点数据')
      expect(wrapper.get('[data-ui=suite-storage-item]').element).toBe(card)
      finish(result('/a', action === 'suite-measure' ? 1024 : null))
      await flushPromises()
      expect(wrapper.get('[data-ui=suite-storage-item]').element).toBe(card)
      expect(wrapper.text()).toContain('1.0 KB')
    }
    mocks.storage.mockRejectedValueOnce(new Error('offline'))
    await wrapper.get('[data-ui=suite-storage-refresh]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('1.0 KB')
    defer()
    await wrapper.get('[data-ui=suite-measure]').trigger('click')
    mocks.storage.mockResolvedValueOnce(result('/b', null))
    await wrapper.setProps({ nodeId: 'two' })
    finish(result('/a', 2048))
    await flushPromises()
    expect(wrapper.text()).toContain('/b')
    expect(wrapper.text()).not.toContain('/a')
    expect(wrapper.text()).not.toContain('KB')
    wrapper.unmount()
  })
  it('只在请求时统计占用，保留数据可独立筛选，切换离线节点后清空旧路径', async () => {
    mocks.storage.mockImplementation((_id: string, measure: boolean) => ({
      success: true,
      data: {
        items: [
          { project: 'demo', path: '/data/a', volume: 'data', retained: false, bytes: null },
          {
            project: 'old',
            path: '/data/b',
            volume: null,
            retained: true,
            bytes: measure ? 1024 : null,
          },
        ],
        dockerStatus: 'available',
        partial: false,
      },
    }))
    const wrapper = mount(SuiteStoragePanel, {
      props: {
        docker: suiteDocker(),
        nodeId: 'node-2',
        nodeName: 'N2',
        names: new Map([['demo', '主机扫描']]),
        offline: false,
      },
      global,
    })
    await flushPromises()
    expect(wrapper.text()).toContain('主机扫描 · 数据卷')
    expect(mocks.storage).toHaveBeenCalledWith('node-2', false)
    await wrapper.get('[data-ui=suite-measure]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('1.0 KB')
    expect(wrapper.text()).toContain('容量未知')
    await wrapper.get('[data-ui=suite-retained]').trigger('click')
    expect(wrapper.text()).toContain('old · 业务目录')
    const copy = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue(undefined)
    await wrapper.get('[data-ui=suite-copy-path]').trigger('click')
    expect(copy).toHaveBeenCalledWith('/data/b')
    copy.mockRestore()
    expect(wrapper.findAll('[data-ui=suite-storage-item]')).toHaveLength(1)
    await wrapper.get('[data-ui=suite-browse]').trigger('click')
    expect(mocks.open).toHaveBeenCalledWith(
      'file-manager',
      { nodeId: 'node-2', path: '/data/b' },
      expect.anything(),
    )
    await wrapper.setProps({ nodeId: 'local', offline: true })
    expect(wrapper.text()).not.toContain('/data/b')
    wrapper.unmount()
  })
  it('停用后才能备份，恢复需再次确认且不能跨版本', async () => {
    const resource = {
      instanceId: instance.instanceId,
      project: 'project',
      version: instance.version,
      volume: 'data',
    }
    mocks.storage.mockResolvedValue({
      success: true,
      data: {
        items: [
          { project: 'project', volume: 'data', path: '/data/x', retained: false, bytes: null },
        ],
        dockerStatus: 'available',
        partial: false,
      },
    })
    mocks.list.mockResolvedValue({
      success: true,
      data: [{ resource, id: 'snap', createdAt: 1000, bytes: 1024 }],
    })
    mocks.backup.mockResolvedValue({ success: true })
    mocks.restore.mockResolvedValue({ success: true })
    const wrapper = mount(SuiteStoragePanel, {
      props: {
        docker: suiteDocker(),
        nodeId: 'node-2',
        nodeName: 'N2',
        project: 'project',
        instance,
        offline: false,
      },
      global,
    })
    await flushPromises()
    const click = async (name: string) => {
      await wrapper.get('[data-ui=suite-' + name + ']').trigger('click')
      await flushPromises()
    }
    await click('backup')
    expect(mocks.backup).not.toHaveBeenCalled()
    const disabled = { ...instance, status: 'disabled' as const }
    await wrapper.setProps({ instance: disabled })
    await flushPromises()
    await click('backup')
    expect(mocks.backup).toHaveBeenCalledWith(resource)
    await click('restore')
    expect(mocks.restore).not.toHaveBeenCalled()
    await click('restore')
    expect(mocks.restore).toHaveBeenCalledWith(resource, 'snap')
    await wrapper.setProps({ instance: { ...disabled, version: '2.0.0' } })
    await flushPromises()
    expect(wrapper.get('[data-ui=suite-restore]').attributes('disabled')).toBeDefined()
    wrapper.unmount()
  })
})
