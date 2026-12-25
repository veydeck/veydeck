import { createPinia } from 'pinia'
import { createI18n } from 'vue-i18n'
import { createMemoryHistory, createRouter } from 'vue-router'
import { defineComponent, onMounted } from 'vue'
import { flushPromises, shallowMount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import SettingsView from '../SettingsView.vue'
import AboutSettings from '../settings/AboutSettings.vue'
import zh from '@/locales/zh'

const api = vi.hoisted(() => ({
  fetchAbout: vi.fn(),
  fetchInterfaces: vi.fn(),
  fetchNetwork: vi.fn(),
  fetchSecurity: vi.fn(),
  updateSecurity: vi.fn(),
  listReleases: vi.fn(),
  preflight: vi.fn(),
  syncReleases: vi.fn(),
  updateChannel: vi.fn(),
  uploadRelease: vi.fn(),
  checkSuiteCompatibility: vi.fn(),
  createPlan: vi.fn(),
  startPlan: vi.fn(),
  deleteRelease: vi.fn(),
}))

const windowManager = vi.hoisted(() => ({
  updateWindowRuntimeState: vi.fn(),
  openWindowWithPayload: vi.fn(),
}))

vi.mock('@/api/modules/system', () => ({
  systemApi: {
    forNode: () => ({ fetchAbout: api.fetchAbout }),
  },
}))

vi.mock('@/api/modules/veydeck', () => ({
  veydeckApi: {
    fetchInterfaces: api.fetchInterfaces,
    fetchNetwork: api.fetchNetwork,
    updateNetwork: vi.fn(),
  },
}))

vi.mock('@/api/modules/security', () => ({
  securityApi: {
    fetchSettings: api.fetchSecurity,
    updateSettings: api.updateSecurity,
    updateUsername: vi.fn(),
    updatePassword: vi.fn(),
  },
}))

vi.mock('@/api/modules/upgrades', () => ({
  upgradesApi: {
    listReleases: api.listReleases,
    uploadRelease: api.uploadRelease,
    preflight: api.preflight,
    syncReleases: api.syncReleases,
    updateChannel: api.updateChannel,
    createPlan: api.createPlan,
    startPlan: api.startPlan,
    detail: vi.fn(),
    deleteRelease: api.deleteRelease,
    checkSuiteCompatibility: api.checkSuiteCompatibility,
  },
}))

vi.mock('@/stores/window-manager', () => ({
  useWindowManagerStore: () => windowManager,
}))

const MenuStub = defineComponent({
  name: 'VeyMenu',
  props: {
    modelValue: { type: String, required: true },
    items: { type: Array, required: true },
  },
  emits: ['update:modelValue'],
  template: `
    <div>
      <button
        v-for="item in items.flatMap((group) => group.children)"
        :key="item.key"
        :data-menu-key="item.key"
        @click="$emit('update:modelValue', item.key)"
      >
        {{ item.label }}
      </button>
    </div>
  `,
})

const CardStub = defineComponent({
  name: 'VeyCard',
  template: '<div><slot name="header" /><slot /></div>',
})

const success = <T>(data: T) => ({ success: true, code: 200, message: '', data })

const ButtonStub = defineComponent({
  props: { disabled: Boolean, loading: Boolean },
  emits: ['click'],
  template: `<button :disabled="disabled || loading" @click="$emit('click')"><slot /></button>`,
})

/** 构造完整版本信息，确保条目布局不丢失原表格字段。 */
const release = (version = '1.0.0') => ({
  releaseId: `release-${version}`,
  version,
  channel: 'prerelease',
  checksumStatus: 'verified',
  signatureStatus: 'verified',
  publishedAt: '2026-11-09T07:00:00Z',
  upgradeEligible: true,
})

/** 构造带主控通道选择的版本列表。 */
const catalog = (releases: unknown[], includePrerelease = true) =>
  success({ includePrerelease, releases })

const mountSettings = async (sectionStubs: Record<string, unknown> = {}) => {
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/', component: { template: '<div />' } },
      { path: '/upgrade-progress', component: { template: '<div />' } },
    ],
  })
  await router.push('/')
  await router.isReady()

  return shallowMount(SettingsView, {
    props: { windowId: 'settings-test' },
    global: {
      plugins: [
        createPinia(),
        router,
        createI18n({ legacy: false, locale: 'zh', messages: { zh } }),
      ],
      stubs: {
        KeepAlive: false,
        SettingsSectionPanel: false,
        VeyCard: CardStub,
        VeyMenu: MenuStub,
        VeyButton: ButtonStub,
        VeySwitch: {
          props: ['modelValue', 'disabled'],
          emits: ['update:modelValue'],
          template: `<button :disabled="disabled" :aria-checked="modelValue" @click="$emit('update:modelValue', !modelValue)" />`,
        },
        VeyTag: { template: '<span><slot /></span>' },
        VeyAlert: { props: ['title'], template: '<div>{{ title }}</div>' },
        ...sectionStubs,
      },
    },
  })
}

