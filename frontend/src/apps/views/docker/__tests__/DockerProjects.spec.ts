import { createPinia } from 'pinia'
import { defineComponent, h, nextTick, reactive } from 'vue'
import { createI18n } from 'vue-i18n'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { DockerProjectSummary, DockerProjectTask } from '@/api/interface/docker'
import { VeyActionMenu } from '@/components/ui'
import en from '@/locales/en'
import zh from '@/locales/zh'
import DockerProjects from '../DockerProjects.vue'

const state = vi.hoisted(() => ({
  docker: {} as Record<string, unknown>,
  node: { currentNodeId: 'local' },
  windows: { openWindowWithPayload: vi.fn(), closeWindow: vi.fn() },
  inspect: vi.fn(),
  importFile: vi.fn(),
}))

vi.mock('@/stores/docker', () => ({ useDockerStore: () => state.docker }))
vi.mock('@/stores/node', () => ({ useNodeStore: () => state.node }))
vi.mock('@/stores/window-manager', () => ({ useWindowManagerStore: () => state.windows }))
vi.mock('@/api/modules/docker', () => ({
  dockerApi: {
    forNode: () => ({
      inspectComposeStorage: state.inspect,
      importComposeStorageFile: state.importFile,
    }),
  },
}))
vi.mock('@/stores/confirmation-modal', () => ({
  useConfirmationModalStore: () => ({ showConfirmation: vi.fn() }),
}))

const activeTask = (): DockerProjectTask => ({
  id: 'task-1',
  projectName: 'demo-project',
  operation: 'redeploy',
  status: 'running',
  stage: 'pulling',
  progressPercent: 39,
  progressMode: 'structured',
  progressItems: [
    {
      id: 'pulling:Image nginx',
      phase: 'pulling',
      status: 'working',
      label: 'Image nginx',
      action: 'Pulling',
      currentBytes: null,
      totalBytes: null,
      percent: null,
    },
    {
      id: 'pulling:sha256:abc',
      parentId: 'pulling:Image nginx',
      phase: 'pulling',
      status: 'working',
      label: 'sha256:abc',
      action: 'Downloading',
      currentBytes: 512,
      totalBytes: 1024,
      percent: 50,
    },
  ],
  pullImages: true,
  createdAt: 1,
})

const activeCreateTask = (): DockerProjectTask => ({
  ...activeTask(),
  operation: 'create',
})

const setupStore = (task: DockerProjectTask | null = null) => {
  state.docker = reactive({
    composeProjects: [],
    projectTotal: 0,
    projectPage: 1,
    projectPageSize: 20,
    projectListLoading: false,
    projectListError: '',
    projectMutationLoading: false,
    projectConfiguration: null,
    projectConfigurationError: '',
    projectConfigurationLoading: false,
    projectDeploymentProgress: task,
    projectDeploymentProgressVisible: Boolean(task),
    projectDeploymentProgressError: null,
    fetchComposeProjects: vi.fn().mockResolvedValue(true),
    recoverActiveComposeDeployment: vi.fn().mockResolvedValue(true),
    stopProjectOperationPolling: vi.fn(),
    openProjectDeploymentProgress: vi.fn(() => {
      state.docker.projectDeploymentProgressVisible = true
    }),
    closeProjectDeploymentProgress: vi.fn(() => {
      state.docker.projectDeploymentProgressVisible = false
    }),
    fetchComposeProjectDetail: vi.fn().mockResolvedValue(true),
    clearComposeProjectDetail: vi.fn(),
    clearComposeProjectConfiguration: vi.fn(),
    validateComposeYaml: vi.fn().mockResolvedValue({ valid: true }),
    createComposeProject: vi.fn().mockResolvedValue(false),
    redeployComposeProject: vi.fn().mockResolvedValue(true),
  })
}

const mountView = () =>
  mount(DockerProjects, {
    global: {
      plugins: [createPinia(), createI18n({ legacy: false, locale: 'zh', messages: { zh, en } })],
      stubs: {
        DockerProjectDetailDialog: true,
        MonacoEditor: defineComponent({
          name: 'MonacoEditor',
          props: { modelValue: { type: String, default: '' } },
          emits: ['update:modelValue'],
          setup(_props, { emit }) {
            return () =>
              h('textarea', {
                'data-ui': 'monaco-editor-stub',
                onInput: (event: Event) => {
                  const value = (event.target as HTMLTextAreaElement).value
                  emit('update:modelValue', value)
                },
              })
          },
        }),
      },
    },
  })

