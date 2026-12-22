<script setup lang="ts">
import { VeyGlassSurface } from '@/components/ui'
import DockerInitialLoading from './DockerInitialLoading.vue'
/**
 * @file DockerImages.vue
 * @description Docker 镜像模块外壳，通过 Tab 切换本地镜像、仓库获取和批量分发。
 */

import { watch, onBeforeUnmount, ref, computed, defineAsyncComponent } from 'vue'
import { useI18n } from 'vue-i18n'
import DockerLoadFailure from './DockerLoadFailure.vue'
import { useErrorToast } from '@/composables/useErrorToast'
import { useDockerStore } from '@/stores/docker'
import { useNodeStore } from '@/stores/node'
import { useToastStore } from '@/stores/toast'
import { dockerApi } from '@/api/modules/docker'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import {
  VeyAlert,
  VeyButton,
  VeyDialog,
  VeyFormItem,
  VeyInput,
  VeySwitch,
  VeyTabs,
} from '@/components/ui'

const { t } = useI18n()
const store = useDockerStore()
const nodeStore = useNodeStore()
const toastStore = useToastStore()
const activeTab = ref<'local' | 'registry' | 'distribute'>('local')
const settingsVisible = ref(false)
const settingsLoading = ref(false)
const settingsSaving = ref(false)
const settingsError = ref('')
const settingsLoadError = ref('')
let settingsRequest = 0
useErrorToast(() => settingsLoadError.value)
watch(
  () => nodeStore.currentNodeId,
  () => {
    settingsRequest++
    settingsVisible.value = false
    settingsSaving.value = false
    settingsLoading.value = false
  },
)
onBeforeUnmount(() => {
  settingsRequest++
})
const registryMirrorsText = ref('')
const proxy = ref('')
const proxyEnabled = ref(false)
const settingsTab = ref<'registry' | 'proxy'>('registry')

// ─── Tab 配置 ───
const tabOptions = computed(() => [
  { label: t('app.docker.images.tabs.local', { count: store.imagesList.length }), name: 'local' },
  { label: t('app.docker.images.tabs.registry'), name: 'registry' },
  { label: t('app.docker.images.tabs.distribute'), name: 'distribute' },
])
const settingsTabOptions = computed(() => [
  { label: t('app.docker.images.settings.tabs.registry'), name: 'registry' },
  { label: t('app.docker.images.settings.tabs.proxy'), name: 'proxy' },
])

// ─── 动态异步导入子组件 ───
const DockerImageList = defineAsyncComponent(() => import('./DockerImageList.vue'))
const DockerImageRegistry = defineAsyncComponent(() => import('./DockerImageRegistry.vue'))
const DockerImageDistribute = defineAsyncComponent(() => import('./DockerImageDistribute.vue'))

/** 打开并读取当前节点的 Docker daemon 设置。 */
async function openSettings() {
  const request = ++settingsRequest
  settingsLoadError.value = ''
  settingsVisible.value = true
  settingsLoading.value = true
  settingsError.value = ''
  settingsTab.value = 'registry'
  try {
    const response = await dockerApi.forNode(nodeStore.currentNodeId).fetchDaemonSettings()
    if (request !== settingsRequest) return
    if (response.success && response.data) {
      registryMirrorsText.value = response.data.registryMirrors.join('\n')
      proxy.value = response.data.proxy
      proxyEnabled.value = response.data.proxyEnabled === true
    } else {
      settingsLoadError.value = response.message || t('app.docker.images.settings.loadFailed')
    }
  } catch {
    if (request === settingsRequest)
      settingsLoadError.value = t('app.docker.images.settings.loadFailed')
  } finally {
    if (request === settingsRequest) settingsLoading.value = false
  }
}

/** 保存设置并由当前节点 Agent 重启 Docker 使其生效。 */
async function saveSettings() {
  settingsError.value = ''
  const normalizedProxy = proxy.value.trim()
  if (proxyEnabled.value && !normalizedProxy) {
    settingsTab.value = 'proxy'
    settingsError.value = t('app.docker.images.settings.proxyRequired')
    return
  }
  if (proxyEnabled.value && !isValidProxyUrl(normalizedProxy)) {
    settingsTab.value = 'proxy'
    settingsError.value = t('app.docker.images.settings.proxyInvalid')
    return
  }

  const request = ++settingsRequest
  settingsSaving.value = true
  try {
    const registryMirrors = Array.from(
      new Set(
        registryMirrorsText.value
          .split('\n')
          .map((value) => value.trim())
          .filter(Boolean),
      ),
    )
    const response = await dockerApi.forNode(nodeStore.currentNodeId).updateDaemonSettings({
      registryMirrors,
      proxy: normalizedProxy,
      proxyEnabled: proxyEnabled.value,
    })
    if (request !== settingsRequest) return
    if (response.success) {
      settingsVisible.value = false
      toastStore.success(t('app.docker.images.settings.saveSuccess'))
    } else {
      toastStore.error(response.message || t('app.docker.images.settings.saveFailed'))
    }
  } catch {
    if (request === settingsRequest) toastStore.error(t('app.docker.images.settings.saveFailed'))
  } finally {
    if (request === settingsRequest) settingsSaving.value = false
  }
}

