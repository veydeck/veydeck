<script setup lang="ts">
import { useErrorToast } from '@/composables/useErrorToast'
import DockerListEmpty from './DockerListEmpty.vue'
import DockerLoadFailure from './DockerLoadFailure.vue'
import { VeyGlassSurface } from '@/components/ui'
import DockerInitialLoading from './DockerInitialLoading.vue'
import RefreshButton from '@/components/RefreshButton.vue'
/** Docker Compose 项目管理页：查询、配置、部署进度与节点变化均在模块内处理。 */
import { computed, onMounted, onUnmounted, reactive, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { load as parseYaml, YAMLException } from 'js-yaml'
import { useDockerStore } from '@/stores/docker'
import { useNodeStore } from '@/stores/node'
import { useWindowManagerStore } from '@/stores/window-manager'
import { dockerApi } from '@/api/modules/docker'
import { useConfirmationModalStore } from '@/stores/confirmation-modal'
import type * as dockerType from '@/api/interface/docker'
import MonacoEditor from '@/components/editor/MonacoEditor.vue'
import VeyTable, { type VeyTableColumn } from '@/components/ui/VeyTable.vue'
import {
  VeyActionMenu,
  VeyAlert,
  VeyButton,
  VeyCheckbox,
  VeyDialog,
  VeyDrawer,
  VeyFormItem,
  VeyInput,
  VeyPagination,
  VeySelect,
  VeyTag,
} from '@/components/ui'
import DockerProjectDetailDrawer from './DockerProjectDetailDrawer.vue'
import DockerProjectDeploymentProgress from './DockerProjectDeploymentProgress.vue'
import DockerContentWorkspace from './DockerContentWorkspace.vue'

const props = defineProps<{ projectRequest?: { name: string } }>()
const { t } = useI18n()
const store = useDockerStore()
const nodeStore = useNodeStore()
const confirmationStore = useConfirmationModalStore()
const windows = useWindowManagerStore()
const pickerId = `compose-storage-picker-${useId()}`
const createNode = ref('')
const inspection = ref<dockerType.DockerComposeStorageInspection>()
const storageBusy = ref(false)
const importVisible = ref(false)
const importError = ref('')
let storageRequest = 0

const keyword = ref('')
const managementKind = ref<dockerType.DockerProjectManagementKind | ''>('')
const runtimeState = ref<dockerType.DockerProjectRuntimeState | ''>('')
const detailVisible = ref(false)
const detailProjectName = ref('')
const viewMode = ref<'list' | 'create' | 'create-progress'>('list')
const createSubmitting = ref(false)
const createRequestError = ref('')
const createError = ref('')
const configurationVisible = ref(false)
const configurationProjectName = ref('')
const configurationYaml = ref('')
const configurationError = ref('')
const deploymentVisible = ref(false)
const deploymentProjectName = ref('')
const pullImages = ref(false)
const composeExample = 'services:\n  app:\n    image: nginx:latest\n'
const createForm = reactive({
  name: '',
  composeYaml: '',
})

const composeDir = computed(() => inspection.value?.composeDir ?? '')

/** 将异步检查限定在发起请求的节点和当前创建表单。 */
function currentStorageRequest(sequence: number) {
  return (
    sequence === storageRequest &&
    viewMode.value === 'create' &&
    createNode.value === (nodeStore.currentNodeId || 'local')
  )
}

/** 清理目录选择及导入请求，避免晚到的响应更改已切换的表单。 */
function resetCreateStorage() {
  storageRequest++
  windows.closeWindow(pickerId)
  inspection.value = undefined
  storageBusy.value = false
  importVisible.value = false
  importError.value = ''
}

/** 检查用户选中的目录，有候选文件时打开导入提示。 */
async function inspectStorage(path: string) {
  const sequence = ++storageRequest
  storageBusy.value = true
  createError.value = ''
  createRequestError.value = ''
  const result = await dockerApi.forNode(createNode.value).inspectComposeStorage(path)
  if (!currentStorageRequest(sequence)) return
  storageBusy.value = false
  if (!result.success || !result.data) {
    createRequestError.value = result.message || t('common.unknownError')
    return
  }
  inspection.value = result.data
  importError.value = ''
  importVisible.value = result.data.files.length > 0
}

/** 打开一个独立的文件管理选择窗口，绑定创建表单所属节点。 */
function openStoragePicker() {
  const sequence = ++storageRequest
  windows.openWindowWithPayload(
    'file-manager',
    {
      nodeId: createNode.value,
      path: inspection.value?.composeDir,
      onDirectorySelected: (path: string) => {
        if (currentStorageRequest(sequence)) void inspectStorage(path)
      },
    },
    { instanceId: pickerId, title: t('app.docker.projects.create.chooseStorage') },
  )
}

/** 按用户明确选择读取已存在的配置并放入编辑器。 */
async function importStorageFile(fileName: string) {
  const directory = inspection.value?.composeDir
  if (!directory || storageBusy.value) return
  const sequence = ++storageRequest
  storageBusy.value = true
  importError.value = ''
  const result = await dockerApi
    .forNode(createNode.value)
    .importComposeStorageFile(directory, fileName)
  if (!currentStorageRequest(sequence)) return
  storageBusy.value = false
  if (result.success && result.data) {
    updateCreateYaml(result.data.composeYaml)
    importVisible.value = false
  } else {
    importError.value = result.message || t('common.unknownError')
  }
}

const columns = computed<VeyTableColumn[]>(() => [
  { label: t('app.docker.projects.columns.name'), minWidth: 220, slot: 'name' },
  { label: t('app.docker.projects.columns.management'), width: 140, slot: 'management' },
  { label: t('app.docker.projects.columns.status'), width: 130, align: 'center', slot: 'status' },
  {
    label: t('app.docker.projects.columns.services'),
    width: 100,
    align: 'center',
    prop: 'serviceCount',
  },
  {
    label: t('app.docker.projects.columns.runningTotal'),
    width: 140,
    align: 'center',
    slot: 'runningTotal',
  },
  { label: t('app.docker.projects.columns.actions'), width: 110, align: 'center', slot: 'actions' },
])
const managementOptions = computed(() => [
  { label: t('app.docker.projects.filters.allManagement'), value: '' },
  { label: t('app.docker.projects.management.custom'), value: 'custom' },
  { label: t('app.docker.projects.management.suite'), value: 'suite' },
  { label: t('app.docker.projects.management.system'), value: 'system' },
  { label: t('app.docker.projects.management.external'), value: 'external' },
])
const runtimeOptions = computed(() => [
  { label: t('app.docker.projects.filters.allStatus'), value: '' },
  { label: t('app.docker.projects.status.running'), value: 'running' },
  { label: t('app.docker.projects.status.partial'), value: 'partial' },
  { label: t('app.docker.projects.status.stopped'), value: 'stopped' },
  { label: t('app.docker.projects.status.unknown'), value: 'unknown' },
])
const totalPages = computed(() =>
  Math.max(1, Math.ceil(store.projectTotal / store.projectPageSize)),
)
const hasFilters = computed(() =>
  Boolean(keyword.value || managementKind.value || runtimeState.value),
)
const createBusy = computed(() => createSubmitting.value || store.projectMutationLoading)

const loadProjects = (page = store.projectPage) =>
  store.fetchComposeProjects({
    keyword: keyword.value.trim() || undefined,
    managementKind: managementKind.value || undefined,
    runtimeState: runtimeState.value || undefined,
    page,
    pageSize: store.projectPageSize,
  })

/** 使用本地解析器即时检查 YAML 语法；Compose 语义仍由 Agent 校验。 */
const validateYamlSyntax = (value: string) => {
  if (!value.trim()) return ''
  try {
    parseYaml(value)
    return ''
  } catch (error) {
    if (!(error instanceof YAMLException)) return 'Invalid YAML syntax'
    if (!error.mark) return `YAML syntax error: ${error.reason}`
    const line = error.mark.line + 1
    const column = error.mark.column + 1
    return `YAML syntax error at line ${line}, column ${column}: ${error.reason}`
  }
}

const createYamlError = computed(() => validateYamlSyntax(createForm.composeYaml))
const configurationYamlError = computed(() => validateYamlSyntax(configurationYaml.value))

/** 接收创建编辑器内容，并清除已经失效的服务端错误。 */
const updateCreateYaml = (value: string) => {
  createForm.composeYaml = value
  createError.value = ''
  createRequestError.value = ''
}

/** 接收配置编辑器内容，并清除已经失效的服务端错误。 */
const updateConfigurationYaml = (value: string) => {
  configurationYaml.value = value
  configurationError.value = ''
}

const openDetail = async (name: string) => {
  detailProjectName.value = name
  detailVisible.value = true
  await store.fetchComposeProjectDetail(name)
}
/** 复用项目详情抽屉，定位请求不允许触发项目写操作。 */
watch(
  () => props.projectRequest,
  (request) => {
    if (request) void openDetail(request.name)
  },
  { immediate: true },
)
const closeDetail = () => {
  detailVisible.value = false
  detailProjectName.value = ''
  store.clearComposeProjectDetail()
}
const openCreate = () => {
  resetCreateStorage()
  createNode.value = nodeStore.currentNodeId || 'local'
  createError.value = ''
  createRequestError.value = ''
  Object.assign(createForm, {
    name: '',
    composeYaml: '',
  })
  viewMode.value = 'create'
}
/** 放弃当前创建表单并恢复项目列表。 */
const closeCreate = () => {
  if (createBusy.value) return
  resetCreateStorage()
  createError.value = ''
  createRequestError.value = ''
  Object.assign(createForm, {
    name: '',
    composeYaml: '',
  })
  viewMode.value = 'list'
}
const fillComposeExample = async () => {
  if (createForm.composeYaml.trim()) {
    const confirmed = await confirmationStore.showConfirmation(
      t('app.docker.projects.create.exampleConfirm'),
      t('app.docker.projects.create.exampleConfirmTitle'),
      t('app.docker.projects.create.fillExample'),
      t('common.cancel'),
    )
    if (!confirmed) return
  }
  createForm.composeYaml = composeExample
}
const submitCreate = async () => {
  if (createSubmitting.value || storageBusy.value || !composeDir.value) return
  windows.closeWindow(pickerId)
  const sequence = storageRequest
  createError.value = ''
  createRequestError.value = ''
  if (createYamlError.value) return
  const payload = {
    name: createForm.name.trim(),
    composeDir: composeDir.value,
    composeFileRevision: inspection.value?.composeFileRevision ?? undefined,
    composeYaml: createForm.composeYaml,
  }
  createSubmitting.value = true
  try {
    const validation = await store.validateComposeYaml(payload.composeYaml, {
      name: payload.name,
      composeDir: payload.composeDir,
    })
    if (!currentStorageRequest(sequence)) return
    if (!validation) {
      createRequestError.value = store.projectConfigurationError || t('common.unknownError')
      return
    }
    if (!validation.valid) {
      createError.value = validation.error || t('app.docker.projects.configuration.invalid')
      return
    }
    if (!(await store.createComposeProject(payload)) || !currentStorageRequest(sequence)) return
    resetCreateStorage()
    viewMode.value =
      store.projectDeploymentProgress?.operation === 'create' ? 'create-progress' : 'list'
  } finally {
    createSubmitting.value = false
  }
}

/** 打开当前部署进度；创建任务使用内容区，其他任务沿用 Dialog。 */
const openDeploymentProgress = () => {
  if (!store.projectDeploymentProgress) return
  store.openProjectDeploymentProgress()
  if (store.projectDeploymentProgress.operation === 'create') {
    viewMode.value = 'create-progress'
  }
}

/** 将创建任务转入后台或关闭已完成任务，并恢复项目列表。 */
const leaveCreateProgress = () => {
  store.closeProjectDeploymentProgress()
  viewMode.value = 'list'
}

const openConfiguration = async (name: string) => {
  store.clearComposeProjectConfiguration()
  configurationProjectName.value = name
  configurationYaml.value = ''
  configurationError.value = ''
  configurationVisible.value = true
  if (await store.fetchComposeProjectConfiguration(name)) {
    configurationYaml.value = store.projectConfiguration?.composeYaml || ''
  }
}
const closeConfiguration = () => {
  configurationVisible.value = false
  configurationProjectName.value = ''
  configurationYaml.value = ''
  configurationError.value = ''
  store.clearComposeProjectConfiguration()
}
const saveConfiguration = async () => {
  if (!store.projectConfiguration) return
  configurationError.value = ''
  if (configurationYamlError.value) return
  const validation = await store.validateComposeYaml(configurationYaml.value, {
    projectName: configurationProjectName.value,
  })
  if (!validation) return
  if (!validation.valid) {
    configurationError.value = validation.error || t('app.docker.projects.configuration.invalid')
    return
  }
  const saved = await store.saveComposeProjectConfiguration(
    configurationProjectName.value,
    configurationYaml.value,
    store.projectConfiguration.revision,
  )
  if (saved) {
    closeConfiguration()
    await loadProjects()
  }
}

const openDeployment = (name: string) => {
  deploymentProjectName.value = name
  pullImages.value = false
  deploymentVisible.value = true
}
const submitDeployment = async () => {
  if (await store.redeployComposeProject(deploymentProjectName.value, pullImages.value)) {
    deploymentVisible.value = false
  }
}
const removeProject = async (name: string) => {
  const confirmed = await confirmationStore.showConfirmation(
    t('app.docker.projects.remove.confirm', { name }),
    t('app.docker.projects.remove.title'),
    t('common.delete'),
    t('common.cancel'),
  )
  if (confirmed) await store.removeComposeProject(name)
}

const rowActions = (project: dockerType.DockerProjectSummary) => {
  const actions: Array<{
    label: string
    handler: () => void
    disabled?: boolean
    className?: string
  }> = [{ label: t('app.docker.projects.actions.detail'), handler: () => openDetail(project.name) }]
  if (project.management.readOnly) return actions
  actions.push(
    {
      label: t('common.start'),
      handler: async () => {
        await store.runComposeProjectLifecycle(project.name, 'start')
      },
      disabled: !project.capabilities.canStart,
    },
    {
      label: t('common.stop'),
      handler: async () => {
        await store.runComposeProjectLifecycle(project.name, 'stop')
      },
      disabled: !project.capabilities.canStop,
    },
    {
      label: t('common.restart'),
      handler: async () => {
        await store.runComposeProjectLifecycle(project.name, 'restart')
      },
      disabled: !project.capabilities.canRestart,
    },
    {
      label: t('app.docker.projects.actions.editCompose'),
      handler: () => openConfiguration(project.name),
      disabled: !project.capabilities.canEditConfiguration,
    },
    {
      label: t('app.docker.projects.actions.redeploy'),
      handler: () => openDeployment(project.name),
      disabled: !project.capabilities.canRedeploy,
    },
    {
      label: t('common.delete'),
      handler: () => removeProject(project.name),
      disabled: !project.capabilities.canRemove,
      className: 'btn-delete',
    },
  )
  return actions
}

const statusTagType = (state: dockerType.DockerProjectRuntimeState) => {
  if (state === 'running') return 'success'
  if (state === 'partial') return 'warning'
  if (state === 'stopped') return 'info'
  return 'default'
}
const handleVisibility = () => {
  if (document.hidden) {
    store.stopProjectOperationPolling()
  } else {
    void store.recoverActiveComposeDeployment()
  }
}

watch([keyword, managementKind, runtimeState], () => void loadProjects(1))
watch(
  [() => store.projectDeploymentProgress, () => store.projectDeploymentProgressVisible],
  ([progress, visible]) => {
    if (!progress && viewMode.value === 'create-progress') {
      viewMode.value = 'list'
      return
    }
    if (progress?.operation === 'create' && visible && viewMode.value === 'list') {
      viewMode.value = 'create-progress'
    }
  },
  { immediate: true },
)
watch(
  () => nodeStore.currentNodeId,
  () => {
    resetCreateStorage()
    if (viewMode.value === 'create') viewMode.value = 'list'
    closeDetail()
    closeConfiguration()
    void Promise.all([loadProjects(1), store.recoverActiveComposeDeployment()])
  },
)
onMounted(() => {
  void Promise.all([loadProjects(1), store.recoverActiveComposeDeployment()])
  document.addEventListener('visibilitychange', handleVisibility)
})
onUnmounted(() => {
  resetCreateStorage()
  document.removeEventListener('visibilitychange', handleVisibility)
})
useErrorToast(() => store.projectListError, {
  title: () =>
    store.projectListLoadedAt ? t('app.docker.projects.refreshFailed') : t('app.docker.readFailed'),
})
useErrorToast(() => createRequestError.value)
useErrorToast(() => importError.value)
useErrorToast(() => (configurationVisible.value ? store.projectConfigurationError : null))
useErrorToast(() => store.projectDeploymentProgressError, {
  title: () => t('app.docker.projects.deploymentProgress.refreshFailed'),
  level: 'warning',
  incident: () => store.projectDeploymentProgress?.id || 'recover',
})
</script>

<template>
  <div class="project-page" data-page="docker-projects">
    <template v-if="viewMode === 'list'">
      <VeyGlassSurface profile="control" class="list-toolbar" data-ui="toolbar">
        <div class="toolbar-filters" data-slot="filters">
          <VeyInput
            class="search-input"
            id="docker-project-search"
            v-model="keyword"
            name="dockerProjectSearch"
            :placeholder="t('app.docker.projects.filters.searchPlaceholder')"
          />
          <VeySelect
            class="filter-select"
            id="docker-project-management-filter"
            v-model="managementKind"
            name="dockerProjectManagementFilter"
            :options="managementOptions"
          />
          <VeySelect
            class="filter-select"
            id="docker-project-status-filter"
            v-model="runtimeState"
            name="dockerProjectStatusFilter"
            :options="runtimeOptions"
          />
        </div>
        <div class="toolbar-actions" data-slot="actions">
          <VeyButton
            v-if="store.projectDeploymentProgress && !store.projectDeploymentProgressVisible"
            type="info"
            size="small"
            data-ui="restore-deployment-progress"
            @click="openDeploymentProgress"
          >
            {{
              t('app.docker.projects.deploymentProgress.restore', {
                percent: store.projectDeploymentProgress.progressPercent,
              })
            }}
          </VeyButton>
          <RefreshButton
            :busy="store.projectListLoading"
            @click="loadProjects()"
            data-ui="refresh-projects"
          />
          <VeyButton type="primary" data-ui="project-create-button" @click="openCreate">
            {{ t('app.docker.projects.actions.create') }}
          </VeyButton>
        </div>
      </VeyGlassSurface>

      <div class="project-content" data-slot="content">
        <DockerLoadFailure
          v-if="
            store.projectListError && !store.projectListLoadedAt && !store.composeProjects.length
          "
          @retry="loadProjects()"
          :label="t('app.docker.projects.loadFailed')"
        />
        <VeyTable
          v-if="store.composeProjects.length"
          :data="store.composeProjects"
          :columns="columns"
          border
          data-ui="table"
        >
          <template #name="{ row }: { row: dockerType.DockerProjectSummary }">
            <button class="project-name" type="button" @click="openDetail(row.name)">
              {{ row.name }}
            </button>
          </template>
          <template #management="{ row }: { row: dockerType.DockerProjectSummary }">
            <VeyTag
              :type="
                row.management.kind === 'suite' || row.management.kind === 'system'
                  ? 'primary'
                  : 'default'
              "
              :data-management-kind="row.management.kind"
            >
              {{ t(`app.docker.projects.management.${row.management.kind}`) }}
            </VeyTag>
          </template>
          <template #status="{ row }: { row: dockerType.DockerProjectSummary }">
            <VeyTag :type="statusTagType(row.runtimeState)">
              {{ t(`app.docker.projects.status.${row.runtimeState}`) }}
            </VeyTag>
          </template>
          <template #runningTotal="{ row }: { row: dockerType.DockerProjectSummary }">
            {{ row.containerStates.running }}/{{ row.containerStates.total }}
          </template>
          <template #actions="{ row }: { row: dockerType.DockerProjectSummary }">
            <VeyActionMenu
              :label="t('app.docker.projects.actions.menu')"
              :actions="rowActions(row)"
            />
          </template>
        </VeyTable>
        <DockerListEmpty
          v-else-if="
            (!store.projectListLoading || !!store.projectListLoadedAt) &&
            (!store.projectListError || !!store.projectListLoadedAt)
          "
          :description="
            hasFilters ? t('app.docker.projects.filteredEmpty') : t('app.docker.projects.empty')
          "
        />
        <DockerInitialLoading :loading="store.projectListLoading && !store.projectListLoadedAt" />
      </div>
      <div
        v-if="store.projectTotal > store.projectPageSize"
        class="project-pagination"
        data-ui="pagination"
      >
        <VeyPagination
          :current-page="store.projectPage"
          :total-pages="totalPages"
          @page-change="loadProjects"
        />
      </div>
    </template>

    <DockerContentWorkspace
      v-else-if="viewMode === 'create'"
      :title="t('app.docker.projects.create.title')"
      :back-label="t('common.back')"
      :back-disabled="createBusy"
      return-focus-selector="[data-ui='project-create-button']"
      data-ui="project-create-view"
      @back="closeCreate"
    >
      <div class="project-form">
        <VeyFormItem
          :label="t('app.docker.projects.create.name')"
          for="docker-project-name"
          required
        >
          <VeyInput id="docker-project-name" v-model="createForm.name" name="projectName" />
        </VeyFormItem>
        <VeyFormItem
          :label="t('app.docker.projects.create.storageDirectory')"
          for="docker-project-storage"
          required
        >
          <div class="storage-picker" data-ui="compose-storage">
            <VeyButton
              id="docker-project-storage"
              type="secondary"
              :disabled="createBusy || storageBusy"
              :aria-label="t('app.docker.projects.create.chooseStorage')"
              class="storage-picker-button"
              data-ui="compose-storage-picker"
              @click="openStoragePicker"
              ><span class="storage-path">{{
                composeDir || t('app.docker.projects.create.chooseStorage')
              }}</span></VeyButton
            >
          </div>
        </VeyFormItem>
        <VeyAlert
          v-if="inspection?.composeFileRevision"
          type="warning"
          :title="
            t('app.docker.projects.create.overwriteStorage', { path: `${composeDir}/compose.yaml` })
          "
          data-ui="compose-storage-overwrite"
        />
        <div class="compose-field" data-ui="compose-configuration-field">
          <div class="compose-field-header">
            <div id="docker-project-compose-label" class="compose-field-label">
              <span class="required-mark" aria-hidden="true">*</span>
              {{ t('app.docker.projects.create.compose') }}
            </div>
            <VeyButton
              type="secondary"
              size="small"
              data-ui="fill-compose-example"
              @click="fillComposeExample"
            >
              {{ t('app.docker.projects.create.fillExample') }}
            </VeyButton>
          </div>
          <div class="compose-editor" data-ui="compose-editor">
            <MonacoEditor
              id="docker-project-compose"
              :model-value="createForm.composeYaml"
              name="composeYaml"
              language="yaml"
              :minimap="false"
              aria-labelledby="docker-project-compose-label"
              @update:model-value="updateCreateYaml"
            />
          </div>
          <h4
            v-if="createYamlError || createError"
            class="compose-yaml-error"
            role="alert"
            data-ui="compose-yaml-error"
          >
            {{ createYamlError || createError }}
          </h4>
        </div>
      </div>
      <template #footer>
        <VeyButton
          type="primary"
          :aria-busy="createBusy"
          :disabled="Boolean(createYamlError) || createBusy || storageBusy || !composeDir"
          data-ui="project-create-submit"
          @click="submitCreate"
        >
          {{ t('app.docker.projects.actions.submit') }}
        </VeyButton>
      </template>
    </DockerContentWorkspace>

    <DockerContentWorkspace
      v-else-if="store.projectDeploymentProgress"
      :title="t('app.docker.projects.deploymentProgress.title')"
      return-focus-selector="[data-ui='restore-deployment-progress']"
      data-ui="project-create-progress-view"
    >
      <DockerProjectDeploymentProgress :task="store.projectDeploymentProgress" />
      <template #footer>
        <VeyButton data-ui="project-create-progress-back" @click="leaveCreateProgress">
          {{
            store.projectDeploymentProgress.status === 'queued' ||
            store.projectDeploymentProgress.status === 'running'
              ? t('app.docker.projects.deploymentProgress.background')
              : t('app.docker.projects.actions.backToList')
          }}
        </VeyButton>
      </template>
    </DockerContentWorkspace>

    <VeyDialog
      :visible="importVisible"
      :title="t('app.docker.projects.create.importTitle')"
      width="520px"
      data-ui="compose-storage-import"
      @close="!storageBusy && (importVisible = false)"
    >
      <div class="dialog-content" data-slot="body">
        <p>{{ t('app.docker.projects.create.importDescription') }}</p>
        <VeyAlert
          v-if="createForm.composeYaml.trim()"
          type="warning"
          :title="t('app.docker.projects.create.importReplace')"
        />

        <VeyButton
          v-for="file in inspection?.files"
          :key="file"
          :disabled="storageBusy"
          :data-file-name="file"
          data-ui="compose-storage-import-file"
          @click="importStorageFile(file)"
          >{{ file }}</VeyButton
        >
      </div>
      <template #footer>
        <VeyButton :disabled="storageBusy" @click="importVisible = false">
          {{ t('app.docker.projects.create.skipImport') }}
        </VeyButton>
      </template>
    </VeyDialog>

    <DockerProjectDetailDrawer
      v-model="detailVisible"
      :project-name="detailProjectName"
      @close="closeDetail"
      @configure="openConfiguration"
      @redeploy="openDeployment"
    />

    <VeyDrawer
      v-model="configurationVisible"
      :title="t('app.docker.projects.configuration.title', { name: configurationProjectName })"
      width="820px"
      data-ui="project-configuration-drawer"
      @close="closeConfiguration"
    >
      <div class="configuration-content" data-slot="body">
        <DockerLoadFailure
          v-if="store.projectConfigurationError && !store.projectConfiguration"
          @retry="openConfiguration(configurationProjectName)"
        />
        <VeyAlert
          type="info"
          :title="t('app.docker.projects.configuration.saveOnlyTitle')"
          :description="t('app.docker.projects.configuration.saveOnlyDescription')"
          show-icon
        />
        <div
          v-if="store.projectConfiguration"
          class="configuration-compose-field"
          data-ui="compose-configuration-field"
        >
          <div class="compose-editor configuration-editor" data-ui="compose-editor">
            <MonacoEditor
              :model-value="configurationYaml"
              language="yaml"
              :minimap="false"
              :aria-label="t('app.docker.projects.configuration.editorLabel')"
              @update:model-value="updateConfigurationYaml"
            />
          </div>
          <h4
            v-if="configurationYamlError || configurationError"
            class="compose-yaml-error"
            role="alert"
            data-ui="compose-yaml-error"
          >
            {{ configurationYamlError || configurationError }}
          </h4>
        </div>
        <DockerInitialLoading
          :loading="store.projectConfigurationLoading && !store.projectConfiguration"
        />
      </div>
      <template #footer>
        <VeyButton @click="closeConfiguration">{{ t('common.cancel') }}</VeyButton>
        <VeyButton
          type="primary"
          :aria-busy="store.projectMutationLoading"
          :disabled="
            store.projectMutationLoading ||
            !store.projectConfiguration ||
            Boolean(configurationYamlError)
          "
          @click="saveConfiguration"
          >{{ t('common.save') }}</VeyButton
        >
      </template>
    </VeyDrawer>

    <VeyDialog
      :visible="deploymentVisible"
      :title="t('app.docker.projects.deployment.title')"
      width="520px"
      data-ui="project-deployment-dialog"
      @close="deploymentVisible = false"
    >
      <div class="dialog-content" data-slot="body">
        <VeyAlert
          type="warning"
          :title="t('app.docker.projects.deployment.recreateTitle')"
          :description="t('app.docker.projects.deployment.recreateDescription')"
          show-icon
        />
        <VeyCheckbox
          id="docker-project-pull-images"
          v-model="pullImages"
          name="pullImages"
          :aria-label="t('app.docker.projects.deployment.pullImages')"
          >{{ t('app.docker.projects.deployment.pullImages') }}</VeyCheckbox
        >
      </div>
      <template #footer>
        <VeyButton @click="deploymentVisible = false">{{ t('common.cancel') }}</VeyButton>
        <VeyButton
          type="warning"
          :aria-busy="store.projectMutationLoading"
          @click="submitDeployment"
          :disabled="store.projectMutationLoading"
          >{{ t('app.docker.projects.actions.redeploy') }}</VeyButton
        >
      </template>
    </VeyDialog>

    <VeyDialog
      :visible="
        Boolean(store.projectDeploymentProgress) &&
        store.projectDeploymentProgressVisible &&
        store.projectDeploymentProgress?.operation !== 'create'
      "
      :title="t('app.docker.projects.deploymentProgress.title')"
      width="760px"
      :close-on-click-overlay="false"
      data-ui="project-deployment-progress-dialog"
      @close="store.closeProjectDeploymentProgress"
    >
      <DockerProjectDeploymentProgress
        v-if="store.projectDeploymentProgress"
        :task="store.projectDeploymentProgress"
        data-slot="body"
      />
      <template #footer>
        <VeyButton @click="store.closeProjectDeploymentProgress">{{
          store.projectDeploymentProgress?.status === 'queued' ||
          store.projectDeploymentProgress?.status === 'running'
            ? t('app.docker.projects.deploymentProgress.background')
            : t('common.close')
        }}</VeyButton>
      </template>
    </VeyDialog>
  </div>
</template>

<style scoped src="./docker-list-toolbar.css"></style>
<style scoped>
.storage-picker,
.storage-picker-button {
  width: 100%;
  min-width: 0;
}
.storage-picker-button {
  justify-content: flex-start;
  text-align: start;
}
.storage-path {
  overflow-wrap: anywhere;
  white-space: normal;
}

.project-page {
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
}
.project-content,
.configuration-content {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow: auto;
}
.project-name {
  display: block;
  padding: 0;
  border: 0;
  color: var(--vdl-text-link);
  background: transparent;
  cursor: pointer;
  font: inherit;
  font-weight: var(--vdl-font-weight-medium);
}
.project-pagination {
  display: flex;
  justify-content: flex-end;
  flex-shrink: 0;
}
.project-form,
.configuration-content,
.dialog-content {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-4);
}
:deep([data-ui='project-deployment-progress-dialog'] .vl-dialog-body) {
  scrollbar-gutter: stable;
}
.compose-editor {
  height: 360px;
  min-height: 240px;
  overflow: hidden;
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
}
.compose-field,
.configuration-compose-field,
.compose-field-header {
  display: flex;
}
.compose-field,
.configuration-compose-field {
  flex-direction: column;
  gap: var(--vdl-space-2);
}
.compose-field-header {
  align-items: center;
  gap: var(--vdl-space-2);
}
.compose-field-label {
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-body-sm);
  font-weight: var(--vdl-font-weight-medium);
}
.compose-yaml-error {
  margin: 0;
  color: var(--vdl-danger);
  font-size: var(--vdl-font-caption);
  font-weight: 500;
  line-height: 1.4;
  overflow-wrap: anywhere;
}
.required-mark {
  color: var(--vdl-danger);
}
</style>
