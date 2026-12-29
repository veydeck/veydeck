import { defineComponent } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { createI18n } from 'vue-i18n'
import { describe, expect, it } from 'vitest'
import { VeySelect } from '@/components/ui'
import type { SuiteCatalogItem, SuiteInstanceSummary } from '@/api/interface/suites'
import zh from '@/locales/zh'
import SuiteDetailDialog from '../SuiteDetailDialog.vue'
import { suiteDocker } from './suiteDocker'
import SuiteCard from '../SuiteCard.vue'
import i18n from '@/i18n'

/** 用直接插槽容器隔离浮层实现，只验证套件版本选择的领域行为。 */
const Dialog = defineComponent({
  props: ['visible', 'title'],
  template: '<div v-if="visible"><slot /><slot name="footer" /></div>',
})

/** 构造中心库保存两个版本的同一套件。 */
function suite(): SuiteCatalogItem {
  return {
    suiteId: 'example',
    composeProjectName: 'veydeck-example',
    recommendedPackageId: 'package-2.0.0',
    hasUpdate: false,
    version: '2.0.0',
    name: '新版名称',
    summary: '',
    icon: 'package',
    status: 'available',
    checksum: 'v2',
    createdAt: '',
    updatedAt: '',
    instanceCount: 1,
    versions: ['2.0.0', '1.0.0'].map((version) => ({
      packageId: `package-${version}`,
      installable: true,
      prerelease: false,
      nodeIds: [],
      sizeBytes: 10,
      version,
      name: `套件 ${version}`,
      summary: '',
      icon: 'package',
      checksum: version,
      createdAt: '',
      instanceCount: version === '1.0.0' ? 1 : 0,
    })),
  }
}

/** 挂载详情，并使用真实选择组件验证提交参数。 */
function mountDetail(instance?: SuiteInstanceSummary) {
  return mount(SuiteDetailDialog, {
    props: {
      docker: suiteDocker(),
      suite: suite(),
      instance,
      nodeName: '本地节点',
      busy: false,
      nodeUnavailable: false,
      statusLabel: '可用',
      statusType: 'default',
    },
    global: {
      plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
      stubs: { ApplicationDialog: Dialog, AppIcon: true },
    },
  })
}

describe('SuiteDetailDialog', () => {
  it('接管保留数据的失败提示在卡片和详情中随界面语言切换', async () => {
    const failure = {
      taskId: 'install',
      instanceId: 'new',
      nodeId: 'local',
      suiteId: 'example',
      autoEnable: true,
      packageId: 'package-2.0.0',
      version: '2.0.0',
      checksum: 'v2',
      progressPercent: 100,
      status: 'failed',
      currentStep: 'failed',
      isFinished: true,
      cancelRequested: false,
      createdAt: '',
      updatedAt: '',
      errorCode: 'SUITE_RETAINED_DATA_REQUIRES_ADOPTION',
      error: 'Raw adoption error',
    } as const
    const previous = i18n.global.locale.value
    const detail = mountDetail()
    const card = mount(SuiteCard, {
      props: { suite: suite(), failure, statusLabel: '失败', statusType: 'danger' },
      global: { plugins: [i18n], stubs: { AppIcon: true } },
    })
    try {
      await detail.setProps({ failure })
      for (const locale of ['zh', 'en'] as const) {
        i18n.global.locale.value = locale
        await flushPromises()
        const message = i18n.global.t('api.errors.SUITE_RETAINED_DATA_REQUIRES_ADOPTION')
        expect(message).toContain(locale === 'zh' ? '检测到此前保留' : 'Retained suite data')
        expect(detail.get('[data-ui=suite-install-failure]').text()).toBe(message)
        expect(card.get('[role=status]').text()).toBe(message)
        expect(detail.find('[data-ui=suite-adopt-retained-data]').exists()).toBe(true)
      }
    } finally {
      i18n.global.locale.value = previous
      detail.unmount()
      card.unmount()
    }
  })

  it('详情挂载在所属应用内容区，背景使用不透明主题表面', async () => {
    const host = document.createElement('div')
    host.className = 'window-content'
    const other = document.createElement('div')
    other.className = 'window-content'
    document.body.append(host, other)
    const wrapper = mount(SuiteDetailDialog, {
      attachTo: host,
      props: {
        docker: suiteDocker(),
        suite: suite(),
        nodeName: '本地节点',
        busy: false,
        nodeUnavailable: false,
        statusLabel: '可用',
        statusType: 'default',
      },
      global: {
        plugins: [createI18n({ legacy: false, locale: 'zh', messages: { zh } })],
        stubs: { AppIcon: true },
      },
    })
    await flushPromises()
    const dialog = host.querySelector<HTMLElement>('[data-ui="suite-detail-dialog"]')
    expect(dialog).not.toBeNull()
    expect(dialog?.style.background).toBe('var(--vdl-bg-panel)')
    expect(other.querySelector('[data-ui="application-dialog-overlay"]')).toBeNull()
    expect(
      document.body.querySelector(':scope > [data-ui="application-dialog-overlay"]'),
    ).toBeNull()
    wrapper.unmount()
    host.remove()
    other.remove()
  })

  it('默认选择推荐版本，明确选择旧版后提交该包身份', async () => {
    const wrapper = mountDetail()
    const button = wrapper.get('[data-ui="suite-install-action"]')
    expect(button.attributes('disabled')).toBeUndefined()
    expect(wrapper.getComponent(VeySelect).props('modelValue')).toBe('package-2.0.0')
    wrapper.getComponent(VeySelect).vm.$emit('update:modelValue', 'package-1.0.0')
    await wrapper.vm.$nextTick()
    await button.trigger('click')
    expect(wrapper.emitted('install')).toEqual([['package-1.0.0', false, true]])
    wrapper.unmount()
  })

  it('切换节点重新选择推荐版本，所选包消失时要求重新确认', async () => {
    const wrapper = mountDetail()
    wrapper.getComponent(VeySelect).vm.$emit('update:modelValue', 'package-1.0.0')
    await wrapper.setProps({ nodeName: '节点 A' })
    expect(wrapper.getComponent(VeySelect).props('modelValue')).toBe('package-2.0.0')
    wrapper.getComponent(VeySelect).vm.$emit('update:modelValue', 'package-1.0.0')
    wrapper.getComponent(VeySelect).vm.$emit('update:modelValue', 'package-1.0.0')
    await wrapper.vm.$nextTick()
    expect(wrapper.text()).toContain('套件 1.0.0')
    const next = suite()
    next.versions = next.versions.filter((item) => item.version !== '1.0.0')
    await wrapper.setProps({ suite: next })
    expect(wrapper.getComponent(VeySelect).props('modelValue')).toBeNull()
    wrapper.unmount()
  })

  it('已有实例使用绑定版本的展示信息并保持独立卸载目标', async () => {
    const instance: SuiteInstanceSummary = {
      packageId: 'package-1.0.0',
      instanceId: 'instance-local',
      suiteId: 'example',
      version: '1.0.0',
      nodeId: 'local',
      composeProjectName: 'example',
      status: 'installed',
      createdAt: '',
      updatedAt: '',
    }
    const wrapper = mountDetail(instance)
    expect(wrapper.text()).toContain('套件 1.0.0')
    expect(wrapper.find('[data-ui="suite-install-action"]').exists()).toBe(false)
    await wrapper.get('[data-ui="suite-uninstall-action"]').trigger('click')
    expect(wrapper.emitted('uninstall')).toHaveLength(1)
    expect(wrapper.find('[data-ui="suite-delete-version"]').exists()).toBe(false)
    await wrapper.setProps({ library: true })
    const versions = wrapper.findAll('[data-ui="suite-delete-version"]')
    await versions[0]!.trigger('click')
    expect(wrapper.emitted('delete')).toEqual([['package-2.0.0']])
    wrapper.unmount()
  })
})

