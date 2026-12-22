import { useToastStore } from '@/stores/toast'
import { createPinia } from 'pinia'
import { nextTick, reactive } from 'vue'
import { createI18n } from 'vue-i18n'
import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { DockerContainerSummary } from '@/api/interface/docker'
import { VeyActionMenu, VeyCheckbox } from '@/components/ui'
import en from '@/locales/en'
import zh from '@/locales/zh'
import DockerContainerList from '../DockerContainerList.vue'

const state = vi.hoisted(() => ({
  docker: {} as Record<string, unknown>,
}))

vi.mock('@/stores/docker', () => ({ useDockerStore: () => state.docker }))

const capabilities = (state: 'running' | 'exited') => ({
  canStart: state === 'exited',
  canStop: state === 'running',
  canRestart: true,
  canPause: state === 'running',
  canUnpause: false,
  canKill: state === 'running',
  canRemove: state === 'exited',
  canExec: state === 'running',
})

const container = (
  id: string,
  kind: DockerContainerSummary['management']['kind'],
  state: 'running' | 'exited',
): DockerContainerSummary => ({
  id,
  name: `${kind}-${state}`,
  imageRef: 'nginx:latest',
  imageId: 'sha256:image',
  command: 'nginx',
  createdAt: 1,
  state,
  statusText: state,
  ports: [],
  management: { kind, ownerName: `${kind}-owner` },
  capabilities: capabilities(state),
})

const mountView = () =>
  mount(DockerContainerList, {
    global: {
      plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
    },
  })

describe('DockerContainerList 托管容器操作', () => {
  beforeEach(() => {
    state.docker = reactive({
      containers: [
        container('compose-running', 'compose', 'running'),
        container('suite-exited', 'suite', 'exited'),
      ],
      containerResourceStats: {},
      containerListLoading: false,
      containerListError: '',
      containerStatsError: '',
      containerActionLoadingIds: [],
      fetchContainers: vi.fn(),
      fetchContainerResourceStats: vi.fn(),
      startContainerCreateFlow: vi.fn(),
      handleContainerAction: vi.fn().mockResolvedValue(true),
    })
  })

  it('刷新失败保留原行，轮询恢复后才再次提示，手动操作每次都提示', async () => {
    state.docker.containerListLoadedAt = 1
    const wrapper = mountView()
    const toast = useToastStore()
    const row = wrapper.get('.name-link').element
    for (const message of ['采样失败 1', '采样失败 2', '', '采样失败 3']) {
      state.docker.containerStatsError = message
      await wrapper.vm.$nextTick()
    }
    for (let i = 0; i < 2; i++) {
      state.docker.containerListError = ''
      await wrapper.vm.$nextTick()
      state.docker.containerListError = '读取失败'
      await wrapper.vm.$nextTick()
    }
    expect(wrapper.get('.name-link').element).toBe(row)
    expect(wrapper.text()).not.toContain('读取失败')
    expect(toast.activeNotifications.map((item) => item.message)).toEqual([
      '采样失败 1',
      '采样失败 3',
      '读取失败',
      '读取失败',
    ])
    wrapper.unmount()
    state.docker.containerListError = '迟到的请求'
    await wrapper.vm.$nextTick()
    expect(toast.activeNotifications).toHaveLength(4)
  })

  it('首次读取失败提供重试，详细错误仅通过 Toast 告知', async () => {
    state.docker.containers = []
    const wrapper = mountView()
    state.docker.containerListError = '详细原因'
    await wrapper.vm.$nextTick()
    expect(wrapper.text()).not.toContain('详细原因')
    expect(useToastStore().activeNotifications[0]?.message).toBe('详细原因')
    const fetch = vi.mocked(state.docker.fetchContainers as () => void)
    fetch.mockClear()
    await wrapper.get('[data-ui="docker-retry"]').trigger('click')
    expect(fetch).toHaveBeenCalledOnce()
    wrapper.unmount()
  })

  it('慢刷新保留原表格及单个刷新图标，已加载的空列表也不重复占位', async () => {
    vi.useFakeTimers()
    const wrapper = mountView()
    try {
      const row = wrapper.get('.name-link').element
      state.docker.containerListLoadedAt = Date.now()
      state.docker.containerListLoading = true
      await vi.advanceTimersByTimeAsync(500)
      const button = wrapper.get('[data-ui=refresh-containers]')
      expect(button.attributes('aria-label')).toBe('刷新')
      expect(button.attributes('aria-busy')).toBe('true')
      expect(button.findAll('svg')).toHaveLength(1)
      expect(button.text()).toBe('')
      expect(wrapper.get('.name-link').element).toBe(row)
      state.docker.containers = []
      await vi.advanceTimersByTimeAsync(500)
      expect(wrapper.find('[data-ui=docker-initial-loading]').exists()).toBe(false)
      expect(wrapper.text()).toContain(zh.app.docker.containers.noContainers)
    } finally {
      wrapper.unmount()
      vi.useRealTimers()
    }
  })

  it('允许选择 Compose 和套件容器并按实时状态提供操作', async () => {
    const wrapper = mountView()
    const checkboxes = wrapper.findAllComponents(VeyCheckbox)
    expect(checkboxes).toHaveLength(3)
    expect(checkboxes.slice(1).every((checkbox) => !checkbox.props('disabled'))).toBe(true)

    const menus = wrapper.findAllComponents(VeyActionMenu)
    expect(menus).toHaveLength(2)
    const composeActions = menus[0]!.props('actions') as Array<{
      label: string
      disabled: boolean
      handler: () => Promise<void>
    }>
    expect(composeActions.map((action) => action.label)).toEqual([
      '启动容器',
      '停止容器',
      '重启容器',
      '暂停容器',
      '恢复容器',
      '强制停止',
      '删除容器',
    ])
    expect(composeActions.find((action) => action.label === '停止容器')?.disabled).toBe(false)
    expect(composeActions.find((action) => action.label === '删除容器')?.disabled).toBe(true)

    const suiteActions = menus[1]!.props('actions') as Array<{
      label: string
      disabled: boolean
    }>
    expect(suiteActions.find((action) => action.label === '启动容器')?.disabled).toBe(false)
    expect(suiteActions.find((action) => action.label === '删除容器')?.disabled).toBe(false)
    expect(suiteActions.find((action) => action.label === '停止容器')?.disabled).toBe(true)

    await composeActions.find((action) => action.label === '停止容器')?.handler()
    expect(state.docker.handleContainerAction).toHaveBeenCalledWith(
      'compose-running',
      'compose-running',
      'stop',
    )
    wrapper.unmount()
  })

  it('全选会包含所有归属的容器并显示批量操作', async () => {
    const wrapper = mountView()
    wrapper.findComponent(VeyCheckbox).vm.$emit('update:modelValue', true)
    await nextTick()

    expect(wrapper.text()).toContain('已选择 2 个')
    const batchMenu = wrapper.findAllComponents(VeyActionMenu)[0]!
    const batchActions = batchMenu.props('actions') as Array<{ label: string; disabled: boolean }>
    expect(batchActions.find((action) => action.label === '批量停止')?.disabled).toBe(false)
    expect(batchActions.find((action) => action.label === '批量删除')?.disabled).toBe(false)
    wrapper.unmount()
  })
})
