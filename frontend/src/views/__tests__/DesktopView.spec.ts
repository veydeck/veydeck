import { nextTick, reactive } from 'vue'
import { mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import DesktopView from '../DesktopView.vue'

const mocks = vi.hoisted(() => ({ store: {} as Record<string, unknown> }))
vi.mock('@/stores/window-manager', () => ({ useWindowManagerStore: () => mocks.store }))
vi.mock('@/components/ui', () => ({ VeyGlassSurface: { template: '<button><slot /></button>' } }))
vi.mock('@/components/icons/AppIcon.vue', () => ({ default: { template: '<span />' } }))
vi.mock('@/components/layout/ApplicationWindow.vue', () => ({ default: { template: '<div />' } }))
vi.mock('@/components/AppContextMenu.vue', () => ({ default: { template: '<div />' } }))

/** 验证桌面尺寸适配只改变展示，不覆盖持久化坐标。 */
describe('桌面图标越界适配', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('加载旧坐标和缩小容器时重排，未越界时保留自定义位置', async () => {
    let width = 1000
    let height = 400
    let resize = () => {}
    const disconnect = vi.fn()
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(callback: () => void) {
          resize = callback
        }
        observe = vi.fn()
        disconnect = disconnect
      },
    )
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(() => width)
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(() => height)
    const store = reactive({
      desktopShortcuts: [] as { appId: string; x: number; y: number }[],
      openWindows: [],
      availableApps: {},
      setDesktopShortcuts: vi.fn(),
      autoArrangeDesktopShortcuts: vi.fn(),
    })
    mocks.store = store
    const wrapper = mount(DesktopView, { global: { mocks: { $t: (key: string) => key } } })
    store.desktopShortcuts = [
      { appId: 'terminal', x: 350, y: 70 },
      { appId: 'settings', x: 750, y: 70 },
    ]
    await nextTick()
    const positions = () =>
      wrapper.findAll('[data-ui="desktop-icon"]').map((icon) => icon.attributes('style'))
    expect(positions()).toEqual(['left: 350px; top: 70px;', 'left: 750px; top: 70px;'])

    width = 500
    resize()
    await nextTick()
    expect(positions()).toEqual(['left: 30px; top: 30px;', 'left: 30px; top: 130px;'])
    expect(store.desktopShortcuts[1]?.x).toBe(750)
    expect(store.setDesktopShortcuts).not.toHaveBeenCalled()
    expect(store.autoArrangeDesktopShortcuts).not.toHaveBeenCalled()

    width = 1000
    resize()
    await nextTick()
    expect(positions()).toEqual(['left: 350px; top: 70px;', 'left: 750px; top: 70px;'])

    height = 100
    resize()
    await nextTick()
    expect(positions()).toEqual(['left: 30px; top: 10px;', 'left: 130px; top: 10px;'])

    height = 400
    resize()
    store.desktopShortcuts = [{ appId: 'terminal', x: 1200, y: 70 }]
    await nextTick()
    expect(positions()).toEqual(['left: 30px; top: 30px;'])
    wrapper.unmount()
    expect(disconnect).toHaveBeenCalledOnce()
  })
})
