import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import NetworkSettings from '../NetworkSettings.vue'
import zh from '@/locales/zh'

const api = vi.hoisted(() => ({
  fetchInterfaces: vi.fn(),
  fetchNetwork: vi.fn(),
  updateNetwork: vi.fn(),
}))

vi.mock('@/api/modules/veydeck', () => ({ veydeckApi: api }))

const success = <T>(data: T) => ({ success: true, code: 200, message: '', data })
const mountSettings = () =>
  mount(NetworkSettings, {
    global: {
      plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
    },
  })

describe('NetworkSettings', () => {
  beforeEach(() => {
    api.fetchInterfaces.mockResolvedValue(
      success([{ name: 'eth0', ip: '192.0.2.10', label: 'eth0' }]),
    )
    api.fetchNetwork.mockResolvedValue(
      success({ host: '::', port: 8443, publicHost: 'veydeck.test' }),
    )
  })

  it('慢请求等待 200 毫秒才显示局部加载提示，完成时立即移除', async () => {
    vi.useFakeTimers()
    let finish!: (value: unknown) => void
    api.fetchNetwork.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve
      }),
    )
    const wrapper = mountSettings()
    try {
      await wrapper.vm.$nextTick()
      await vi.advanceTimersByTimeAsync(199)
      expect(wrapper.find('[role="status"]').exists()).toBe(false)
      await vi.advanceTimersByTimeAsync(1)
      expect(wrapper.get('[data-ui="settings-loading"] [role="status"]').text()).toContain(
        '加载网络配置',
      )
      finish(success({ host: '::', port: 8443, publicHost: null }))
      await vi.advanceTimersByTimeAsync(0)
      expect(wrapper.find('[data-ui="settings-loading"]').exists()).toBe(false)
    } finally {
      wrapper.unmount()
      vi.useRealTimers()
    }
  })

  it('挂载时并行加载网卡和网络配置', async () => {
    const wrapper = mountSettings()
    await flushPromises()

    expect(api.fetchInterfaces).toHaveBeenCalledTimes(1)
    expect(api.fetchNetwork).toHaveBeenCalledTimes(1)
    expect(wrapper.find('label[for="settings-network-host"]').exists()).toBe(true)
    expect(wrapper.find('label[for="settings-network-port"]').exists()).toBe(true)
  })

  it('读取失败时只允许重试，单独修改默认地址不重启，变更监听端口需确认', async () => {
    api.fetchNetwork.mockRejectedValueOnce(new Error('offline'))
    api.updateNetwork.mockResolvedValueOnce(success({ nextUrl: 'https://example.invalid' }))
    const wrapper = mountSettings()
    await flushPromises()
    expect(wrapper.find('[data-ui="network-save"]').exists()).toBe(false)
    await wrapper.get('[data-ui="network-retry"]').trigger('click')
    await flushPromises()
    await wrapper.get('#settings-network-public-host').setValue('new.example.test')
    await wrapper.get('[data-ui="network-save"]').trigger('click')
    const dialog = wrapper.getComponent({ name: 'ApplicationConfirmationDialog' })
    expect(dialog.props('message')).toContain('无需重启')
    expect(api.updateNetwork).not.toHaveBeenCalled()
    dialog.vm.$emit('confirm')
    await flushPromises()
    expect(api.updateNetwork).toHaveBeenCalledWith({
      host: '::',
      port: 8443,
      publicHost: 'new.example.test',
    })
    await wrapper.get('#settings-network-port').setValue('8444')
    await wrapper.get('[data-ui="network-save"]').trigger('click')
    expect(dialog.props('message')).toContain('8443 → 8444')
    expect(dialog.props('message')).toContain('自动重启')
    dialog.vm.$emit('cancel')
    await flushPromises()
    expect(api.updateNetwork).toHaveBeenCalledTimes(1)
    wrapper.unmount()
  })

  it('端口越界时显示字段错误且不提交', async () => {
    const wrapper = mountSettings()
    await flushPromises()

    await wrapper.get('#settings-network-port').setValue('70000')
    await wrapper.get('[data-ui="network-save"]').trigger('click')

    expect(wrapper.text()).toContain('端口必须在 1-65535 范围内')
    expect(api.updateNetwork).not.toHaveBeenCalled()
  })
})
