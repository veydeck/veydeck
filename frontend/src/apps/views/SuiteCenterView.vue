<script setup lang="ts">
/**
 * @file SuiteCenterView.vue
 * @description Compose 套件中心入口，负责筛选、布局与组合领域组件。
 */

import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type {
  SuiteCatalogItem,
  SuiteInstallTaskResponse,
  SuiteInstanceSummary,
} from '@/api/interface/suites'
import { VeyButton, VeyEmpty, VeySidebar, VeyToolbar, VeyInput, VeySelect } from '@/components/ui'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import { useNodeStore } from '@/stores/node'
import ApplicationDialog from '@/components/layout/ApplicationDialog.vue'
import SuiteStoragePanel from './suite-center/SuiteStoragePanel.vue'
import { suiteRuntimeStatus } from './suite-center/suiteHealth'
import SuiteCard from './suite-center/SuiteCard.vue'
import RefreshButton from '@/components/RefreshButton.vue'
import SuiteChannelNotice from './suite-center/SuiteChannelNotice.vue'
import SuiteDangerDialogs from './suite-center/SuiteDangerDialogs.vue'
import SuiteDetailDialog from './suite-center/SuiteDetailDialog.vue'
import SuiteDockerNotice from './suite-center/SuiteDockerNotice.vue'
import SuiteImportWorkspace from './suite-center/SuiteImportWorkspace.vue'
import { useSuiteCenter } from './suite-center/useSuiteCenter'

type SuiteCategory = string
type SuiteStatusFilter = 'all' | 'available' | 'installed' | 'running' | 'error' | 'update'

interface SuiteCardModel {
  suite: SuiteCatalogItem
  instance?: SuiteInstanceSummary
  task?: SuiteInstallTaskResponse
  failure?: SuiteInstallTaskResponse
  category: SuiteCategory
  status: string
}

const props = defineProps<{ payload?: Record<string, unknown> }>()
const { t } = useI18n()
const nodeStore = useNodeStore()
const {
  docker,
  health,
  refreshHealth,
  checkingHealth,
  healthUpdatedAt,
  healthError,
  onlineEnabled,
  syncOnline,
  syncing,
  refreshedAt,
  toggleOnline,
  upgradeSuite,
  upgrades,
  downloadFor,
  testChannel,
  libraryMode,
  hiddenPrereleaseSuites,
  savingChannel,
  saveChannel,
  cancelInstall,
  catalog,
  currentNodeId,
  currentNodeUnavailable,
  deleteSuite,
  deleteOccupants,
  importSuite,
  installSuite,
  instances,
  isOperating,
  phase,
  pollingErrors,
  refreshSuites,
  refreshing,
  retryInstallPolling,
  runInstanceAction,
  tasksById,
} = useSuiteCenter()

const settingsOpen = ref(false)
const confirmChannel = ref(false)
const activeCategory = ref<SuiteCategory>('all')
const statusFilter = ref<SuiteStatusFilter>('all')
const searchQuery = ref('')
const selectedSuiteId = ref('')
const importing = ref(false)
const navigationLocked = computed(() => importing.value)
const viewMode = ref<'list' | 'import' | 'storage'>('list')
const deleteTarget = ref<SuiteCatalogItem | null>(null)
const deletePackageId = ref<string>()
const uninstallTarget = ref<SuiteCardModel | null>(null)

const taskBySuite = computed(() => {
  const result = new Map<string, SuiteInstallTaskResponse>()
  Object.values(tasksById.value)
    .filter((task) => task.nodeId === currentNodeId.value && !task.isFinished)
    .forEach((task) => result.set(task.suiteId, task))
  return result
})