it('在线升级只列出高版本，确认中断提示后才提交选定包', async () => {
  const wrapper = mountDetail({
    packageId: 'package-1.0.0',
    instanceId: 'test',
    suiteId: 'example',
    version: '1.0.0',
    nodeId: 'local',
    composeProjectName: 'example',
    status: 'enabled',
    createdAt: '',
    updatedAt: '',
  })
  const next = suite()
  next.hasUpdate = true
  Object.assign(next.versions[0]!, { online: true, upgradeable: true })
  await wrapper.setProps({ suite: next })
  expect(wrapper.getComponent(VeySelect).props('options')).toHaveLength(1)
  const button = wrapper.get('[data-ui="suite-upgrade-action"]')
  await button.trigger('click')
  expect(wrapper.emitted('upgrade')).toBeUndefined()
  expect(wrapper.get('[data-ui="suite-upgrade-warning"]').text()).toContain('2.0.0')
  await wrapper.setProps({ docker: suiteDocker('notRunning') })
  expect(button.attributes('disabled')).toBeDefined()
  expect(wrapper.find('[data-ui="suite-upgrade-warning"]').exists()).toBe(false)
  await wrapper.setProps({ docker: suiteDocker() })
  await button.trigger('click')
  expect(wrapper.emitted('upgrade')).toBeUndefined()
  await button.trigger('click')
  expect(wrapper.emitted('upgrade')).toEqual([['package-2.0.0']])
  wrapper.unmount()
})

it('升级执行时不允许再次投递，失联后才能继续确认原任务', async () => {
  const wrapper = mountDetail({
    packageId: 'old',
    instanceId: 'test',
    suiteId: 'example',
    version: '1.0.0',
    nodeId: 'local',
    composeProjectName: 'example',
    status: 'upgrading',
    createdAt: '',
    updatedAt: '',
  })
  const task = {
    taskId: 'upgrade',
    fromVersion: '1.0.0',
    toVersion: '2.0.0',
    startedAt: 1,
    finishedAt: null,
    error: null,
    status: 'running' as const,
  }
  await wrapper.setProps({ upgradeTask: task })
  expect(wrapper.get('[data-ui=suite-upgrade-task]').text()).toContain('2.0.0')
  expect(wrapper.find('[data-ui=suite-resume]').exists()).toBe(false)
  await wrapper.setProps({ upgradeTask: { ...task, status: 'pending' } })
  await wrapper.get('[data-ui=suite-resume]').trigger('click')
  expect(wrapper.emitted('upgrade')).toEqual([[]])
  wrapper.unmount()
})
