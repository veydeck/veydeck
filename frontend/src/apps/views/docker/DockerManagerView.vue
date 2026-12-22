<script setup lang="ts">
/**
 * Docker 管理器主视图 (瘦壳层)
 *
 * 职责：
 * 1. 侧边栏菜单渲染
 * 2. 动态组件切换 (<component :is>)
 * 3. Docker 不可用状态 (使用 DockerInstallConsole 组件)
 * 4. 菜单驱动的数据加载协调 (通知 store 该 fetch/poll 什么)
 *
 * 所有领域数据和业务操作均委托给 useDockerStore()。
 */

import { ref, computed, markRaw, onUnmounted, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useDockerStore } from '@/stores/docker'
import { useNodeStore } from '@/stores/node'
import { useWindowManagerStore } from '@/stores/window-manager'

import { VeyAlert, VeySidebar } from '@/components/ui'
import DockerInitialLoading from './DockerInitialLoading.vue'
import DockerAbout from './DockerAbout.vue'
import { useErrorToast } from '@/composables/useErrorToast'
import DockerOverview from './DockerOverview.vue'
import DockerProjects from './DockerProjects.vue'
import DockerAllContainers from './DockerAllContainers.vue'
import DockerImages from './DockerImages.vue'
import DockerVolumes from './DockerVolumes.vue'
import DockerNetworks from './DockerNetworks.vue'
import DockerInstallConsole from './DockerInstallConsole.vue'
import VeyIcon from '@/components/icons/VeyIcon.vue'

const props = defineProps<{
  windowId?: string
  payload?: Record<string, unknown>
}>()

const { t } = useI18n()
const store = useDockerStore()
const nodeStore = useNodeStore()
const windowStore = useWindowManagerStore()

// ─── Docker 一键安装状态 (由 DockerInstallConsole 同步，用于更新窗口运行时状态) ───
const isInstallingDocker = ref(false)
const realtimeLogsActive = ref(false)
const containerTerminalActive = ref(false)

// ─── 菜单定义 ───
const menuItems = computed(() => [
  {
    key: 'overview',
    label: t('app.docker.menu.overview'),
    icon: 'chart',
    component: markRaw(DockerOverview),
  },
  {
    key: 'projects',
    label: t('app.docker.menu.projects'),
    icon: 'folder',
    component: markRaw(DockerProjects),
  },
  {
    key: 'containers',
    label: t('app.docker.menu.containers'),
    icon: 'package',
    component: markRaw(DockerAllContainers),
  },
  {
    key: 'images',
    label: t('app.docker.menu.images'),
    icon: 'image',
    component: markRaw(DockerImages),
  },
  {
    key: 'volumes',
    label: t('app.docker.menu.volumes'),
    icon: 'disk',
    component: markRaw(DockerVolumes),
  },
  {
    key: 'networks',
    label: t('app.docker.menu.networks'),
    icon: 'network',
    component: markRaw(DockerNetworks),
  },
  {
    key: 'about',
    label: t('app.docker.menu.about'),
    component: markRaw(DockerAbout),
  },
])

const activeMenu = ref('overview')
const projectRequest = ref<{ name: string }>()
const targetNodeId = computed(() => nodeStore.currentNodeId || 'local')
const wrongNode = computed(
  () => !!props.payload?.nodeId && props.payload.nodeId !== targetNodeId.value,
)
const checking = ref(false)
const ready = ref(false)
let request = 0

/** 切换当前激活的菜单项 */
function switchMenu(key: string) {
  if (key !== 'projects') projectRequest.value = undefined
  activeMenu.value = key
  if (key !== 'containers') {
    store.isContainerDetailActive = false
  }
}

/** 从套件详情打开指定项目，已有窗口也响应新的定位请求。 */
watch(
  () => props.payload,
  (value) => {
    if (typeof value?.composeProject === 'string' && value.composeProject) {
      projectRequest.value = { name: value.composeProject }
      switchMenu('projects')
    }
  },
  { immediate: true },
)

/** 当前激活的动态组件 */
const activeComponent = computed(() => {
  return menuItems.value.find((i) => i.key === activeMenu.value)?.component
})

/** 处理容器创建按钮点击。 */
const handleCreateClick = async () => {
  await store.startContainerCreateFlow()
}

/** 更新实时日志活跃状态 */
const updateRealtimeLogsActive = (value: boolean) => {
  realtimeLogsActive.value = value
}

/** 更新容器终端活跃状态 */
const updateContainerTerminalActive = (value: boolean) => {
  containerTerminalActive.value = value
}

