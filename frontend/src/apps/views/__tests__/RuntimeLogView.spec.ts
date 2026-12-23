import { createPinia, setActivePinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useToastStore } from '@/stores/toast'
import { nodesApi } from '@/api/modules/nodes'
import { runtimeLogApi } from '@/api/modules/runtime-log'
import RuntimeLogView from '@/apps/views/RuntimeLogView.vue'
import { VeyTooltip } from '@/components/ui'
import en from '@/locales/en'
import zh from '@/locales/zh'

vi.mock('@/api/modules/nodes', () => ({ nodesApi: { list: vi.fn() } }))
vi.mock('@/api/modules/runtime-log', () => ({
  runtimeLogApi: { files: vi.fn(), query: vi.fn() },
}))

function mountView() {
  return mount(RuntimeLogView, {
    global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })] },
  })
}

describe('RuntimeLogView', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })
  const fileList = {
    success: true,
    code: 200,
    message: '',
    data: {
      availability: 'available' as const,
      files: ['a', 'b'].map((fileId) => ({
        service: 'master',
        fileId,
        fileName: fileId + '.log',
        fileVersion: fileId,
        sizeBytes: 1024,
      })),
    },
  }
  const sparse = {
    success: true,
    code: 200,
    message: '',
    data: { lines: [], nextCursor: 'older', hasMore: true, scanTruncated: true, fileVersion: 'a' },
  }

  it('同一轮刷新只提示一次相同的网络故障', async () => {
    vi.mocked(nodesApi.list).mockRejectedValueOnce(new Error('offline'))
    vi.mocked(runtimeLogApi.files).mockRejectedValueOnce(new Error('offline'))
    const wrapper = mountView()
    await flushPromises()
    expect(useToastStore().activeNotifications.map((item) => item.message)).toEqual(['offline'])
    wrapper.unmount()
  })

  it('节点加载异常不阻断文件读取，清单失败可重试', async () => {
    vi.mocked(nodesApi.list)
      .mockRejectedValueOnce(new Error('nodes'))
      .mockResolvedValueOnce({ success: true, code: 200, message: '', data: [] })
    vi.mocked(runtimeLogApi.files)
      .mockRejectedValueOnce(new Error('files'))
      .mockResolvedValueOnce(fileList)
    const wrapper = mountView()
    await flushPromises()
    expect(useToastStore().activeNotifications.map((n) => n.message)).toEqual(
      expect.arrayContaining(['nodes', 'files']),
    )
    await wrapper.get('[data-ui="retry-files"]').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-ui="query"]').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })

  it('扫描无命中仍可续查，修改筛选后禁止混用旧游标，换文件清空扫描状态', async () => {
    vi.mocked(nodesApi.list).mockResolvedValueOnce({
      success: true,
      code: 200,
      message: '',
      data: [],
    })
    vi.mocked(runtimeLogApi.files).mockResolvedValueOnce(fileList)
    const api = vi.mocked(runtimeLogApi.query).mockReset().mockResolvedValue(sparse)
    const wrapper = mountView()
    await flushPromises()
    await wrapper.get('[data-ui="query"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-slot="load-more"]').trigger('click')
    await flushPromises()
    expect(api.mock.calls.at(-1)?.[0].cursor).toBe('older')
    await wrapper.get('[data-ui="toolbar-actions"] button').trigger('click')
    await wrapper.get('#runtime-log-keyword').setValue('new')
    expect(wrapper.get('[data-slot="load-more"]').attributes('disabled')).toBeDefined()
    await wrapper.get('[data-ui="query"]').trigger('click')
    await flushPromises()
    expect(api.mock.calls.at(-1)?.[0]).toMatchObject({ keyword: 'new', cursor: undefined })
    const vm = wrapper.vm as unknown as { form: { fileId: string } }
    vm.form.fileId = 'b'
    await flushPromises()
    expect(wrapper.text()).toContain('选择文件后点击查询')
    expect(wrapper.text()).not.toContain('8 MiB')
    expect(wrapper.find('[data-slot="load-more"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('默认折叠低频筛选并在独立动作区显示筛选和查询按钮', async () => {
    vi.mocked(nodesApi.list).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: [],
    })
    vi.mocked(runtimeLogApi.files).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: { availability: 'available', files: [] },
    })

    const wrapper = mountView()
    await flushPromises()

    const actions = wrapper.find('[data-ui="toolbar-actions"]')
    expect(actions.find('[data-ui="refresh-files"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="filters"]').exists()).toBe(false)
    expect(wrapper.find('#runtime-log-level').exists()).toBe(false)
    expect(wrapper.find('#runtime-log-target').exists()).toBe(false)
    expect(wrapper.find('#runtime-log-keyword').exists()).toBe(false)

    await actions.find('button').trigger('click')

    expect(wrapper.find('[data-ui="filters"]').exists()).toBe(true)
    expect(wrapper.find('#runtime-log-level').exists()).toBe(true)
    expect(wrapper.find('#runtime-log-target').attributes('name')).toBe('runtimeLogTarget')
    expect(wrapper.find('#runtime-log-keyword').attributes('name')).toBe('runtimeLogKeyword')
    expect(actions.find('button').attributes('aria-expanded')).toBe('true')
    wrapper.unmount()
  })

  it('保持日志单行布局并仅为被截断的字段启用完整内容气泡', async () => {
    const target = 'docker'
    const message = 'Image download completed (size=512MiB, duration=2m30s)'
    vi.mocked(nodesApi.list).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: [],
    })
    vi.mocked(runtimeLogApi.files).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: {
        availability: 'available',
        files: [
          {
            service: 'master',
            fileId: 'master-current',
            fileVersion: '1',
            fileName: 'master.log',
            sizeBytes: 1024,
          },
        ],
      },
    })
    vi.mocked(runtimeLogApi.query).mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: {
        lines: [
          {
            offset: 1,
            timestamp: '2026-08-04 03:02:01',
            level: 'INFO',
            target,
            message,
            parseError: false,
          },
        ],
        hasMore: false,
        scanTruncated: false,
        fileVersion: '1',
      },
    })

    const wrapper = mountView()
    await flushPromises()
    await wrapper.findAll('[data-ui="toolbar-actions"] button')[1].trigger('click')
    await flushPromises()

    const fields = wrapper.findAll<HTMLElement>('[data-slot="log-field"]')
    Object.defineProperties(fields[0].element, {
      clientWidth: { configurable: true, value: 160 },
      scrollWidth: { configurable: true, value: 320 },
    })
    Object.defineProperties(fields[1].element, {
      clientWidth: { configurable: true, value: 260 },
      scrollWidth: { configurable: true, value: 520 },
    })
    await fields[0].trigger('pointerover')
    await fields[1].trigger('pointerover')

    const tooltips = wrapper.findAllComponents(VeyTooltip)
    expect(tooltips.map((tooltip) => tooltip.props('text'))).toEqual([target, message])
    expect(tooltips.every((tooltip) => tooltip.props('disabled') === false)).toBe(true)
    expect(wrapper.find('time').text()).toBe('2026-08-04 03:02:01')
    expect(wrapper.find('[data-slot="log-level"]').exists()).toBe(true)
    expect(fields[0].text()).toBe(target)
    expect(fields[1].text()).toBe(message)
    await wrapper.get('[data-slot="log-line"]').trigger('keydown', { key: 'Enter' })
    expect(wrapper.get('[data-slot="message"]').text()).toBe(message)
    expect(useToastStore().activeNotifications).toHaveLength(0)
    wrapper.unmount()
  })
})