/** 同一套件只以目标节点最近的任务判断失败状态。 */
const history = computed(() =>
  Object.values(tasksById.value)
    .filter((task) => task.nodeId === currentNodeId.value)
    .sort((a, b) => b.createdAt.localeCompare(a.createdAt) || b.taskId.localeCompare(a.taskId)),
)
const suiteCards = computed<SuiteCardModel[]>(() =>
  catalog.value.map((suite) => {
    const instance = instances.value.find((item) => item.suiteId === suite.suiteId)
    const task = taskBySuite.value.get(suite.suiteId)
    const recent = history.value.find((item) => item.suiteId === suite.suiteId)
    const failure =
      recent?.status === 'failed' && !task && (!instance || instance.status === 'error')
        ? recent
        : undefined
    const observed =
      instance &&
      !libraryMode.value &&
      ['enabled', 'installed', 'disabled'].includes(instance.status)
        ? suiteRuntimeStatus(
            instance,
            docker.available ? health.value[instance.instanceId] : undefined,
          )
        : undefined
    const runtime =
      observed === 'stopped' && instance?.status === 'installed' ? 'installed' : observed
    return {
      failure,
      suite,
      instance,
      task,
      category: resolveCategory(suite),
      status: task?.status ?? runtime ?? instance?.status ?? failure?.status ?? suite.status,
    }
  }),
)

/** 已安装实例以实际项目为准，卸载保留的数据使用目录清单中的关联。 */
const storageCatalog = computed(() => {
  const names = new Map<string, string>()
  const icons = new Map<string, string>()
  for (const { suite, instance } of suiteCards.value) {
    const installed =
      instance && suite.versions.find((item) => item.packageId === instance.packageId)
    for (const project of new Set([suite.composeProjectName, instance?.composeProjectName])) {
      if (!project) continue
      names.set(project, installed?.name || suite.name)
      icons.set(project, installed?.icon || suite.icon)
    }
  }
  return { names, icons }
})

const selectedCard = computed(
  () => suiteCards.value.find((card) => card.suite.suiteId === selectedSuiteId.value) ?? null,
)

const categoryItems = computed(() =>
  [
    'all',
    ...new Set(suiteCards.value.map((card) => card.category).filter((key) => key !== 'all')),
  ].map((key) => ({
    key,
    label: ['all', 'tools', 'other'].includes(key) ? t(`app.suiteCenter.categories.${key}`) : key,
    count:
      key === 'all'
        ? suiteCards.value.length
        : suiteCards.value.filter((card) => card.category === key).length,
  })),
)

const statusOptions = computed(() =>
  (['all', 'available', 'installed', 'running', 'update', 'error'] as SuiteStatusFilter[]).map(
    (value) => ({
      value,
      label:
        value === 'update' ? t('app.suiteCenter.update') : t(`app.suiteCenter.filters.${value}`),
    }),
  ),
)

/** 只在正式通道的目录展示去重后的套件数，避免切换视图时沿用上次结果。 */
const showChannelNotice = computed(
  () => !libraryMode.value && !testChannel.value && hiddenPrereleaseSuites.value > 0,
)

const filteredCards = computed(() => {
  const query = searchQuery.value.trim().toLocaleLowerCase()
  return suiteCards.value.filter((card) => {
    const categoryMatches = activeCategory.value === 'all' || card.category === activeCategory.value
    const searchMatches =
      !query ||
      [card.suite.name, card.suite.suiteId, card.suite.summary].some((value) =>
        value.toLocaleLowerCase().includes(query),
      )
    const statusMatches = matchesStatusFilter(card, statusFilter.value)
    return categoryMatches && searchMatches && statusMatches
  })
})

function resolveCategory(suite: SuiteCatalogItem): SuiteCategory {
  return suite.category?.trim().toLowerCase() || 'other'
}

function matchesStatusFilter(card: SuiteCardModel, filter: SuiteStatusFilter) {
  if (filter === 'all') return true
  if (filter === 'available')
    return !!card.suite.recommendedPackageId && docker.available && !card.instance && !card.task
  if (filter === 'update') return card.suite.hasUpdate
  if (filter === 'installed') return !!card.instance
  if (filter === 'running') return ['healthy', 'active'].includes(card.status)
  return card.status === 'abnormal' || card.instance?.status === 'error' || !!card.failure
}

function statusLabel(status: string) {
  // 包在中心库可用，并不表示当前节点已经满足安装条件。
  if (status === 'available' && !docker.available) return t('app.suiteCenter.notInstalled')
  const knownStatuses = new Set([
    'healthy',
    'abnormal',
    'active',
    'restarting',
    'unobserved',
    'stopped',
    'available',
    'installing',
    'upgrading',
    'installed',
    'enabling',
    'enabled',
    'disabling',
    'disabled',
    'uninstalling',
    'error',
    'queued',
    'running',
    'canceling',
    'failed',
    'canceled',
  ])
  return t(`app.suiteCenter.status.${knownStatuses.has(status) ? status : 'unknown'}`)
}