/** 校验 Docker 代理地址是否满足协议、主机和显式端口要求。 */
function isValidProxyUrl(value: string): boolean {
  try {
    const url = new URL(value)
    return (
      (url.protocol === 'http:' || url.protocol === 'https:') &&
      Boolean(url.hostname) &&
      Boolean(url.port) &&
      (url.pathname === '' || url.pathname === '/') &&
      !url.search &&
      !url.hash
    )
  } catch {
    return false
  }
}

function closeSettings() {
  if (settingsSaving.value) return
  settingsRequest++
  settingsVisible.value = false
}
</script>

<template>
  <div class="docker-images" data-page="docker-images">
    <div class="docker-card">
      <VeyGlassSurface profile="control" class="images-toolbar" data-ui="images-toolbar">
        <VeyTabs v-model="activeTab" class="images-tabs" :tabs="tabOptions" data-ui="images-tabs" />
        <VeyButton
          class="settings-button"
          :aria-label="t('app.docker.images.settings.action')"
          :title="t('app.docker.images.settings.action')"
          data-ui="daemon-settings-button"
          @click="openSettings"
        >
          <VeyIcon name="settings" :size="16" />
        </VeyButton>
      </VeyGlassSurface>

      <div class="card-scroll-wrapper">
        <DockerImageList v-if="activeTab === 'local'" />
        <DockerImageRegistry v-else-if="activeTab === 'registry'" />
        <DockerImageDistribute v-else-if="activeTab === 'distribute'" />
      </div>
    </div>

    <VeyDialog
      :visible="settingsVisible"
      :title="t('app.docker.images.settings.title')"
      width="620px"
      :close-on-click-overlay="false"
      data-ui="daemon-settings-dialog"
      @close="closeSettings"
    >
      <div class="settings-dialog-body" data-slot="body">
        <VeyAlert
          type="warning"
          show-icon
          :description="t('app.docker.images.settings.restartWarning')"
        />
        <VeyAlert
          v-if="settingsError"
          type="error"
          show-icon
          :description="settingsError"
          data-ui="daemon-settings-error"
        />
        <DockerInitialLoading :loading="settingsLoading" />
        <DockerLoadFailure v-if="settingsLoadError" @retry="openSettings()" />
        <div v-else-if="!settingsLoading" class="settings-form" data-ui="daemon-settings-form">
          <VeyTabs
            v-model="settingsTab"
            :tabs="settingsTabOptions"
            data-ui="daemon-settings-tabs"
          />
          <div v-if="settingsTab === 'registry'" data-slot="registry-settings">
            <VeyFormItem :label="t('app.docker.images.settings.registryMirrors')">
              <VeyInput
                v-model="registryMirrorsText"
                type="textarea"
                :rows="4"
                :disabled="settingsLoading || settingsSaving"
                :placeholder="t('app.docker.images.settings.registryMirrorsPlaceholder')"
                data-ui="registry-mirrors-input"
              />
            </VeyFormItem>
          </div>
          <div v-else class="proxy-settings" data-slot="proxy-settings">
            <VeyFormItem :label="t('app.docker.images.settings.proxyStatus')">
              <VeySwitch
                v-model="proxyEnabled"
                :disabled="settingsLoading || settingsSaving"
                :active-text="
                  proxyEnabled
                    ? t('app.docker.images.settings.proxyEnabled')
                    : t('app.docker.images.settings.proxyDisabled')
                "
                data-ui="daemon-proxy-switch"
              />
            </VeyFormItem>
            <VeyFormItem :label="t('app.docker.images.settings.proxy')">
              <VeyInput
                v-model="proxy"
                :disabled="!proxyEnabled || settingsLoading || settingsSaving"
                :placeholder="t('app.docker.images.settings.proxyPlaceholder')"
                autocomplete="off"
                data-ui="daemon-proxy-input"
              />
            </VeyFormItem>
          </div>
        </div>
      </div>
      <template #footer>
        <VeyButton :disabled="settingsSaving" @click="closeSettings">
          {{ t('common.cancel') }}
        </VeyButton>
        <VeyButton
          type="primary"
          :aria-busy="settingsSaving"
          :disabled="settingsSaving || settingsLoading || !!settingsLoadError"
          data-ui="daemon-settings-save"
          @click="saveSettings"
        >
          {{ t('common.save') }}
        </VeyButton>
      </template>
    </VeyDialog>
  </div>
</template>

<style scoped>
.docker-images {
  flex-grow: 1;
  display: flex;
  flex-direction: column;
  min-height: 0;
}

.docker-card {
  display: flex;
  flex-direction: column;
  min-height: 0;
  box-sizing: border-box;
  flex-grow: 1;
}

.images-toolbar {
  padding: var(--vdl-space-2) var(--vdl-space-3);
  border-radius: var(--vdl-radius-lg);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--vdl-space-3);
  margin-bottom: var(--vdl-space-2);
}

.images-tabs {
  flex: 1;
  min-width: 0;
}

.settings-button {
  width: 32px;
  min-width: 32px;
  padding: 0;
}

.settings-dialog-body {
  position: relative;
  min-height: 260px;
}

.settings-form {
  display: grid;
  gap: var(--vdl-space-4);
}

.proxy-settings {
  display: grid;
  gap: var(--vdl-space-4);
}

.card-scroll-wrapper {
  flex: 1;
  min-height: 0;
  overflow: auto;
}
</style>