// ─── 窗口运行时状态 management ───

/** 更新窗口运行时状态 (安装进行中、日志/终端活跃) */
const updateDockerWindowRuntimeState = () => {
  if (!props.windowId) return
  const busy = isInstallingDocker.value
  const activeSession = realtimeLogsActive.value || containerTerminalActive.value
  const reason = busy
    ? t('app.docker.install.runtimeBusy')
    : containerTerminalActive.value
      ? t('app.docker.install.runtimeTerminalActive')
      : realtimeLogsActive.value
        ? t('app.docker.install.runtimeLogsActive')
        : t('app.docker.install.runtimeOpen')
  windowStore.updateWindowRuntimeState(props.windowId, {
    busy,
    activeSession,
    allowsNodeSwitch: false,
    blockLevel: busy ? 'busy' : activeSession ? 'active' : 'open',
    blockReason: reason,
  })
}

watch(
  [isInstallingDocker, realtimeLogsActive, containerTerminalActive],
  updateDockerWindowRuntimeState,
  { immediate: true },
)

/** 菜单切换和安装、启动、重试成功后共用同一套轮询规则。 */
function activateMenu(initial = false) {
  if (!ready.value || !store.dockerAvailable || wrongNode.value) return
  if (activeMenu.value === 'overview') {
    store.stopContainerStatsPolling()
    if (!initial) {
      void store.refreshOverviewDataIfNeeded().then((state) => {
        if (state === 'cached' && activeMenu.value === 'overview' && ready.value)
          void store.fetchOverviewHistoryAll()
      })
    }
    store.startOverviewPolling()
    store.startHistoryPolling()
  } else {
    store.stopOverviewPolling()
    store.stopHistoryPolling()
    if (activeMenu.value === 'containers') {
      void store.fetchContainers()
      store.startContainerStatsPolling(() => activeMenu.value)
    } else store.stopContainerStatsPolling()
  }
}

/** 保留重新检测时的状态卡，避免旧节点请求在离开窗口后重启轮询。 */
async function initialize() {
  const ticket = ++request
  store.stopAllPolling()
  if (wrongNode.value) return
  checking.value = true
  try {
    await store.initialLoad()
    if (ticket !== request) return
    ready.value = true
    activateMenu(true)
  } catch {
    if (ticket !== request) return
    store.dockerAvailable = false
    store.dockerStatusCode = 'unknown'
    ready.value = true
  } finally {
    if (ticket === request) checking.value = false
  }
}

watch(activeMenu, () => {
  store.isContainerCreateActive = false
  store.containerStep = 'selectImage'
  store.selectedImageId = null
  activateMenu()
})
watch(
  [targetNodeId, wrongNode],
  () => {
    ready.value = false
    void initialize()
  },
  { immediate: true },
)

onUnmounted(() => {
  request++
  ready.value = false
  store.stopAllPolling()
})
/** 请求失败时保留上一次采样状态，避免把一次故障解释为两个错误。 */
const overviewActive = computed(
  () => ready.value && store.dockerAvailable && !wrongNode.value && activeMenu.value === 'overview',
)
const sampleWarning = computed(() => {
  if (!overviewActive.value || store.overviewError || store.overviewCollectedAt == null)
    return undefined
  const usage = store.resourceUsage
  if (!usage || usage.status === 'unavailable') return t('app.docker.overview.sampleUnavailable')
  if (usage.status === 'stale') return t('app.docker.overview.sampleStale')
  if (usage.status === 'partial')
    return t('app.docker.overview.samplePartial', {
      sampled: usage.sampledContainerCount,
      running: usage.runningContainerCount,
    })
  return null
})
useErrorToast(sampleWarning, {
  level: 'warning',
  incident: () => JSON.stringify([targetNodeId.value, store.resourceUsage?.status]),
  immediate: true,
})
useErrorToast(() => (overviewActive.value ? store.overviewError : undefined), {
  incident: () => targetNodeId.value,
  immediate: true,
})
useErrorToast(() => (overviewActive.value ? store.overviewHistoryError : undefined), {
  incident: () =>
    JSON.stringify([
      targetNodeId.value,
      store.overviewHistoryHours,
      store.overviewSelectedContainerIds,
    ]),
  immediate: true,
})
</script>

