import { createI18n } from 'vue-i18n'
import { createPinia } from 'pinia'
import { flushPromises, shallowMount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import SuiteWebAppView from '@/apps/views/SuiteWebAppView.vue'
import { useTaskCenterStore } from '@/stores/task-center'
import { fsApi } from '@/api/modules/fs'
import { useThemeStore } from '@/stores/theme'

const sdk = vi.hoisted(() => {
  const bridge = {
    postMessage: vi.fn(),
    sendTheme: vi.fn(),
    sendLocale: vi.fn(),
    destroy: vi.fn(),
  }
  return {
    bridge,
    createSuiteHostBridge: vi.fn(() => bridge),
  }
})

vi.mock('@veydeck/suite-sdk', () => ({
  createSuiteHostBridge: sdk.createSuiteHostBridge,
  SUITE_MESSAGE_TYPES: {
    suiteWindowFocus: 'suite:window:focus',
    suiteNotificationShow: 'suite:notification:show',
    suiteNavigationOpen: 'suite:navigation:open',
  },
}))

const windowActions = vi.hoisted(() => ({ openWindowWithPayload: vi.fn() }))

vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => ({
    openWindows: [],
    maxZIndex: 1,
    focusWindow: vi.fn(),
    openWindowWithPayload: windowActions.openWindowWithPayload,
  }),
}))

vi.mock('@/stores/toast', () => ({
  useToastStore: () => ({ showToast: vi.fn() }),
}))

describe('SuiteWebAppView material sync', () => {
  beforeEach(() => {
    sdk.bridge.postMessage.mockClear()
    localStorage.clear()
    sdk.bridge.sendTheme.mockClear()
    sdk.bridge.sendLocale.mockClear()
    sdk.bridge.destroy.mockClear()
    sdk.createSuiteHostBridge.mockClear()
  })

  it('查询与导入绑定宿主的节点和实例，忽略伪造的来源以及未声明的成品', async () => {
    const pinia = createPinia()
    const wrapper = shallowMount(SuiteWebAppView, {
      props: {
        payload: { url: '/suite/', nodeId: 'a', suiteInstanceId: 'sim', appEntryId: 'main' },
      },
      global: {
        plugins: [pinia, createI18n({ legacy: false, locale: 'zh', messages: { zh: {} } })],
      },
    })
    await flushPromises()
    const id = crypto.randomUUID()
    const lookup = vi
      .fn()
      .mockResolvedValue({ success: true, data: { status: 'ready', artifacts: [id] } })
    const scope = vi
      .spyOn(fsApi, 'forNode')
      .mockReturnValue({ ...fsApi.forNode('a'), lookupCaptures: lookup })
    const send = vi.spyOn(useTaskCenterStore(pinia), 'sendCapture').mockResolvedValue(undefined)
    const options = sdk.createSuiteHostBridge.mock.calls[0]?.[0]
    const event = { origin: location.origin }
    const query = {
      type: 'suite:captures:lookup',
      payload: { nodeId: 'b', sourceInstanceId: 'forged', artifacts: [id, id] },
    }
    options.onMessage(query, event)
    options.onReady({ capabilities: ['file'] })
    options.onMessage(query, { origin: 'https://wrong.invalid' })
    expect(lookup).not.toHaveBeenCalled()
    options.onMessage(query, event)
    await flushPromises()
    expect(scope).toHaveBeenCalledWith('a')
    expect(lookup).toHaveBeenCalledExactlyOnceWith('sim', [id])
    expect(sdk.bridge.postMessage).toHaveBeenCalledWith('host:captures:state', {
      status: 'ready',
      artifacts: [id],
    })
    options.onMessage({ type: 'suite:captures:open', payload: { artifactId: 'unknown' } }, event)
    const open = { type: 'suite:captures:open', payload: { artifactId: id, nodeId: 'b' } }
    options.onMessage(open, event)
    options.onMessage(open, event)
    await flushPromises()
    expect(send).toHaveBeenCalledExactlyOnceWith('a', 'sim', id)
    wrapper.unmount()
    scope.mockRestore()
    send.mockRestore()
  })
  it('流量解析就绪后复用同一 iframe，重复请求同一文件也能重新定位', async () => {
    const payload = { url: '/suite/', nodeId: 'a', suiteInstanceId: 'packet', appEntryId: 'main' }
    const wrapper = shallowMount(SuiteWebAppView, {
      props: { payload },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh: {} } })],
      },
    })
    await flushPromises()
    const first = wrapper.find('iframe').element
    const options = sdk.createSuiteHostBridge.mock.calls[0]?.[0]
    options.onReady({ capabilities: ['file'] })
    await wrapper.setProps({ payload: { ...payload, selectionId: '1', pcapId: 'file' } })
    options.onMessage({ type: 'suite:packet:ready' }, { origin: 'https://wrong.invalid' })
    expect(sdk.bridge.postMessage).not.toHaveBeenCalled()
    options.onMessage({ type: 'suite:packet:ready' }, { origin: location.origin })
    expect(sdk.bridge.postMessage).toHaveBeenCalledWith('host:packet:select', { pcapId: 'file' })
    await wrapper.setProps({ payload: { ...payload, selectionId: '2', pcapId: 'file' } })
    expect(sdk.bridge.postMessage).toHaveBeenCalledTimes(2)
    expect(wrapper.find('iframe').element).toBe(first)
    wrapper.unmount()
  })
  it('文件导航固定使用套件所在节点', async () => {
    shallowMount(SuiteWebAppView, {
      props: { payload: { url: 'https://suite.example.test/', nodeId: 'suite-node' } },
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh: {} } })],
      },
    })
    await flushPromises()
    const options = sdk.createSuiteHostBridge.mock.calls[0]?.[0]
    options?.onReady({ capabilities: ['navigation'] })
    options?.onMessage({
      type: 'suite:navigation:open',
      payload: {
        target: 'app',
        value: 'file-manager',
        payload: {
          path: '/opt/veydeck/data/www/websites/sites/example.com/index',
          nodeId: 'other-node',
        },
      },
    })
    expect(windowActions.openWindowWithPayload).toHaveBeenCalledWith('file-manager', {
      path: '/opt/veydeck/data/www/websites/sites/example.com/index',
      nodeId: 'suite-node',
    })
  })

  it('切换主题时通知原有套件窗口', async () => {
    const pinia = createPinia()
    shallowMount(SuiteWebAppView, {
      props: {
        windowId: 'suite-window',
        payload: { url: 'https://suite.example.test/' },
      },
      global: {
        plugins: [pinia, createI18n({ legacy: false, locale: 'zh', messages: { zh: {} } })],
      },
    })
    await flushPromises()

    const options = sdk.createSuiteHostBridge.mock.calls[0]?.[0]
    expect(options?.theme()).toEqual({
      theme: 'light',
      resolvedTheme: 'light',
    })
    const initialCalls = sdk.bridge.sendTheme.mock.calls.length

    useThemeStore(pinia).setTheme('dark')
    await flushPromises()
    expect(options?.theme()).toEqual({ theme: 'dark', resolvedTheme: 'dark' })
    expect(sdk.createSuiteHostBridge).toHaveBeenCalledTimes(1)
    expect(sdk.bridge.sendTheme.mock.calls.length).toBeGreaterThan(initialCalls)
  })
})
