import { createPinia } from 'pinia'
import { mount, flushPromises } from '@vue/test-utils'
import { createI18n } from 'vue-i18n'
import { afterEach, expect, it, vi } from 'vitest'
import zh from '@/locales/zh'
import { VeyTabs } from '@/components/ui'
import { useToastStore } from '@/stores/toast'
import DockerImageRegistry from '../DockerImageRegistry.vue'

const api = vi.hoisted(() => ({
  startImageTask: vi.fn(),
  fetchImageTaskProgress: vi.fn(),
  cancelImageTask: vi.fn(),
}))
vi.mock('@/api/modules/docker', () => ({ dockerApi: api }))
vi.mock('@/stores/docker', () => ({ useDockerStore: () => ({ fetchImagesList: vi.fn() }) }))
vi.mock('@/stores/node', () => ({ useNodeStore: () => ({ currentNodeId: 'local', nodes: [] }) }))

afterEach(() => vi.useRealTimers())

it('查询失败保留拉取任务，连续故障只提示一次，恢复后可再次提示', async () => {
  vi.useFakeTimers()
  api.startImageTask.mockResolvedValue({ success: true, data: { taskId: 'pull-1' } })
  api.fetchImageTaskProgress
    .mockResolvedValueOnce({ success: false, message: '请求超时' })
    .mockRejectedValueOnce(new Error('连接中断'))
    .mockResolvedValueOnce({
      success: true,
      data: { taskId: 'pull-1', status: 'running', progressPercent: 42 },
    })
    .mockResolvedValueOnce({ success: false, message: '再次超时' })
    .mockResolvedValueOnce({ success: true, data: { taskId: 'pull-1', status: 'success' } })
  const wrapper = mount(DockerImageRegistry, {
    global: {
      plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
    },
  })
  try {
    const toast = useToastStore()
    wrapper.getComponent(VeyTabs).vm.$emit('update:modelValue', 'reference')
    await wrapper.vm.$nextTick()
    await wrapper.get('input').setValue('nginx:latest')
    const pull = wrapper.get('[data-ui="registry-reference-pull"]')
    await pull.trigger('click')
    await flushPromises()
    expect(pull.attributes('disabled')).toBeDefined()
    await vi.advanceTimersByTimeAsync(1000)
    expect(toast.activeNotifications.map((n) => n.message)).toEqual(['请求超时'])
    await vi.advanceTimersByTimeAsync(2000)
    expect(wrapper.get('[data-ui="reference-pull-progress"]').text()).toContain('42%')
    expect(toast.activeNotifications.map((n) => n.message)).toEqual(['请求超时', '再次超时'])
    await vi.advanceTimersByTimeAsync(2000)
    expect(api.fetchImageTaskProgress).toHaveBeenCalledTimes(5)
    expect(pull.attributes('disabled')).toBeUndefined()
  } finally {
    wrapper.unmount()
  }
})
