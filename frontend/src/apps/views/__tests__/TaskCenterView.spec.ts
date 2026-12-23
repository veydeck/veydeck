import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { mount, flushPromises } from '@vue/test-utils'
import { createI18n } from 'vue-i18n'
import { nextTick } from 'vue'
import TaskCenterView from '../TaskCenterView.vue'
import { useTaskCenterStore, type CenterTask } from '@/stores/task-center'
import zh from '@/locales/zh'

vi.mock('@/stores/node', () => ({
  useNodeStore: () => ({ nodes: [{ id: 'a', name: 'Node A', status: 'online' }] }),
}))

/** 构造不同状态的展示摘要，避免真实执行服务影响焦点与键盘验证。 */
function task(id: string, kind: CenterTask['kind'], status: string): CenterTask {
  return {
    id,
    category: 'files',
    kind,
    status,
    nodeId: 'a',
    name: 'very-long-file-name.txt',
    path: '/target/directory',
    progress: 50,
    totalBytes: 100,
    transferredBytes: 50,
    totalFiles: 2,
    completedFiles: 1,
    failedFiles: 0,
    failures: [],
    createdAt: '2026-11-04T01:00:00Z',
    execution: kind === 'upload' ? 'browser' : 'server',
    affectedDirectories: [],
  }
}

describe('task center view', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })
  afterEach(() => {
    document.body.innerHTML = ''
  })

  it('流量解析发送在其他任务展示，不提供无效取消入口', async () => {
    const center = useTaskCenterStore()
    const sending = task('capture-send', 'trafficAnalysis', 'running')
    Object.assign(sending, {
      category: 'other',
      stage: 'sendingToTrafficAnalysis',
      progress: undefined,
    })
    center.tasks.push(sending)
    center.selectedTab = 'other'
    const wrapper = mount(TaskCenterView, {
      attachTo: document.body,
      global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
    })
    await flushPromises()
    expect(document.body.textContent).toContain('正在发送到流量解析…')
    expect(document.querySelector('[data-ui="task-center-row"]')).not.toBeNull()
    expect(document.querySelector('[data-ui="task-center-cancel"]')).toBeNull()
    center.selectedTab = 'files'
    await nextTick()
    expect(document.querySelector('[data-ui="task-center-row"]')).toBeNull()
    wrapper.unmount()
  })
  it('用表格统一展示文件任务，切换标签和卸载视图不影响任务', async () => {
    const center = useTaskCenterStore()
    center.tasks.push(
      task('upload', 'upload', 'uploading'),
      task('download', 'download', 'streaming'),
      task('copy', 'copy', 'running'),
      task('move', 'move', 'succeeded'),
      task('remove', 'remove', 'failed'),
    )
    const wrapper = mount(TaskCenterView, {
      attachTo: document.body,
      global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
    })
    await flushPromises()
    expect(document.querySelectorAll('[data-ui="task-center-row"]')).toHaveLength(5)
    const progress = document.querySelector('progress')
    const progressLine = progress?.closest('.task-progress-line')
    expect(progressLine?.textContent).toContain('50%')
    expect(progressLine?.textContent).not.toContain('已完成')
    expect(progress?.getAttribute('aria-label')).toContain('任务进度')
    const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"]')]
    expect(tabs[0]?.textContent).toContain('文件任务 (3)')
    expect(tabs[1]?.textContent).toContain('其他任务')
    tabs[0]!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }))
    await nextTick()
    expect(center.selectedTab).toBe('other')
    expect(document.body.textContent).toContain('暂无其他任务')
    expect(document.querySelector('[aria-modal="true"]')).toBeNull()
    expect(document.body.style.overflow).not.toBe('hidden')
    expect(center.tasks).toHaveLength(5)
    wrapper.unmount()
  })

  it('取消前说明节点和范围，详情可查看全部路径且 Esc 返回行菜单按钮', async () => {
    const center = useTaskCenterStore()
    const copy = task('copy', 'copy', 'running')
    copy.operationItems = [
      { path: '/a', targetPath: '/dest/a', status: 'succeeded' },
      { path: '/b', targetPath: '/dest/b', status: 'running' },
    ]
    center.tasks.push(copy)
    const cancel = vi.spyOn(center, 'cancel').mockResolvedValue()
    const wrapper = mount(TaskCenterView, {
      attachTo: document.body,
      global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
    })
    await flushPromises()
    const trigger = document.querySelector<HTMLButtonElement>('[data-ui="task-center-cancel"]')!
    trigger.click()
    await flushPromises()
    const dialog = document.querySelector('[data-ui="application-confirmation-dialog"]')!
    expect(dialog.textContent).toContain('Node A')
    expect(dialog.textContent).toContain('2 项')
    expect(cancel).not.toHaveBeenCalled()
    dialog.querySelector<HTMLButtonElement>('footer button:last-child')!.click()
    await flushPromises()
    expect(cancel).toHaveBeenCalledWith('copy')
    const menu = document.querySelector<HTMLButtonElement>('[data-ui="task-center-menu"]')!
    menu.click()
    await flushPromises()
    document.querySelector<HTMLButtonElement>('[role="menuitem"]')!.click()
    await flushPromises()
    expect(document.querySelectorAll('[data-ui="task-center-item"]')).toHaveLength(2)
    expect(document.querySelector('[data-ui="task-center-details"]')?.textContent).toContain(
      '/dest/b',
    )
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    await flushPromises()
    expect(document.querySelector('[data-ui="task-center-details"]')).toBeNull()
    expect(document.activeElement).toBe(menu)
    wrapper.unmount()
  })

  it('显示真实阶段、异常和失败详情；取消中禁用且下载没有取消操作', async () => {
    const center = useTaskCenterStore()
    const cancelling = task('cancelling', 'copy', 'cancelling')
    Object.assign(cancelling, {
      stage: 'rollingBack',
      connectionError: 'offline',
      progress: undefined,
      failures: [{ path: '/source/file', message: 'conflict' }],
    })
    center.tasks.push(cancelling, task('download', 'download', 'completed'))
    const wrapper = mount(TaskCenterView, {
      attachTo: document.body,
      global: { plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })] },
    })
    await flushPromises()
    const row = document.querySelector('[data-task-id="cancelling"]')!.closest('tr')!
    expect(row.textContent).toContain('回滚中')
    expect(row.textContent).not.toContain('连接异常')
    expect(row.textContent).not.toContain('offline')
    const menu = row.querySelector<HTMLButtonElement>('[data-ui="task-center-menu"]')!
    menu.click()
    await flushPromises()
    document.querySelector<HTMLButtonElement>('[role="menuitem"]')!.click()
    await flushPromises()
    expect(document.querySelector('[data-ui="task-center-details"]')?.textContent).toContain(
      '/source/file: conflict',
    )
    expect(row.querySelector('progress')?.hasAttribute('value')).toBe(false)
    expect(row.querySelector<HTMLButtonElement>('[data-ui="task-center-cancel"]')?.disabled).toBe(
      true,
    )
    const download = document.querySelector('[data-task-id="download"]')!.closest('tr')!
    expect(download.textContent).toContain('传输完成')
    expect(download.querySelector('[data-ui="task-center-cancel"]')).toBeNull()
    wrapper.unmount()
  })
})