/** 模拟文件管理返回已经明确选择的空目录。 */
async function chooseEmptyDirectory(wrapper: ReturnType<typeof mountView>, composeDir: string) {
  state.inspect.mockResolvedValueOnce({
    success: true,
    data: { composeDir, files: [], composeFileRevision: null },
  })
  await wrapper.get('[data-ui="compose-storage-picker"]').trigger('click')
  state.windows.openWindowWithPayload.mock.lastCall?.[1].onDirectorySelected(composeDir)
  await flushPromises()
}

describe('DockerProjects deployment dialogs', () => {
  beforeEach(() => {
    document.body.innerHTML = ''
    setupStore()
  })

  it('响应同一个套件项目的重复定位请求', async () => {
    const wrapper = mountView()
    await wrapper.setProps({ projectRequest: { name: 'demo' } })
    await wrapper.setProps({ projectRequest: { name: 'demo' } })
    expect(state.docker.fetchComposeProjectDetail).toHaveBeenCalledTimes(2)
    expect(state.docker.fetchComposeProjectDetail).toHaveBeenLastCalledWith('demo')
    expect(state.docker.redeployComposeProject).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('在项目列表标明外部部署并只提供详情入口', async () => {
    const project: DockerProjectSummary = {
      name: 'homebox-test',
      createdAt: 100,
      runtimeState: 'running',
      configurationState: 'untracked',
      serviceCount: 1,
      containerStates: { total: 1, running: 1, paused: 0, restarting: 0, exited: 0, other: 0 },
      management: { kind: 'external', readOnly: true, manageVia: 'external' },
      capabilities: {
        canStart: false,
        canStop: false,
        canRestart: false,
        canRedeploy: false,
        canEditConfiguration: false,
        canScale: false,
        canRemove: false,
      },
    }
    state.docker.composeProjects = [project]
    state.docker.projectTotal = 1
    const wrapper = mountView()
    expect(wrapper.get('[data-management-kind="external"]').text()).toBe('外部部署')
    expect(wrapper.getComponent(VeyActionMenu).props('actions')).toHaveLength(1)
    await wrapper.get('button.project-name').trigger('click')
    expect(state.docker.fetchComposeProjectDetail).toHaveBeenCalledWith('homebox-test')
    wrapper.unmount()
  })

  it('重新部署选项展示可点击的拉取镜像文案', async () => {
    const wrapper = mountView()
    ;(wrapper.vm as unknown as { openDeployment: (name: string) => void }).openDeployment(
      'demo-project',
    )
    await nextTick()

    const dialog = document.body.querySelector('[data-ui="project-deployment-dialog"]')
    expect(dialog?.querySelector('.vl-checkbox-label')?.textContent).toContain('部署前拉取最新镜像')
    expect(dialog?.querySelector('input[type="checkbox"]')?.getAttribute('aria-label')).toBe(
      '部署前拉取最新镜像',
    )
    wrapper.unmount()
  })

  it('在内容区创建项目并实时校验 YAML 语法', async () => {
    const wrapper = mountView()
    const vm = wrapper.vm as unknown as {
      openCreate: () => void
    }
    vm.openCreate()
    await nextTick()
    expect(wrapper.find('[data-ui="project-create-view"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="toolbar"]').exists()).toBe(false)
    expect(document.body.querySelector('[data-ui="project-create-dialog"]')).toBeNull()
    expect(wrapper.find('[data-ui="workspace-header-back"]').text()).toBe('返回')
    expect(wrapper.findAll('[data-slot="footer"] button')).toHaveLength(1)
    await wrapper.find('#docker-project-name').setValue('demo')
    expect(wrapper.find('[data-ui="compose-storage-picker"]').text()).toBe('选择存储目录')
    const editor = wrapper.find('[data-ui="monaco-editor-stub"]').element as HTMLTextAreaElement
    const invalidYaml =
      'services:\n  app:\n    image: nginx:latest\n    name: test\n    user: admin\n    asdsdas'
    editor.value = invalidYaml
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await nextTick()

    const createView = wrapper.find('[data-ui="project-create-view"]')
    const syntaxErrorElement = createView.element.querySelector('[data-ui="compose-yaml-error"]')
    const syntaxError = syntaxErrorElement?.textContent ?? ''
    expect(syntaxErrorElement?.tagName).toBe('H4')
    expect(syntaxErrorElement?.querySelector('.vl-alert-icon')).toBeNull()
    expect(syntaxError).toContain('YAML syntax error at line 6, column 12:')
    expect(syntaxError).not.toContain('\n 3 |')
    expect(
      (createView.element.querySelector('[data-ui="project-create-submit"]') as HTMLButtonElement)
        .disabled,
    ).toBe(true)

    const validYaml = 'services:\n  app:\n    image: nginx:latest\n'
    editor.value = validYaml
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await nextTick()

    expect(createView.element.querySelector('[data-ui="compose-yaml-error"]')).toBeNull()
    expect(
      wrapper.get<HTMLButtonElement>('[data-ui="project-create-submit"]').element.disabled,
    ).toBe(true)
    await wrapper.get('[data-ui="compose-storage-picker"]').trigger('click')
    state.windows.closeWindow(state.windows.openWindowWithPayload.mock.lastCall?.[2].instanceId)
    expect(
      wrapper.get<HTMLButtonElement>('[data-ui="project-create-submit"]').element.disabled,
    ).toBe(true)
    await chooseEmptyDirectory(wrapper, '/srv/demo')
    expect(
      (createView.element.querySelector('[data-ui="project-create-submit"]') as HTMLButtonElement)
        .disabled,
    ).toBe(false)
    wrapper.unmount()
  })

  it('从文件管理选定目录后，导入指定配置并提交覆盖版本', async () => {
    state.inspect.mockResolvedValueOnce({
      success: true,
      data: {
        composeDir: '/srv/app',
        files: ['compose.yaml', 'docker-compose.yaml'],
        composeFileRevision: 'original-revision',
      },
    })
    const yaml = 'services:\n  web:\n    image: nginx:latest\n'
    state.importFile.mockResolvedValueOnce({ success: true, data: { composeYaml: yaml } })
    const wrapper = mountView()
    ;(wrapper.vm as unknown as { openCreate: () => void }).openCreate()
    await flushPromises()
    await wrapper.find('#docker-project-name').setValue('example')
    await wrapper.find('[data-ui="compose-storage-picker"]').trigger('click')
    const payload = state.windows.openWindowWithPayload.mock.lastCall?.[1]
    expect(payload.nodeId).toBe('local')
    payload.onDirectorySelected('/srv/app')
    await flushPromises()

    expect(wrapper.find('[data-ui="compose-storage-picker"]').text()).toBe('/srv/app')
    expect(wrapper.find('[data-ui="compose-storage-overwrite"]').text()).toContain(
      '/srv/app/compose.yaml',
    )
    const file = document.body.querySelector<HTMLButtonElement>(
      '[data-ui="compose-storage-import-file"][data-file-name="docker-compose.yaml"]',
    )
    expect(file).not.toBeNull()
    file?.click()
    await flushPromises()
    expect(state.importFile).toHaveBeenCalledWith('/srv/app', 'docker-compose.yaml')
    await wrapper.find('#docker-project-name').setValue('renamed')
    expect(wrapper.find('[data-ui="compose-storage-picker"]').text()).toBe('/srv/app')
    await wrapper.find('[data-ui="project-create-submit"]').trigger('click')
    await flushPromises()
    expect(state.docker.createComposeProject).toHaveBeenCalledWith({
      name: 'renamed',
      composeDir: '/srv/app',
      composeFileRevision: 'original-revision',
      composeYaml: yaml,
    })
    wrapper.unmount()
  })

  it('从创建页返回列表时清理临时表单', async () => {
    const wrapper = mountView()
    ;(wrapper.vm as unknown as { openCreate: () => void }).openCreate()
    await nextTick()

    await wrapper.find('#docker-project-name').setValue('discard-me')
    await wrapper.find('[data-ui="workspace-header-back"]').trigger('click')

    expect(wrapper.find('[data-ui="project-create-view"]').exists()).toBe(false)
    expect(wrapper.find('[data-ui="toolbar"]').exists()).toBe(true)
    ;(wrapper.vm as unknown as { openCreate: () => void }).openCreate()
    await nextTick()
    expect((wrapper.find('#docker-project-name').element as HTMLInputElement).value).toBe('')
    wrapper.unmount()
  })

  it('语义校验期间禁止返回并使用提交时的表单快照', async () => {
    let resolveValidation: ((value: { valid: boolean }) => void) | undefined
    ;(state.docker.validateComposeYaml as ReturnType<typeof vi.fn>).mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveValidation = resolve
        }),
    )
    const wrapper = mountView()
    ;(wrapper.vm as unknown as { openCreate: () => void }).openCreate()
    await nextTick()
    await wrapper.find('#docker-project-name').setValue('snapshot-project')
    await chooseEmptyDirectory(wrapper, '/srv/snapshot-project')
    await wrapper
      .find('[data-ui="monaco-editor-stub"]')
      .setValue('services:\n  app:\n    image: nginx:latest\n')

    await wrapper.find('[data-ui="project-create-submit"]').trigger('click')
    await nextTick()
    expect(wrapper.find('[data-ui="workspace-header-back"]').attributes('disabled')).toBeDefined()
    await wrapper.find('[data-ui="workspace-header-back"]').trigger('click')
    expect(wrapper.find('[data-ui="project-create-view"]').exists()).toBe(true)

    resolveValidation?.({ valid: true })
    await flushPromises()
    expect(state.docker.createComposeProject).toHaveBeenCalledWith({
      name: 'snapshot-project',
      composeDir: '/srv/snapshot-project',
      composeYaml: 'services:\n  app:\n    image: nginx:latest\n',
    })
    wrapper.unmount()
  })

  it('创建提交成功后以内嵌方式展示进度并支持转入后台恢复', async () => {
    const task = activeCreateTask()
    setupStore()
    ;(state.docker.createComposeProject as ReturnType<typeof vi.fn>).mockImplementation(
      async () => {
        state.docker.projectDeploymentProgress = task
        state.docker.projectDeploymentProgressVisible = true
        return true
      },
    )
    const wrapper = mountView()
    ;(wrapper.vm as unknown as { openCreate: () => void }).openCreate()
    await nextTick()

    await wrapper.find('#docker-project-name').setValue('demo-project')
    await chooseEmptyDirectory(wrapper, '/srv/demo-project')
    const editor = wrapper.find('[data-ui="monaco-editor-stub"]')
    await editor.setValue('services:\n  app:\n    image: nginx:latest\n')
    await wrapper.find('[data-ui="project-create-submit"]').trigger('click')
    await nextTick()

    expect(wrapper.find('[data-ui="project-create-progress-view"]').exists()).toBe(true)
    expect(wrapper.find('[data-ui="deployment-project-name"]').text()).toContain('demo-project')
    expect(document.body.querySelector('[data-ui="project-deployment-progress-dialog"]')).toBeNull()

    await wrapper.find('[data-ui="project-create-progress-back"]').trigger('click')
    expect(wrapper.find('[data-ui="toolbar"]').exists()).toBe(true)
    expect(state.docker.closeProjectDeploymentProgress).toHaveBeenCalledOnce()

    await wrapper.find('[data-ui="restore-deployment-progress"]').trigger('click')
    expect(wrapper.find('[data-ui="project-create-progress-view"]').exists()).toBe(true)
    expect(state.docker.openProjectDeploymentProgress).toHaveBeenCalledOnce()
    wrapper.unmount()
  })

  it('修改配置时实时校验 YAML 语法并阻止保存', async () => {
    setupStore()
    state.docker.projectConfiguration = {
      composeYaml: 'services: {}',
      revision: 1,
      state: 'pending',
    }
    const wrapper = mountView()
    const vm = wrapper.vm as unknown as {
      configurationVisible: boolean
    }
    vm.configurationVisible = true
    await nextTick()
    const editor = document.body.querySelector(
      '[data-ui="project-configuration-dialog"] [data-ui="monaco-editor-stub"]',
    ) as HTMLTextAreaElement
    const invalidYaml = 'services:\n  app: ['
    editor.value = invalidYaml
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await nextTick()

    const dialog = document.body.querySelector('[data-ui="project-configuration-dialog"]')
    expect(dialog?.querySelector('[role="dialog"]')).toBeTruthy()
    const syntaxErrorElement = dialog?.querySelector('[data-ui="compose-yaml-error"]')
    expect(syntaxErrorElement?.tagName).toBe('H4')
    expect(syntaxErrorElement?.querySelector('.vl-alert-icon')).toBeNull()
    expect(syntaxErrorElement?.textContent).toBeTruthy()
    expect(
      (dialog?.querySelector('.vl-dialog-footer button:last-child') as HTMLButtonElement).disabled,
    ).toBe(true)

    const validYaml = 'services:\n  app:\n    image: nginx:latest\n'
    editor.value = validYaml
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await nextTick()

    expect(dialog?.querySelector('[data-ui="compose-yaml-error"]')).toBeNull()
    expect(
      (dialog?.querySelector('.vl-dialog-footer button:last-child') as HTMLButtonElement).disabled,
    ).toBe(false)
    wrapper.unmount()
  })

  it('展示结构化镜像进度并自动展开分层任务', async () => {
    const task = activeTask()
    task.stage = 'applying'
    task.progressItems.forEach((item) => {
      item.status = 'done'
    })
    setupStore(task)
    const wrapper = mountView()
    await nextTick()

    expect(document.body.querySelector('[data-ui="deployment-summary"]')?.textContent).toContain(
      'demo-project',
    )
    const identity = document.body.querySelector('[data-ui="deployment-identity"]')
    expect(identity?.textContent).not.toContain('项目')
    expect(identity?.textContent).toContain('重新部署')
    const item = document.body.querySelector('[data-ui="deployment-progress-item"]')
    expect(item?.textContent).toContain('Image nginx')
    expect(item?.querySelector('.deployment-item-state .deployment-bytes')).toBeNull()
    expect(item?.querySelector('.deployment-item-identity span')).toBeNull()
    expect(item?.querySelector('[data-ui="deployment-progress-item-percent"]')?.textContent).toBe(
      '50%',
    )
    expect(item?.textContent).not.toContain('null%')
    expect(
      item?.querySelector('[data-ui="deployment-progress-item-label"]')?.hasAttribute('title'),
    ).toBe(false)

    const layer = document.body.querySelector('[data-ui="deployment-progress-layer"]')
    expect(layer?.textContent).toContain('sha256:abc')
    expect(layer?.textContent).toContain('512 B / 1.0 KiB')
    expect(layer?.querySelector('[data-ui="deployment-progress-layer-percent"]')?.textContent).toBe(
      '50%',
    )
    expect(
      layer?.querySelector('[data-ui="deployment-progress-layer-label"]')?.hasAttribute('title'),
    ).toBe(false)
    expect(
      document.body.querySelectorAll('[data-ui="deployment-stage-track"] .deployment-stage-step')[1]
        ?.classList,
    ).toContain('is-done')
    expect(
      document.body.querySelector('[data-ui="deployment-phase-title"]')?.textContent?.trim(),
    ).toBe('镜像拉取')
    wrapper.unmount()
  })

  it('完成后只保留一个状态文案和一处总体进度', async () => {
    const task = activeTask()
    task.status = 'succeeded'
    task.stage = 'completed'
    task.progressPercent = 100
    task.progressItems.forEach((item) => {
      item.status = 'done'
    })
    setupStore(task)
    const wrapper = mountView()
    await nextTick()

    const meta = document.body.querySelector('.deployment-meta')
    expect(meta?.textContent?.match(/已完成/g)).toHaveLength(1)
    expect(document.body.querySelector('.deployment-percent')).toBeNull()
    expect(
      document.body.querySelector('[data-ui="deployment-overall-progress"]')?.textContent,
    ).toContain('100%')
    expect(document.body.textContent).not.toContain('null%')
    wrapper.unmount()
  })

  it('活动部署允许转入后台并提供恢复进度入口', async () => {
    setupStore(activeTask())
    const wrapper = mountView()
    await nextTick()

    const footerButton = document.body.querySelector(
      '[data-ui="project-deployment-progress-dialog"] .vl-dialog-footer button',
    ) as HTMLButtonElement | null
    expect(footerButton?.disabled).toBe(false)
    expect(footerButton?.textContent).toContain('后台运行')
    footerButton?.click()
    expect(state.docker.closeProjectDeploymentProgress).toHaveBeenCalledOnce()

    state.docker.projectDeploymentProgressVisible = false
    await nextTick()
    const restore = wrapper.find('[data-ui="restore-deployment-progress"]')
    expect(restore.exists()).toBe(true)
    expect(restore.text()).toContain('39%')
    await restore.trigger('click')
    expect(state.docker.openProjectDeploymentProgress).toHaveBeenCalledOnce()
    wrapper.unmount()
  })
})
