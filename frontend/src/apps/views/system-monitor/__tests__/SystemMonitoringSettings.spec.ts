import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import SystemMonitoringSettings from '../SystemMonitoringSettings.vue'
import { systemMonitoringApi } from '@/api/modules/systemMonitoring'
import zh from '@/locales/zh'

const { refreshCleanup, showSuccess } = vi.hoisted(() => ({
  refreshCleanup: vi.fn(),
  showSuccess: vi.fn(),
}))
vi.mock('@/stores/task-center', () => ({
  useTaskCenterStore: () => ({ refreshMonitoringCleanup: refreshCleanup }),
}))
vi.mock('@/stores/toast', () => ({ useToastStore: () => ({ success: showSuccess }) }))
vi.mock('@/api/modules/systemMonitoring', () => ({
  systemMonitoringApi: { updateSettings: vi.fn(), clearHistory: vi.fn() },
}))
const api = vi.mocked(systemMonitoringApi)
const settings = {
  ownership: 'system' as const,
  historyCollectionEnabled: true,
  historySampleIntervalSeconds: 300,
  retentionDays: 7,
  storedSampleCount: 12,
  oldestSampledAt: null,
  newestSampledAt: null,
  capabilities: { canManageCollection: true, canClearHistory: true },
}

/** 挂载设置弹窗并保留真实输入控件。 */
function mountSettings() {
  return mount(SystemMonitoringSettings, {
    props: { nodeId: 'local', settings },
    global: {
      plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      stubs: { teleport: true },
    },
  })
}

describe('SystemMonitoringSettings', () => {
  beforeEach(() => vi.clearAllMocks())

  it('按整数分钟保存配置并报告成功', async () => {
    const updated = { ...settings, historySampleIntervalSeconds: 120 }
    api.updateSettings.mockResolvedValue({ success: true, code: 200, message: '', data: updated })
    const wrapper = mountSettings()
    const interval = wrapper.get<HTMLInputElement>('#monitoring-interval')
    expect(interval.element.value).toBe('5')
    await interval.setValue('2')
    await wrapper.get('form').trigger('submit')
    await flushPromises()
    expect(api.updateSettings).toHaveBeenCalledWith('local', {
      historyCollectionEnabled: true,
      retentionDays: 7,
      sampleIntervalMinutes: 2,
    })
    expect(wrapper.emitted('saved')).toEqual([['local', updated]])
    expect(showSuccess).toHaveBeenCalledWith('监控设置已保存')
    expect(refreshCleanup).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('清空历史成功后提示并刷新历史趋势', async () => {
    api.clearHistory.mockResolvedValue({
      success: true,
      code: 200,
      message: '',
      data: { clearedSampleCount: 12 },
    })
    const wrapper = mountSettings()
    const button = wrapper.findAll('button').find((candidate) => candidate.text() === '清空历史')
    expect(button).toBeDefined()
    await button!.trigger('click')
    const confirm = wrapper.findAll('button').find((candidate) => candidate.text() === '确认')
    expect(confirm).toBeDefined()
    await confirm!.trigger('click')
    await flushPromises()
    expect(api.clearHistory).toHaveBeenCalledWith('local')
    expect(wrapper.emitted('cleared')).toEqual([['local']])
    expect(showSuccess).toHaveBeenCalledWith('监控历史已清空')
    wrapper.unmount()
  })

  it('拒绝小数采样周期', async () => {
    const wrapper = mountSettings()
    await wrapper.get('#monitoring-interval').setValue('2.5')
    await wrapper.get('form').trigger('submit')
    expect(api.updateSettings).not.toHaveBeenCalled()
    wrapper.unmount()
  })
})