function statusType(status: string) {
  if (status === 'available' && !docker.available) return 'default' as const
  if (['healthy', 'active', 'enabled'].includes(status)) return 'success' as const
  if (['error', 'failed', 'abnormal'].includes(status)) return 'danger' as const
  if (['installed', 'disabled', 'canceled', 'unobserved', 'stopped'].includes(status))
    return 'default' as const
  if (['canceling', 'uninstalling', 'disabling', 'enabling', 'restarting'].includes(status))
    return 'warning' as const
  return 'primary' as const
}

function nodeName(nodeId: string) {
  return nodeStore.nodes.find((node) => node.id === nodeId)?.name || nodeId
}

function closeDetail() {
  selectedSuiteId.value = ''
}

/** 仅响应当前详情中正在跟踪的安装任务，恢复历史记录或切换套件不会关闭其他窗口。 */
watch(
  () => selectedCard.value?.task,
  (current, previous) => {
    if (
      current ||
      !previous ||
      libraryMode.value ||
      previous.nodeId !== currentNodeId.value ||
      previous.suiteId !== selectedSuiteId.value
    )
      return
    const result = tasksById.value[previous.taskId]
    if (result?.isFinished && result.autoEnable && result.status === 'success') closeDetail()
  },
)

/** 数据视图独立于可安装版本，便于查找卸载保留的数据。 */
function openStorage() {
  closeDetail()
  viewMode.value = 'storage'
  // 数据页的分类始终指向套件目录，即使从本地套件进入。
  if (libraryMode.value) {
    libraryMode.value = false
    catalog.value = []
    void refreshSuites()
  }
}

/** 从数据或导入页直接进入指定分类，清除上一次目录中的搜索条件。 */
function selectCategory(key: SuiteCategory) {
  if (viewMode.value !== 'list') switchLibrary(false)
  activeCategory.value = key
}

const settingsLabel = computed(() =>
  [
    t(testChannel.value ? 'app.suiteCenter.channel' : 'app.suiteCenter.stable'),
    t('app.suiteCenter.channelSettings'),
  ].join(' · '),
)

/** 打开套件导入工作台并关闭可能存在的详情。 */
function openImport() {
  closeDetail()
  viewMode.value = 'import'
}

/** 在未上传时返回套件列表。 */
function closeImport() {
  viewMode.value = 'list'
}

/** 切换视图时重新请求对应目录，普通列表不复用未筛选的管理数据。 */
function switchLibrary(enabled: boolean) {
  if (navigationLocked.value) return
  closeDetail()
  viewMode.value = 'list'
  activeCategory.value = 'all'
  statusFilter.value = 'all'
  searchQuery.value = ''
  if (libraryMode.value !== enabled) {
    libraryMode.value = enabled
    catalog.value = []
    void refreshSuites()
  }
}

/** 每次打开设置都必须重新确认通道影响范围。 */
function openSettings() {
  if (viewMode.value === 'import') closeImport()
  confirmChannel.value = false
  settingsOpen.value = true
}

/** 通道变更需要显式确认，保存后由服务端重新筛选。 */
async function changeChannel() {
  if (!confirmChannel.value) {
    confirmChannel.value = true
    return
  }
  if (await saveChannel(!testChannel.value)) {
    settingsOpen.value = false
    confirmChannel.value = false
  }
}
watch(categoryItems, (items) => {
  if (!items.some((item) => item.key === activeCategory.value)) activeCategory.value = 'all'
})
/** 打开指定版本或整个套件的删除确认。 */
function requestDelete(packageId?: string) {
  deletePackageId.value = packageId
  deleteTarget.value = selectedCard.value?.suite ?? null
  deleteOccupants.value = []
}

async function confirmDelete() {
  if (!deleteTarget.value) return
  if (await deleteSuite(deleteTarget.value, deletePackageId.value)) {
    deleteTarget.value = null
    closeDetail()
  }
}

async function confirmUninstall(removeData: boolean) {
  const target = uninstallTarget.value
  if (!target?.instance) return
  if (await runInstanceAction(target.suite, target.instance, 'uninstall', removeData)) {
    uninstallTarget.value = null
    closeDetail()
  }
}

