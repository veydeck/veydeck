/** 验证桌面窗口的控制按钮与标题栏手势互不干扰。 */
import { markRaw } from 'vue'
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createI18n } from 'vue-i18n'
import zh from '@/locales/zh'
import type { WindowInstance } from '@/stores/window-manager'
import ApplicationWindow from '../ApplicationWindow.vue'

const store = vi.hoisted(() => ({
  maxZIndex: 1,
  activeWindowOperation: null,
  focusWindow: vi.fn(),
  beginWindowOperation: vi.fn(),
  finishWindowOperation: vi.fn(),
  minimizeWindow: vi.fn(),
  toggleMaximize: vi.fn(),
  checkBeforeCloseWindow: vi.fn(() => ({ allowed: true, blockers: [] as { reason: string }[] })),
  closeWindow: vi.fn(),
}))
const toast = vi.hoisted(() => ({ error: vi.fn() }))
vi.mock('@/stores/window-manager', () => ({ useWindowManagerStore: () => store }))
vi.mock('@/stores/toast', () => ({ useToastStore: () => toast }))

enableAutoUnmount(afterEach)

/** 用空内容挂载真实窗口，隔离应用自身的事件处理。 */
function mountWindow() {
  const windowData: WindowInstance = {
    id: 'settings-1',
    appId: 'settings',
    component: markRaw({ template: '<div />' }),
    title: '设置',
    icon: '/images/apps/settings.png',
    contextMenuPolicy: 'shell',
    positionX: 0,
    positionY: 0,
    width: 600,
    height: 400,
    minWidth: 300,
    minHeight: 200,
    isMinimized: false,
    isMaximized: false,
    zIndex: 1,
    nodeContext: { nodeScope: 'global', nodeSwitchPolicy: 'allow' },
  }
  return mount(ApplicationWindow, {
    props: { windowData },
    global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
  })
}

describe('ApplicationWindow', () => {
  it('按最小化、最大化、关闭排序，最大化后切换为还原操作', async () => {
    const wrapper = mountWindow()
    const buttons = wrapper.findAll('[data-ui="window-controls"] button')
    expect(buttons.map((button) => button.attributes('aria-label'))).toEqual([
      '最小化',
      '最大化',
      '关闭',
    ])
    const maximize = wrapper.get('[data-ui="window-maximize"]')
    await maximize.trigger('click')
    expect(store.toggleMaximize).toHaveBeenCalledWith('settings-1')
    await wrapper.setProps({ windowData: { ...wrapper.props('windowData'), isMaximized: true } })
    expect(maximize.attributes('title')).toBe('还原')
    expect(maximize.attributes('aria-label')).toBe('还原')
    await maximize.trigger('click')
    expect(store.toggleMaximize).toHaveBeenCalledTimes(2)
  })

  it('操作按钮只聚焦窗口，不触发标题栏拖动或双击最大化', async () => {
    const wrapper = mountWindow()
    const minimize = wrapper.get('[data-ui="window-minimize"]')
    await minimize.trigger('mousedown', { button: 0 })
    await minimize.trigger('click')
    await minimize.trigger('dblclick')
    expect(store.focusWindow).toHaveBeenCalledTimes(1)
    expect(store.minimizeWindow).toHaveBeenCalledWith('settings-1')
    expect(store.beginWindowOperation).not.toHaveBeenCalled()
    expect(store.toggleMaximize).not.toHaveBeenCalled()
  })

  it('保留标题拖动和双击最大化', async () => {
    const title = mountWindow().get('[data-slot="window-title"]')
    await title.trigger('mousedown', { button: 0 })
    document.dispatchEvent(new MouseEvent('mouseup'))
    expect(store.beginWindowOperation).toHaveBeenCalledWith('settings-1', 'drag')
    expect(store.finishWindowOperation).toHaveBeenCalledWith('settings-1')
    expect(store.focusWindow).toHaveBeenCalledTimes(1)
    await title.trigger('dblclick')
    expect(store.toggleMaximize).toHaveBeenCalledWith('settings-1')
  })

  it('关闭前仍检查应用是否允许退出', async () => {
    const close = mountWindow().get('[data-ui="window-close"]')
    store.checkBeforeCloseWindow.mockReturnValueOnce({
      allowed: false,
      blockers: [{ reason: '正在保存' }],
    })
    await close.trigger('click')
    expect(toast.error).toHaveBeenCalledWith('正在保存')
    expect(store.closeWindow).not.toHaveBeenCalled()
    await close.trigger('click')
    expect(store.closeWindow).toHaveBeenCalledWith('settings-1')
  })
})
