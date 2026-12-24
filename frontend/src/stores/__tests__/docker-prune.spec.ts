import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import DockerAbout from '@/apps/views/docker/DockerAbout.vue'
import { useConfirmationModalStore } from '@/stores/confirmation-modal'
import { useDockerStore } from '@/stores/docker'
import { useNodeStore } from '@/stores/node'
import { useToastStore } from '@/stores/toast'
import en from '@/locales/en'
import zh from '@/locales/zh'

const http = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn() }))
vi.mock('@/api', () => ({ default: http }))

/** 保留真实页面、节点客户端和确认状态，仅拦截最终 HTTP 请求。 */
async function setup() {
  const pinia = createPinia()
  const wrapper = mount(DockerAbout, {
    global: { plugins: [pinia, createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })] },
  })
  await flushPromises()
  http.get.mockClear()
  return {
    wrapper,
    node: useNodeStore(pinia),
    store: useDockerStore(pinia),
    modal: useConfirmationModalStore(pinia),
    toast: useToastStore(pinia),
  }
}

describe('Docker 关于页分类清理', () => {
  beforeEach(() => {
    localStorage.clear()
    const stat = { sizeBytes: 100, reclaimableBytes: 10, totalCount: 2, activeCount: 1 }
    http.get.mockReset().mockImplementation(async (path: string) => ({
      success: true,
      data: path.endsWith('/system/df')
        ? { images: stat, containers: stat, volumes: stat, buildCache: stat, collectedAt: 100 }
        : [],
    }))
    http.post.mockReset().mockResolvedValue({ success: true, data: {} })
  })

  it.each([
    ['images', '带标签', { reclaimedBytes: 1250000 }, '1.25MB'],
    ['containers', '可写层', { deletedCount: 3, reclaimedBytes: 0 }, '3 个容器'],
    ['networks', '自定义网络', { deletedCount: 2 }, '2 个网络'],
  ] as const)('%s 独立确认、取消、提交并刷新对应资源', async (resource, hint, result, summary) => {
    const { wrapper, node, store, modal, toast } = await setup()
    node.nodes.push({ id: 'n1', name: '节点一', address: 'test', status: 'online' })
    node.setCurrentNode('n1')
    const button = wrapper.get(`[data-ui=prune-${resource}]`)
    await button.trigger('click')
    expect(modal.modalData.type).toBe('danger')
    expect(modal.modalData.message).toContain('节点一')
    expect(modal.modalData.message).toContain(hint)
    expect(modal.modalData.message).toContain('不可撤销')
    modal.handleModalResponse(false)
    await flushPromises()
    expect(http.post).not.toHaveBeenCalled()
    expect(http.get).not.toHaveBeenCalled()
    let finish!: () => void
    http.post.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = () => resolve({ success: true, data: result })
      }),
    )
    await button.trigger('click')
    modal.handleModalResponse(true)
    await flushPromises()
    expect(wrapper.findAll('[data-ui=system-cleanup] button:disabled')).toHaveLength(3)
    await store.handlePrune('images')
    finish()
    await flushPromises()
    expect(http.post.mock.calls.map(([path]) => path)).toEqual([
      `/node/n1/agent/docker/${resource}/prune`,
      '/node/n1/agent/docker/overview/realtime',
    ])
    expect(http.get.mock.calls.map(([path]) => path)).toEqual([
      '/node/n1/agent/docker/system/df',
      `/node/n1/agent/docker/${resource}`,
    ])
    expect(
      toast.activeNotifications.some(
        (item) => item.type === 'success' && item.message.includes(summary),
      ),
    ).toBe(true)
    expect(store.pruning).toBeNull()
    wrapper.unmount()
  })

  it('确认期间切换节点会放弃该次操作', async () => {
    const { wrapper, node, modal } = await setup()
    await wrapper.get('[data-ui=prune-images]').trigger('click')
    node.currentNodeId = 'another'
    modal.handleModalResponse(true)
    await flushPromises()
    expect(http.post).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('本地引擎请求失败时提示原因并允许重试', async () => {
    const { wrapper, store, modal, toast } = await setup()
    http.post.mockRejectedValueOnce(new Error('Engine unavailable'))
    await wrapper.get('[data-ui=prune-networks]').trigger('click')
    modal.handleModalResponse(true)
    await flushPromises()
    expect(http.post.mock.calls[0]?.[0]).toBe('/agent/docker/networks/prune')
    expect(toast.activeNotifications.at(-1)).toMatchObject({
      type: 'error',
      message: expect.stringContaining('Engine unavailable'),
    })
    expect(store.pruning).toBeNull()
    wrapper.unmount()
  })
})