// 历史通知只定位原实例。实例已删除或用户正在其他页面操作时，保留当前窗口状态。
const canLocateInstance = computed(
  () =>
    viewMode.value === 'list' &&
    !libraryMode.value &&
    !selectedSuiteId.value &&
    !settingsOpen.value,
)
const pendingInstance = ref<string>()
watch(
  () => props.payload,
  (payload) => {
    const id = payload?.subjectId
    pendingInstance.value = undefined
    if (typeof id !== 'string' || !id) return
    if ((payload?.nodeId && payload.nodeId !== currentNodeId.value) || !canLocateInstance.value)
      return
    pendingInstance.value = id
  },
  { immediate: true },
)
watch(
  [pendingInstance, phase, suiteCards],
  () => {
    const id = pendingInstance.value
    if (!id || phase.value === 'loading') return
    pendingInstance.value = undefined
    if (phase.value !== 'ready' || !canLocateInstance.value) return
    const card = suiteCards.value.find((item) => item.instance?.instanceId === id)
    if (card) selectedSuiteId.value = card.suite.suiteId
  },
  { immediate: true },
)

watch(catalog, () => {
  if (
    selectedSuiteId.value &&
    !catalog.value.some((suite) => suite.suiteId === selectedSuiteId.value)
  ) {
    closeDetail()
  }
})
watch(currentNodeId, () => {
  pendingInstance.value = undefined
  closeDetail()
  deleteTarget.value = null
  uninstallTarget.value = null
})
watch(
  () => docker.available,
  (available) => {
    if (!available) uninstallTarget.value = null
  },
)
</script>

