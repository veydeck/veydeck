import { createPinia } from 'pinia'
import { nextTick, reactive } from 'vue'
import { createI18n } from 'vue-i18n'
import { flushPromises, shallowMount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import en from '@/locales/en'
import zh from '@/locales/zh'
import DockerAllContainers from '../DockerAllContainers.vue'
import DockerManagerView from '../DockerManagerView.vue'

const state = vi.hoisted(() => ({
  docker: {} as Record<string, unknown>,
  node: { currentNodeId: 'local' },
  window: { updateWindowRuntimeState: vi.fn() },
}))

vi.mock('@/stores/docker', () => ({ useDockerStore: () => state.docker }))
vi.mock('@/stores/node', () => ({ useNodeStore: () => state.node }))
vi.mock('@/stores/window-manager', () => ({ useWindowManagerStore: () => state.window }))

function setupStore() {
  state.docker = reactive({
    dockerAvailable: true,
    dockerStatusCode: 'available',
    isLoading: false,
    containers: [],
    containerResourceStats: {},
    isContainerCreateActive: false,
    isContainerDetailActive: false,
    containerStep: 'selectImage',
    selectedImageId: null,
    selectedImageLabel: '',
    containerForm: {},
    initialLoad: vi.fn().mockResolvedValue(undefined),
    refreshOverviewDataIfNeeded: vi.fn().mockResolvedValue('fresh'),
    fetchOverviewHistoryAll: vi.fn().mockResolvedValue(undefined),
    fetchContainers: vi.fn().mockResolvedValue(undefined),
    fetchDockerAvailability: vi.fn().mockResolvedValue(undefined),
    fetchContainerResourceStats: vi.fn().mockResolvedValue(undefined),
    startContainerCreateFlow: vi.fn().mockResolvedValue(undefined),
    handleContainerAction: vi.fn(),
    cancelContainerCreate: vi.fn(),
    submitContainerConfig: vi.fn(),
    startOverviewPolling: vi.fn(),
    stopOverviewPolling: vi.fn(),
    startHistoryPolling: vi.fn(),
    stopHistoryPolling: vi.fn(),
    startContainerStatsPolling: vi.fn(),
    stopContainerStatsPolling: vi.fn(),
    stopAllPolling: vi.fn(),
  })
}

describe('DockerManagerView', () => {
  beforeEach(() => {
    setupStore()
    state.window.updateWindowRuntimeState.mockReset()
  })

  it('服务恢复后重新启动概览与趋势轮询，旧窗口不再启动轮询', async () => {
    state.docker.dockerAvailable = false
    const wrapper = shallowMount(DockerManagerView, {
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
      },
    })
    await flushPromises()
    expect(state.docker.startOverviewPolling).not.toHaveBeenCalled()
    vi.mocked(state.docker.initialLoad as () => Promise<void>).mockImplementationOnce(async () => {
      state.docker.dockerAvailable = true
    })
    wrapper.getComponent({ name: 'DockerInstallConsole' }).vm.$emit('recheck')
    await flushPromises()
    expect(state.docker.startOverviewPolling).toHaveBeenCalledOnce()
    expect(state.docker.startHistoryPolling).toHaveBeenCalledOnce()
    wrapper.unmount()
    expect(state.docker.stopAllPolling).toHaveBeenCalledTimes(3)
  })

  it('在网络下方展示关于入口并继续传播容器实时日志活跃状态', async () => {
    const wrapper = shallowMount(DockerManagerView, {
      props: { windowId: 'docker-window' },
      global: {
        renderStubDefaultSlot: true,
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
      },
    })
    await flushPromises()

    const menuLabels = wrapper.findAll('.nav-item-label').map((item) => item.text())
    expect(menuLabels).toEqual(['概览', '项目', '容器', '镜像', '卷', '网络', '关于'])

    expect(wrapper.get('[data-ui="docker-nav-about"]').find('.nav-item-icon').exists()).toBe(false)
    expect(wrapper.findAll('.nav-item-icon')).toHaveLength(6)
    await wrapper.findAll('.nav-item')[2]?.trigger('click')
    await nextTick()
    wrapper.findComponent(DockerAllContainers).vm.$emit('logsActiveChange', true)
    await nextTick()

    expect(state.window.updateWindowRuntimeState).toHaveBeenLastCalledWith(
      'docker-window',
      expect.objectContaining({ activeSession: true, blockLevel: 'active' }),
    )
  })
})
