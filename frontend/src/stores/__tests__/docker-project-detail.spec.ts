/** 模拟套件入口先定位详情、项目页随后挂载的请求顺序。 */
import { createPinia } from 'pinia'
import { mount } from '@vue/test-utils'
import { createI18n } from 'vue-i18n'
import { expect, it, vi } from 'vitest'
import { useDockerStore } from '@/stores/docker'
import { useNodeStore } from '@/stores/node'

const api = vi.hoisted(() => ({
  listComposeProjects: vi
    .fn()
    .mockResolvedValue({ success: true, data: { items: [], total: 0, page: 1, pageSize: 10 } }),
  fetchComposeProject: vi.fn(),
}))
vi.mock('@/api/modules/docker', () => ({ dockerApi: { forNode: () => api } }))

/** 每次模拟一个新打开的 Docker 窗口。 */
function openDocker() {
  const pinia = createPinia()
  const wrapper = mount(
    {
      setup() {
        useDockerStore()
        return () => null
      },
    },
    { global: { plugins: [pinia, createI18n({ legacy: false })] } },
  )
  return { wrapper, store: useDockerStore(pinia), nodes: useNodeStore(pinia) }
}

it('首次定位详情与列表并发时保留详情，关闭后可再次定位', async () => {
  const { store, wrapper } = openDocker()
  const data = { summary: { name: 'demo' } }
  api.fetchComposeProject.mockResolvedValue({ success: true, data })
  const first = store.fetchComposeProjectDetail('demo')
  const list = store.fetchComposeProjects()
  expect(store.projectDetailLoading).toBe(true)
  expect(await first).toBe(true)
  await list
  expect(store.projectDetail).toEqual(data)
  store.clearComposeProjectDetail()
  expect(await store.fetchComposeProjectDetail('demo')).toBe(true)
  expect(store.projectDetail).toEqual(data)
  wrapper.unmount()
})

it('切换节点后忽略旧节点尚未完成的同名详情请求', async () => {
  const { store, wrapper, nodes } = openDocker()
  api.fetchComposeProject.mockResolvedValueOnce({
    success: true,
    data: { summary: { name: 'old' } },
  })
  const first = store.fetchComposeProjectDetail('demo')
  nodes.currentNodeId = 'another-node'
  const data = { summary: { name: 'new' } }
  api.fetchComposeProject.mockResolvedValueOnce({ success: true, data })
  const second = store.fetchComposeProjectDetail('demo')
  expect(await first).toBe(false)
  expect(await second).toBe(true)
  expect(store.projectDetail).toEqual(data)
  wrapper.unmount()
})