<template>
  <div class="suite-center" data-page="suite-center">
    <VeySidebar class="suite-categories" data-slot="category-navigation">
      <div class="suite-categories__title">{{ t('app.suiteCenter.appName') }}</div>
      <div class="suite-categories__list">
        <button
          v-for="mode in [false, true]"
          :key="String(mode)"
          type="button"
          class="suite-category suite-category--page"
          :data-ui="mode ? 'suite-library' : 'suite-catalog'"
          :aria-pressed="viewMode !== 'storage' && libraryMode === mode"
          :class="{ 'is-active': viewMode !== 'storage' && libraryMode === mode }"
          :disabled="navigationLocked"
          @click="switchLibrary(mode)"
        >
          <VeyIcon :name="mode ? 'package' : 'app-library'" :size="16" decorative />
          {{ t(mode ? 'app.suiteCenter.library' : 'app.suiteCenter.catalog') }}
        </button>
        <button
          class="suite-category suite-category--page"
          type="button"
          data-ui="suite-data"
          :class="{ 'is-active': viewMode === 'storage' }"
          :aria-pressed="viewMode === 'storage'"
          :disabled="navigationLocked"
          @click="openStorage"
        >
          <VeyIcon name="database" :size="16" decorative />
          {{ t('app.suiteCenter.data') }}
        </button>
      </div>
      <div class="suite-categories__title">
        {{ t('app.suiteCenter.categoryTitle') }}
      </div>
      <div class="suite-categories__list" role="list" data-ui="suite-category-list">
        <button
          v-for="category in categoryItems"
          :key="category.key"
          type="button"
          class="suite-category"
          :class="{ 'is-active': viewMode !== 'storage' && activeCategory === category.key }"
          :aria-pressed="viewMode !== 'storage' && activeCategory === category.key"
          :disabled="navigationLocked"
          :data-slot="category.key"
          @click="selectCategory(category.key)"
        >
          <span>{{ category.label }}</span>
          <span class="suite-category__count">{{ category.count }}</span>
        </button>
      </div>
      <template #footer
        ><VeyButton
          type="secondary"
          :aria-label="settingsLabel"
          :title="settingsLabel"
          data-ui="suite-channel"
          :disabled="importing"
          @click="openSettings"
        >
          <VeyIcon name="settings" :size="18" decorative /> </VeyButton
      ></template>
    </VeySidebar>

    <main class="suite-main">
      <template v-if="viewMode === 'list'">
        <VeyToolbar class="suite-toolbar" data-ui="suite-toolbar">
          <template #search
            ><VeyInput
              v-model="searchQuery"
              :placeholder="t('app.suiteCenter.searchPlaceholder')"
              :aria-label="t('app.suiteCenter.searchPlaceholder')"
              data-slot="suite-search"
            /> </template
          ><template v-if="!libraryMode" #filters
            ><VeySelect
              v-model="statusFilter"
              :options="statusOptions"
              :aria-label="t('app.suiteCenter.statusFilterLabel')"
              data-slot="suite-status-filter"
            /> </template
          ><template #actions
            ><RefreshButton
              :busy="syncing"
              :disabled="refreshing"
              data-ui="suite-refresh"
              @click="syncOnline()"
            />
            <VeyButton type="primary" data-ui="suite-import" @click="openImport">
              {{ t('common.import') }}
            </VeyButton>
          </template></VeyToolbar
        >

        <div
          v-if="currentNodeUnavailable && !libraryMode"
          class="notice"
          data-ui="node-unavailable"
        >
          {{ t('app.suiteCenter.offlineHint') }}
        </div>
        <SuiteDockerNotice
          v-else-if="!libraryMode && !docker.available && docker.status !== 'checking'"
          class="suite-engine"
          :docker="docker"
        />
        <div
          class="suite-results"
          data-slot="suite-results"
          :aria-busy="refreshing || phase === 'loading'"
        >
          <div
            v-if="phase === 'loading'"
            class="suite-state suite-state--loading"
            data-ui="suite-results-loading"
            role="status"
            :aria-label="t('app.suiteCenter.loading')"
          >
            <span v-for="n in 3" :key="n" />
          </div>
          <div v-else-if="phase === 'error'" class="suite-state" data-ui="suite-load-error">
            <VeyEmpty :description="t('app.suiteCenter.messages.loadFailed')" icon="alert-circle" />
            <VeyButton type="secondary" @click="refreshSuites({ manual: true })">{{
              t('common.retry')
            }}</VeyButton>
          </div>
          <div v-else-if="phase === 'empty'" class="suite-state" data-ui="suite-empty-catalog">
            <SuiteChannelNotice
              v-if="showChannelNotice"
              :suites="hiddenPrereleaseSuites"
              @settings="openSettings"
            />
            <VeyEmpty v-else :description="t('app.suiteCenter.empty')" icon="package" />
          </div>
          <div
            v-else-if="filteredCards.length === 0"
            class="suite-state"
            data-ui="suite-empty-filter"
          >
            <VeyEmpty :description="t('app.suiteCenter.emptyFilter')" icon="search" />
          </div>
          <template v-else>
            <SuiteChannelNotice
              v-if="showChannelNotice"
              compact
              :suites="hiddenPrereleaseSuites"
              @settings="openSettings"
            />
            <div class="suite-grid">
              <SuiteCard
                v-for="card in filteredCards"
                :key="card.suite.suiteId"
                :suite="card.suite"
                :library="libraryMode"
                :failure="card.failure"
                :instance="card.instance"
                :status-label="statusLabel(card.status)"
                :status-type="statusType(card.status)"
                @select="selectedSuiteId = card.suite.suiteId"
              />
            </div>
          </template>
        </div>
      </template>

      <SuiteStoragePanel
        v-else-if="viewMode === 'storage'"
        v-bind="storageCatalog"
        :docker="docker"
        :node-id="currentNodeId"
        :node-name="nodeName(currentNodeId)"
        :offline="currentNodeUnavailable"
      />
      <SuiteImportWorkspace
        v-else
        v-model:busy="importing"
        :upload="importSuite"
        @back="closeImport"
        @complete="refreshSuites()"
      />
    </main>

    <ApplicationDialog
      :visible="settingsOpen"
      :title="t('app.suiteCenter.channelSettings')"
      width="min(28rem,100%)"
      data-ui="suite-settings"
      :style="{ background: 'var(--vdl-bg-panel)', color: 'var(--vdl-text-primary)' }"
      @close="settingsOpen = false"
    >
      <section data-ui="suite-source">
        <strong>{{ t('app.suiteCenter.source') }}</strong>
        <p>
          {{
            t('app.suiteCenter.lastSync', {
              time: refreshedAt
                ? new Date(refreshedAt * 1000).toLocaleString()
                : t('app.suiteCenter.never'),
            })
          }}
        </p>
        <VeyButton
          size="small"
          :disabled="syncing"
          data-ui="suite-source-toggle"
          @click="toggleOnline"
          >{{
            t(onlineEnabled ? 'app.suiteCenter.disableSource' : 'app.suiteCenter.enableSource')
          }}</VeyButton
        >
      </section>
      <strong>{{ t(testChannel ? 'app.suiteCenter.channel' : 'app.suiteCenter.stable') }}</strong>
      <p>{{ t('app.suiteCenter.channelScope') }}</p>
      <p v-if="confirmChannel" role="alert">
        {{ t(testChannel ? 'app.suiteCenter.leaveHint' : 'app.suiteCenter.joinHint') }}
      </p>
      <template #footer>
        <VeyButton type="secondary" @click="settingsOpen = false">{{
          t('common.cancel')
        }}</VeyButton>
        <VeyButton
          type="primary"
          data-ui="suite-change-channel"
          :aria-busy="savingChannel"
          :disabled="savingChannel"
          @click="changeChannel"
          >{{
            t(
              confirmChannel
                ? 'common.confirm'
                : testChannel
                  ? 'app.suiteCenter.leave'
                  : 'app.suiteCenter.join',
            )
          }}</VeyButton
        >
      </template>
    </ApplicationDialog>
    <SuiteDetailDialog
      :docker="docker"
      :upgrade-task="
        selectedCard?.instance ? upgrades[selectedCard.instance.instanceId] : undefined
      "
      :snapshot="selectedCard?.instance ? health[selectedCard.instance.instanceId] : undefined"
      :checking-health="checkingHealth"
      :health-updated-at="healthUpdatedAt"
      :health-error="healthError"
      @refresh-health="refreshHealth(true)"
      :resolve-node="nodeName"
      :library="libraryMode"
      :failure="selectedCard?.failure"
      :node-id="currentNodeId"
      :suite="selectedCard?.suite ?? null"
      :instance="selectedCard?.instance"
      :task="selectedCard?.task"
      :status-label="selectedCard ? statusLabel(selectedCard.status) : ''"
      :status-type="selectedCard ? statusType(selectedCard.status) : 'default'"
      :node-name="nodeName(currentNodeId)"
      :busy="selectedCard ? isOperating(selectedCard.suite.suiteId) : false"
      :node-unavailable="currentNodeUnavailable"
      :polling-error="selectedCard?.task ? pollingErrors[selectedCard.task.taskId] : undefined"
      @close="closeDetail"
      :downloading="!!selectedCard && !!downloadFor(selectedCard.suite.suiteId)"
      @cancel-download="selectedCard && downloadFor(selectedCard.suite.suiteId)?.abort()"
      @upgrade="
        (id) =>
          selectedCard?.instance && upgradeSuite(selectedCard.suite, selectedCard.instance, id)
      "
      @install="
        (packageId, adoptRetainedData, autoEnable) =>
          selectedCard && installSuite(selectedCard.suite, packageId, adoptRetainedData, autoEnable)
      "
      @enable="
        selectedCard?.instance &&
        runInstanceAction(selectedCard.suite, selectedCard.instance, 'enable')
      "
      @disable="
        selectedCard?.instance &&
        runInstanceAction(selectedCard.suite, selectedCard.instance, 'disable')
      "
      @uninstall="uninstallTarget = selectedCard"
      @delete="requestDelete"
      @cancel="cancelInstall"
      @retry="retryInstallPolling"
    />

    <SuiteDangerDialogs
      :resolve-node="nodeName"
      :delete-target="deleteTarget"
      :package-version="
        deleteTarget?.versions.find((item) => item.packageId === deletePackageId)?.version
      "
      :occupants="deleteOccupants"
      :uninstall-suite="uninstallTarget?.suite ?? null"
      :uninstall-instance="uninstallTarget?.instance"
      :busy="
        !!(
          (deleteTarget && isOperating(deleteTarget.suiteId)) ||
          (uninstallTarget && isOperating(uninstallTarget.suite.suiteId))
        )
      "
      @close-delete="deleteTarget = null"
      @confirm-delete="confirmDelete"
      @close-uninstall="uninstallTarget = null"
      @confirm-uninstall="confirmUninstall"
    />
  </div>