describe('SettingsView', () => {
  beforeEach(() => {
    api.fetchAbout.mockResolvedValue(success(null))
    api.fetchInterfaces.mockResolvedValue(success([]))
    api.fetchNetwork.mockResolvedValue(
      success({ host: '::', port: 8443, publicHost: 'veydeck.example.test' }),
    )
    api.fetchSecurity.mockResolvedValue(
      success({ safeEntry: '', safeEntryEnabled: false, passwordComplexity: false }),
    )
    api.listReleases.mockResolvedValue(catalog([]))
    api.preflight.mockResolvedValue(
      success({
        nodes: [],
        blockers: [],
        targetVersion: '1.0.0',
        currentVersion: '0.9.0',
        compatibility: null,
      }),
    )
    api.checkSuiteCompatibility.mockResolvedValue(
      success({
        releaseVersion: '1.0.0',
        supportedSuiteContractVersions: [1],
        compatible: true,
        summary: { total: 0, compatible: 0, incompatible: 0 },
        instances: [],
      }),
    )
  })

  it('初次打开由分区组件自行加载数据', async () => {
    const wrapper = await mountSettings()
    await flushPromises()

    expect(wrapper.attributes('data-page')).toBe('settings')
    expect(api.fetchAbout).not.toHaveBeenCalled()
    expect(api.fetchInterfaces).not.toHaveBeenCalled()
    expect(api.fetchNetwork).not.toHaveBeenCalled()
    expect(api.fetchSecurity).not.toHaveBeenCalled()
    expect(api.listReleases).not.toHaveBeenCalled()
  })

  it('关于分区挂载后加载当前节点信息', async () => {
    shallowMount(AboutSettings, {
      global: {
        plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      },
    })
    await flushPromises()

    expect(api.fetchAbout).toHaveBeenCalledTimes(1)
  })

  it('切换菜单时渲染对应分区组件', async () => {
    const wrapper = await mountSettings()
    await flushPromises()

    await wrapper.get('[data-menu-key="network"]').trigger('click')
    await flushPromises()
    expect(wrapper.findComponent({ name: 'NetworkSettings' }).exists()).toBe(true)
  })

  it('读取失败不展示默认安全表单，重试后关闭入口需确认，保存中禁止编辑', async () => {
    api.fetchSecurity
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce(success({ safeEntry: 'original123', passwordComplexity: true }))
    let resolveSave!: (value: unknown) => void
    api.updateSecurity.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveSave = resolve
      }),
    )
    const wrapper = await mountSettings({ VeyFormItem: { template: '<div><slot /></div>' } })
    expect(
      wrapper.findAll('[data-menu-key]').map((row) => row.attributes('data-menu-key')),
    ).toEqual(['about', 'network', 'security', 'upgrade'])
    await wrapper.get('[data-menu-key="security"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-ui="security-save"]').exists()).toBe(false)
    await wrapper.get('[data-ui="security-retry"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-ui="security-clear"]').trigger('click')
    await wrapper.get('[data-ui="security-save"]').trigger('click')
    expect(api.updateSecurity).not.toHaveBeenCalled()
    wrapper.getComponent({ name: 'ApplicationConfirmationDialog' }).vm.$emit('confirm')
    await flushPromises()
    expect(api.updateSecurity).toHaveBeenCalledWith({ safeEntry: '', passwordComplexity: true })
    expect(wrapper.get('[data-ui="security-clear"]').attributes('disabled')).toBeDefined()
    resolveSave(success(null))
    await flushPromises()
    expect(wrapper.get('[data-ui="security-clear"]').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })

  it('版本列表失败可以重试，兼容性检测期间锁定版本变更', async () => {
    api.listReleases
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce(catalog([release()]))
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-ui="upgrade-retry"]').trigger('click')
    await flushPromises()
    let resolveCheck!: (value: unknown) => void
    api.checkSuiteCompatibility.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveCheck = resolve
      }),
    )
    await wrapper.get('[data-ui="suite-compatibility-check"]').trigger('click')
    expect(wrapper.get('[data-ui="upgrade-release-start"]').attributes('disabled')).toBeDefined()
    expect(wrapper.get('[data-ui="upgrade-release-delete"]').attributes('disabled')).toBeDefined()
    resolveCheck({ success: false })
    await flushPromises()
    expect(wrapper.get('[data-ui="upgrade-release-start"]').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })

  it('网络设置未保存时不阻止关闭设置窗口', async () => {
    const NetworkStub = defineComponent({
      name: 'NetworkSettings',
      emits: ['busyChange', 'dirtyChange'],
      setup(_, { emit }) {
        onMounted(() => {
          emit('busyChange', false)
          emit('dirtyChange', true)
        })
      },
      template: '<div data-page="settings-network-stub" />',
    })
    const wrapper = await mountSettings({ NetworkSettings: NetworkStub })

    await wrapper.get('[data-menu-key="network"]').trigger('click')
    await flushPromises()

    expect(windowManager.updateWindowRuntimeState).toHaveBeenLastCalledWith(
      'settings-test',
      expect.objectContaining({ busy: false, dirty: false, blockLevel: 'open' }),
    )
  })

  it('快速切换模块后已停用分区的加载状态仍会正常收敛', async () => {
    let resolveAbout!: () => void
    const aboutFinished = new Promise<void>((resolve) => {
      resolveAbout = resolve
    })
    const aboutMounted = vi.fn()
    const AsyncAboutStub = defineComponent({
      name: 'AboutSettings',
      emits: ['busyChange'],
      setup(_, { emit }) {
        onMounted(async () => {
          aboutMounted()
          emit('busyChange', true)
          await aboutFinished
          emit('busyChange', false)
        })
      },
      template: '<div data-page="settings-about-stub" />',
    })
    const NetworkStub = defineComponent({
      name: 'NetworkSettings',
      emits: ['busyChange', 'dirtyChange'],
      setup(_, { emit }) {
        onMounted(() => {
          emit('busyChange', false)
          emit('dirtyChange', false)
        })
      },
      template: '<div data-page="settings-network-stub" />',
    })
    const wrapper = await mountSettings({
      AboutSettings: AsyncAboutStub,
      NetworkSettings: NetworkStub,
    })
    await flushPromises()
    expect(windowManager.updateWindowRuntimeState).toHaveBeenLastCalledWith(
      'settings-test',
      expect.objectContaining({ busy: true }),
    )

    await wrapper.get('[data-menu-key="network"]').trigger('click')
    resolveAbout()
    await flushPromises()
    expect(windowManager.updateWindowRuntimeState).toHaveBeenLastCalledWith(
      'settings-test',
      expect.objectContaining({ busy: false }),
    )

    await wrapper.get('[data-menu-key="about"]').trigger('click')
    await flushPromises()
    expect(aboutMounted).toHaveBeenCalledTimes(1)
  })

  it('没有运行中升级计划时不创建后台轮询', async () => {
    const setIntervalSpy = vi.spyOn(window, 'setInterval')
    const wrapper = await mountSettings()

    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()

    expect(api.listReleases).toHaveBeenCalledTimes(1)
    expect(setIntervalSpy).not.toHaveBeenCalled()
  })
  it('纵向版本条目保留全部信息与直接可用的操作', async () => {
    api.listReleases.mockResolvedValue(catalog([release()]))
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    const item = wrapper.get('[data-ui="upgrade-release-item"]')
    expect(item.text()).toContain('1.0.0')
    expect(item.text()).toContain('预发布')
    expect(item.text()).toContain('校验')
    expect(item.text()).toContain('签名')
    expect(item.text()).toContain('已通过')
    expect(item.text()).toContain('2026-11-09')
    expect(item.get('[data-ui="upgrade-release-start"]').text()).toBe('立即升级')
    expect(item.get('[data-ui="suite-compatibility-check"]').text()).toBe('检测套件')
    expect(item.get('[data-ui="upgrade-release-delete"]').text()).toBe('删除')
    wrapper.unmount()
  })

  it('套件检测结果展示在对应版本条目内', async () => {
    api.listReleases.mockResolvedValue(catalog([release('1.0.0'), release('0.9.0')]))
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    await wrapper
      .get('[data-version="1.0.0"] [data-ui="suite-compatibility-check"]')
      .trigger('click')
    await flushPromises()
    expect(api.checkSuiteCompatibility).toHaveBeenCalledWith('1.0.0')
    expect(
      wrapper.get('[data-version="1.0.0"]').find('[data-ui="suite-compatibility-report"]').exists(),
    ).toBe(true)
    expect(
      wrapper.get('[data-version="0.9.0"]').find('[data-ui="suite-compatibility-report"]').exists(),
    ).toBe(false)
    wrapper.unmount()
  })

  it('当前版本只供节点同步，刷新和同步后升级页均显示空状态', async () => {
    const current = { ...release('0.1.0-alpha.6'), upgradeEligible: false, nodeSyncEligible: true }
    api.listReleases.mockResolvedValue(catalog([current]))
    api.syncReleases.mockResolvedValue(catalog([current]))
    const wrapper = await mountSettings({
      VeyEmpty: { props: ['description'], template: '<div>{{ description }}</div>' },
    })
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-ui="upgrade-empty"]').text()).toBe('当前没有可用的升级版本')
    await wrapper.get('[data-ui="upgrade-sync"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-ui="upgrade-release-item"]').exists()).toBe(false)
    expect(wrapper.get('[data-ui="upgrade-empty"]').text()).toBe('当前没有可用的升级版本')
    wrapper.unmount()
  })

  it('切换通道后立即应用主控目录，保存失败保留原选择且不触发同步', async () => {
    api.listReleases.mockResolvedValue(catalog([release('1.0.0-beta.1')]))
    api.updateChannel
      .mockResolvedValueOnce(catalog([], false))
      .mockRejectedValueOnce(new Error('offline'))
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    const toggle = wrapper.get('[data-ui="upgrade-include-prerelease"]')
    expect(toggle.attributes('aria-checked')).toBe('true')
    await toggle.trigger('click')
    await flushPromises()
    expect(api.updateChannel).toHaveBeenCalledWith(false)
    expect(toggle.attributes('aria-checked')).toBe('false')
    expect(wrapper.find('[data-ui="upgrade-release-item"]').exists()).toBe(false)
    await toggle.trigger('click')
    await flushPromises()
    expect(api.updateChannel).toHaveBeenLastCalledWith(true)
    expect(toggle.attributes('aria-checked')).toBe('false')
    expect(api.syncReleases).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('同步 GitHub 后展示平台，预检失败时不创建草稿', async () => {
    api.syncReleases.mockResolvedValue(
      catalog([
        {
          ...release(),
          source: 'github',
          assets: JSON.stringify([{ targetTriple: 'linux-x86_64', signatureStatus: 'unknown' }]),
        },
      ]),
    )
    api.preflight.mockResolvedValue(
      success({
        nodes: [],
        blockers: ['缺少制品'],
        targetVersion: '1.0.0',
        currentVersion: '0.9.0',
        compatibility: null,
      }),
    )
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-ui="upgrade-sync"]').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-slot="release-platform"]').text()).toContain('linux-x86_64')
    api.listReleases.mockResolvedValue(catalog([release()]))
    await wrapper.get('[data-ui="upgrade-release-start"]').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-slot="preflight-blocker"]').text()).toContain('缺少制品')
    expect(api.createPlan).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('缺少外层校验文件时禁止上传', async () => {
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    const input = wrapper.get('input[type="file"]')
    Object.defineProperty(input.element, 'files', {
      value: [new File(['archive'], 'veydeck-1.0.0-linux-x86_64.tar.gz')],
    })
    await input.trigger('change')
    expect(wrapper.get('[data-ui="upgrade-upload-submit"]').attributes('disabled')).toBeDefined()
    wrapper.unmount()
  })

  it('完整显示选择的长文件名', async () => {
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    const filename = 'veydeck-0.1.0-alpha.3-custom-build-with-long-release-name-linux-x86_64.tar.gz'
    const input = wrapper.get('input[type="file"]')
    Object.defineProperty(input.element, 'files', {
      value: [
        new File(['signature'], filename + '.sig'),
        new File(['package'], filename),
        new File(['checksum'], filename + '.sha256'),
      ],
    })
    await input.trigger('change')
    expect(wrapper.get('[data-ui="upgrade-file-name"]').text()).toBe(filename)
    expect(wrapper.get('[data-ui="upgrade-upload-submit"]').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })

  it('执行详情归组主控组件并保留完整错误与计划编号', async () => {
    api.listReleases.mockResolvedValue(catalog([release()]))
    const detail = {
      plan: {
        planId: 'plan-with-long-identifier-0123456789abcdef',
        targetVersion: '1.0.0',
        status: 'failed',
      },
      targets: [
        {
          targetId: 'controller',
          targetType: 'controller',
          status: 'succeeded',
          currentVersion: '0.9.0',
          targetVersion: '1.0.0',
        },
        {
          targetId: 'local-agent',
          targetType: 'agent',
          nodeId: 'local',
          status: 'failed',
          currentVersion: '0.9.0',
          targetVersion: '1.0.0',
          errorDetail: '本地 Agent 重启超时，错误详情应完整显示',
        },
        {
          targetId: 'node-agent',
          targetType: 'agent',
          nodeId: 'node-1',
          status: 'pending',
          currentVersion: '0.9.0',
          targetVersion: '1.0.0',
        },
      ],
      events: [],
      nodeNames: { 'node-1': '测试节点' },
    }
    api.createPlan.mockResolvedValue(success(detail))
    api.startPlan.mockResolvedValue(success(detail))
    const wrapper = await mountSettings()
    await wrapper.get('[data-menu-key="upgrade"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-ui="upgrade-release-start"]').trigger('click')
    await flushPromises()
    expect(api.createPlan).not.toHaveBeenCalled()
    const dialog = wrapper.getComponent({ name: 'ApplicationConfirmationDialog' })
    expect(dialog.props('message')).toContain('离线节点')
    dialog.vm.$emit('confirm')
    await flushPromises()
    expect(api.createPlan).toHaveBeenCalledWith({
      component: 'cluster',
      targetVersion: '1.0.0',
      includeOffline: true,
    })
    const host = wrapper.get('[data-host-id="local"]')
    expect(host.findAll('[data-ui="settings-upgrade-component"]')).toHaveLength(2)
    expect(host.text()).toContain('主控服务')
    expect(host.text()).toContain('本地节点 Agent')
    expect(host.get('[data-ui="settings-upgrade-error"]').text()).toBe(
      detail.targets[1]!.errorDetail,
    )
    expect(wrapper.text()).toContain(detail.plan.planId)
    expect(wrapper.get('[data-host-id="node-1"]').text()).toContain('测试节点')
    wrapper.unmount()
  })
})
