/** 验证全局节点轮询按故障周期提示，手动请求仍交由视图处理。 */
import { createPinia } from 'pinia'
import { mount } from '@vue/test-utils'
import { createI18n } from 'vue-i18n'
import { expect, it, vi } from 'vitest'
import zh from '@/locales/zh'
import { useNodeStore } from '@/stores/node'
import { useToastStore } from '@/stores/toast'

const list = vi.hoisted(() => vi.fn())
vi.mock('@/api/modules/nodes', () => ({ nodesApi: { list } }))

it('连续失败只提醒一次，成功后可再次提醒，停止后丢弃迟到的错误', async () => {
  vi.useFakeTimers()
  const pinia = createPinia()
  const wrapper = mount(
    {
      setup() {
        useNodeStore()
      },
      template: '<div/>',
    },
    { global: { plugins: [pinia, createI18n({ legacy: false, locale: 'zh', messages: { zh } })] } },
  )
  const store = useNodeStore(pinia)
  const report = vi.spyOn(useToastStore(pinia), 'error')
  try {
    list.mockResolvedValue({ success: false })
    store.startAutoRefresh(1000)
    await vi.advanceTimersByTimeAsync(3000)
    expect(report).toHaveBeenCalledTimes(1)
    list.mockResolvedValueOnce({ success: true, data: [] })
    await vi.advanceTimersByTimeAsync(2000)
    expect(report).toHaveBeenCalledTimes(2)
    list.mockResolvedValueOnce({ success: true, data: [] })
    await store.refreshNodes()
    store.startAutoRefresh()
    store.stopAutoRefresh()
    await vi.advanceTimersByTimeAsync(3000)
    expect(report).toHaveBeenCalledTimes(2)
  } finally {
    store.$dispose()
    wrapper.unmount()
    vi.useRealTimers()
  }
})