</template>

<style scoped>
[data-ui='suite-source'] {
  display: grid;
  grid-template-columns: 1fr auto;
  gap: var(--vdl-space-2);
  align-items: center;
  border-bottom: 1px solid var(--vdl-border-default);
  padding-bottom: var(--vdl-space-4);
  margin-bottom: var(--vdl-space-4);
}
[data-ui='suite-source'] p {
  grid-column: 1/-1;
  margin: 0;
  grid-row: 2;
  font-size: var(--vdl-font-body-sm);
}

.notice {
  padding: var(--vdl-space-3) var(--vdl-space-4) 0;
  font-size: var(--vdl-font-body-sm);
  color: var(--vdl-text-secondary);
}
.suite-center {
  container-type: inline-size;
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  width: 100%;
  height: 100%;
  min-height: 0;
  color: var(--vdl-text-primary);
  background: var(--vdl-bg-canvas);
}

.suite-categories {
  box-sizing: border-box;
  width: clamp(8rem, 20cqi, 13rem);
  display: flex;
  min-height: 0;
  flex-direction: column;
  overflow: hidden;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-4) var(--vdl-space-3);
  margin: var(--vdl-space-3) 0 var(--vdl-space-3) var(--vdl-space-3);
  border-radius: var(--vdl-radius-lg);
}