<template>
  <div class="docker-manager" data-page="docker-manager">
    <VeySidebar class="sidebar" data-ui="docker-sidebar">
      <strong>{{ t('app.docker.appName') }}</strong>
      <nav class="nav">
        <button
          type="button"
          :aria-current="activeMenu === item.key ? 'page' : undefined"
          :data-ui="'docker-nav-' + item.key"
          v-for="item in menuItems"
          :key="item.key"
          :class="['nav-item', { 'nav-item-active': activeMenu === item.key }]"
          @click="switchMenu(item.key)"
        >
          <VeyIcon v-if="item.icon" class="nav-item-icon" :name="item.icon" :size="16" decorative />
          <span class="nav-item-label">{{ item.label }}</span>
        </button>
      </nav>
    </VeySidebar>

    <div class="content-area">
      <VeyAlert v-if="wrongNode" type="error" :title="t('app.docker.nodeMismatch')" />
      <DockerInitialLoading v-else-if="!ready" :loading="checking" />
      <DockerInstallConsole
        v-else-if="!store.dockerAvailable"
        :checking="checking"
        :docker-status-code="store.dockerStatusCode"
        @recheck="initialize"
        @install-state-change="(val) => (isInstallingDocker = val)"
      />
      <component
        v-else
        :is="activeComponent"
        v-bind="activeMenu === 'projects' ? { projectRequest } : {}"
        :containers="store.containers"
        :container-resource-stats="store.containerResourceStats"
        :is-create-active="activeMenu === 'containers' ? store.isContainerCreateActive : false"
        :container-step="store.containerStep"
        :selected-image-id="store.selectedImageId"
        :selected-image-label="store.selectedImageLabel"
        :container-form="store.containerForm"
        :node-id="targetNodeId"
        @action="store.handleContainerAction"
        @create="handleCreateClick"
        @cancel-create="store.cancelContainerCreate"
        @submit-create="store.submitContainerConfig"
        @fetch-container-stats="store.fetchContainerResourceStats"
        @update:container-step="(v: 'selectImage' | 'config') => (store.containerStep = v)"
        @update:selected-image-id="(v: string | null) => (store.selectedImageId = v)"
        @update:container-form="(v: typeof store.containerForm) => (store.containerForm = v)"
        @update:detail-active="(v: boolean) => (store.isContainerDetailActive = v)"
        @logs-active-change="updateRealtimeLogsActive"
        @terminal-active-change="updateContainerTerminalActive"
      />
    </div>
  </div>
</template>

<style scoped>
/* 对话框挂载在桌面根部，长资源名需要在关闭按钮前换行。 */
:global(.docker-resource-dialog) {
  overflow-wrap: anywhere;
}

.docker-manager {
  display: flex;
  height: 100%;
  min-height: 0;
  box-sizing: border-box;
  overflow: hidden;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3);
  container-type: inline-size;
  color: var(--vdl-text-primary);
  background: var(--vdl-bg-canvas);
}
.sidebar {
  display: flex;
  flex-direction: column;
  flex: 0 0 clamp(8rem, 20cqi, 13rem);
  box-sizing: border-box;
  padding: var(--vdl-space-3);
  border-radius: var(--vdl-radius-lg);
  border: 1px solid var(--vdl-border-subtle);
}
.sidebar strong {
  padding: var(--vdl-space-2) var(--vdl-space-3);
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-muted);
}
.nav {
  display: flex;
  flex: 1;
  min-height: 0;
  overflow: auto;
  flex-direction: column;
  gap: var(--vdl-space-1);
}
.nav-item {
  display: flex;
  position: relative;
  align-items: center;
  gap: var(--vdl-space-2);
  padding: var(--vdl-space-2) var(--vdl-space-4);
  border: 0;
  border-radius: var(--vdl-radius-md);
  background: transparent;
  color: inherit;
  cursor: pointer;
  font: inherit;
  text-align: left;
  min-height: 2.5rem;
  flex-shrink: 0;
}
.nav-item:last-child {
  margin-top: auto;
}
.nav-item:hover {
  background: var(--vdl-bg-hover);
}
.nav-item:focus-visible {
  outline: 2px solid var(--vdl-primary);
  outline-offset: -2px;
}
.nav-item-active,
.nav-item-active:hover {
  background: var(--vdl-bg-active);
  color: var(--vdl-primary);
  font-weight: 600;
}
.nav-item-active::before {
  content: '';
  position: absolute;
  left: var(--vdl-space-1);
  top: 22%;
  bottom: 22%;
  width: 3px;
  background: currentColor;
  border-radius: var(--vdl-radius-sm);
}
.content-area {
  position: relative;
  container: docker-content / inline-size;
  flex: 1;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  overflow: auto;
}
@container (max-width:760px) {
  .sidebar {
    padding: var(--vdl-space-2);
  }
  .nav-item {
    padding-inline: var(--vdl-space-3);
  }
}
</style>
