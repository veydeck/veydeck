import { createPinia } from 'pinia'
import { defineComponent } from 'vue'
import { createI18n } from 'vue-i18n'
import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import zh from '@/locales/zh'
import en from '@/locales/en'
import DockerInstallConsole from '../DockerInstallConsole.vue'
import { useDockerInstall } from '../composables/useDockerInstall'

const mocks = vi.hoisted(() => ({
  installDocker: vi.fn(),
  forNode: vi.fn(),
  showConfirmation: vi.fn(),
  registerGlobalOperation: vi.fn(),
  finishGlobalOperation: vi.fn(),
}))

vi.mock('@/api/modules/docker', () => ({ dockerApi: { forNode: mocks.forNode } }))
vi.mock('@/stores/node', () => ({ useNodeStore: () => ({ currentNodeId: 'node-1' }) }))
vi.mock('@/stores/confirmation-modal', () => ({ useConfirmationModalStore: () => mocks }))
vi.mock('@/stores/window-manager', () => ({ useWindowManagerStore: () => mocks }))

const execution = (exitCode = 0, timedOut = false) => ({
  success: true,
  code: 200,
  message: 'Docker install finished',
  data: { exitCode, timedOut, stdout: 'package output', stderr: '', startedAt: 1, finishedAt: 2 },
})

/** 挂载使用真实语言资源的安装流程，避免失效 key 被测试桩掩盖。 */
function setup(locale = 'zh') {
  const availability = vi.fn().mockResolvedValue(true)
  let install!: ReturnType<typeof useDockerInstall>
  const wrapper = mount(
    defineComponent({
      setup() {
        install = useDockerInstall({ fetchDockerAvailability: availability })
        return () => null
      },
    }),
    {
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale, messages: { zh, en } })],
      },
    },
  )
  return { install, availability, wrapper }
}

describe('Docker 安装流程', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.resetAllMocks()
    mocks.forNode.mockReturnValue({ installDocker: mocks.installDocker })
    mocks.showConfirmation.mockResolvedValue(true)
  })

  afterEach(() => {
    vi.clearAllTimers()
    vi.useRealTimers()
  })

  it.each(['notInstalled', 'notRunning', 'masked', 'unknown', 'permissionDenied'])(
    '仅为对应状态展示安装或启动操作：%s',
    async (dockerStatusCode) => {
      const wrapper = mount(DockerInstallConsole, {
        props: { dockerStatusCode, checking: false },
        global: {
          plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
        },
      })
      expect(wrapper.find('[data-ui=docker-install]').exists()).toBe(
        dockerStatusCode === 'notInstalled',
      )
      expect(wrapper.find('[data-ui=docker-start]').exists()).toBe(
        dockerStatusCode === 'notRunning',
      )
      await wrapper.get('[data-ui=docker-recheck]').trigger('click')
      expect(wrapper.emitted('recheck')).toHaveLength(1)
      wrapper.unmount()
    },
  )

  it('长时间等待安装时只更新耗时，不生成模拟步骤', async () => {
    let finish!: (response: ReturnType<typeof execution>) => void
    mocks.installDocker.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = resolve
        }),
    )
    const { install, wrapper } = setup()
    const task = install.startInstallDocker()
    await vi.advanceTimersByTimeAsync(1000)
    const initial = [...install.installLogs.value]
    await vi.advanceTimersByTimeAsync(80000)
    expect(install.installLogs.value).toEqual(initial)
    expect(install.elapsed.value).toBe(81)
    finish(execution(1))
    await task
    expect(vi.getTimerCount()).toBe(0)
    wrapper.unmount()
  })

  it.each(['zh', 'en'])('%s 成功日志使用有效的 Docker 翻译', async (locale) => {
    mocks.installDocker.mockResolvedValue(execution())
    const { install, wrapper } = setup(locale)
    const pending = install.startInstallDocker()
    await vi.runAllTimersAsync()
    expect(await pending).toBe(true)
    expect(install.installSuccess.value).toBe(true)
    expect(install.installLogs.value.join('\n')).not.toMatch(/app\.(scriptManager|docker)\./)
    expect(mocks.forNode).toHaveBeenCalledWith('node-1')
    expect(mocks.finishGlobalOperation).toHaveBeenCalledOnce()
    wrapper.unmount()
  })

  it('非零退出码显示真实输出及退出码', async () => {
    const result = execution(100)
    result.data.stderr = 'APT repository unavailable'
    mocks.installDocker.mockResolvedValue(result)
    const { install, availability, wrapper } = setup()
    expect(await install.startInstallDocker()).toBe(false)
    expect(install.installSuccess.value).toBe(false)
    expect(install.installLogs.value).toContain('[STDERR] APT repository unavailable')
    expect(install.installLogs.value.join('\n')).toContain('状态码：100')
    expect(availability).not.toHaveBeenCalled()
    expect(mocks.finishGlobalOperation).toHaveBeenCalledOnce()
    wrapper.unmount()
  })

  it('网络异常使用有效文案并释放操作锁', async () => {
    mocks.installDocker.mockRejectedValue(new Error('connection closed'))
    const { install, wrapper } = setup()
    expect(await install.startInstallDocker()).toBe(false)
    expect(install.installSuccess.value).toBe(false)
    expect(install.isInstallingDocker.value).toBe(false)
    expect(install.installLogs.value.join('\n')).toContain('connection closed')
    expect(install.installLogs.value.join('\n')).not.toContain('app.scriptManager')
    expect(vi.getTimerCount()).toBe(0)
    expect(mocks.finishGlobalOperation).toHaveBeenCalledOnce()
    wrapper.unmount()
  })

  it.each([
    { success: false, code: 502, message: 'Docker operation failed', data: null },
    { success: true, code: 200, message: '', data: null },
  ])('响应失败或缺失结果时明确结束安装：%j', async (response) => {
    mocks.installDocker.mockResolvedValue(response)
    const { install, availability, wrapper } = setup()
    expect(await install.startInstallDocker()).toBe(false)
    expect(install.installSuccess.value).toBe(false)
    expect(install.installLogs.value.join('\n')).toContain(
      response.message || '未收到 Docker 安装执行结果',
    )
    expect(install.isInstallingDocker.value).toBe(false)
    expect(availability).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
    expect(mocks.finishGlobalOperation).toHaveBeenCalledOnce()
    wrapper.unmount()
  })

  it('超时展示输出、退出码及超时提示，不执行健康检查', async () => {
    mocks.installDocker.mockResolvedValue(execution(124, true))
    const { install, availability, wrapper } = setup()
    expect(await install.startInstallDocker()).toBe(false)
    expect(install.installSuccess.value).toBe(false)
    expect(install.installLogs.value).toContain('[STDOUT] package output')
    expect(install.installLogs.value.join('\n')).toContain('状态码：124')
    expect(install.installLogs.value.join('\n')).toContain('安装任务超时')
    expect(availability).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
    wrapper.unmount()
  })
})