.suite-categories :deep([data-slot='body']) {
  gap: 0;
}

.suite-categories__title {
  padding: var(--vdl-space-1) var(--vdl-space-3) var(--vdl-space-2);
  font-size: var(--vdl-font-caption);
  line-height: 1.5;
  color: var(--vdl-text-muted);
  font-weight: 600;
}
.suite-categories__list + .suite-categories__title {
  margin-top: var(--vdl-space-4);
  padding-top: var(--vdl-space-4);
  border-top: 1px solid var(--vdl-border-subtle);
}

.suite-categories__list {
  display: grid;
  gap: var(--vdl-space-1);
}

.suite-category {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-2) var(--vdl-space-3) var(--vdl-space-2) var(--vdl-space-4);
  border: 0;
  border-radius: var(--vdl-radius-md);
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-body-sm);
  text-align: left;
  background: transparent;
  cursor: pointer;
}

.suite-category--page {
  justify-content: flex-start;
  gap: var(--vdl-space-2);
}

.suite-category:hover {
  color: var(--vdl-text-primary);
  background: var(--vdl-bg-hover);
}

.suite-category.is-active {
  position: relative;
  font-weight: 600;
  color: var(--vdl-primary);
  background: var(--vdl-bg-active);
}

.suite-category.is-active::before {
  content: '';
  position: absolute;
  inset-block: var(--vdl-space-2);
  inset-inline-start: var(--vdl-space-1);
  width: 3px;
  border-radius: var(--vdl-radius-pill);
  background: var(--vdl-primary);
}

.suite-category:focus-visible {
  outline: 2px solid var(--vdl-primary);
  outline-offset: 1px;
}

.suite-category__count {
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-caption);
}

.suite-main {
  display: flex;
  min-width: 0;
  min-height: 0;
  flex-direction: column;
}

.suite-toolbar,
.suite-engine {
  margin: var(--vdl-space-3) var(--vdl-space-3) 0;
}
.suite-results {
  position: relative;
  min-height: 0;
  flex: 1;
  overflow: auto;
  padding: var(--vdl-space-3);
}

.suite-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(22rem, 100%), 1fr));
  gap: var(--vdl-space-4);
}

.suite-state {
  display: grid;
  place-items: center;
  gap: var(--vdl-space-3);
  height: 100%;
  min-height: 16rem;
}

.suite-state--loading {
  align-content: start;
  justify-items: stretch;
  overflow: hidden;
}
.suite-state--loading span {
  background: var(--vdl-bg-muted);
  border-radius: var(--vdl-radius-md);
  height: 5rem;
  visibility: hidden;
  animation: show-placeholder 0s 300ms forwards;
}
@keyframes show-placeholder {
  to {
    visibility: visible;
  }
}

@container (max-width: 760px) {
  .suite-categories {
    padding: var(--vdl-space-3) var(--vdl-space-2);
  }
  .suite-category {
    padding: var(--vdl-space-2);
    padding-inline-start: var(--vdl-space-3);
    gap: var(--vdl-space-1);
    overflow-wrap: anywhere;
  }
  .suite-grid {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
