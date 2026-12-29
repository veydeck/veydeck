<script setup lang="ts">
/** 套件详情：节点实例操作与中心不可变版本库。 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { localizeErrorSummary } from '@/api/error'
import type {
  SuiteCatalogItem,
  SuiteHealth,
  SuiteUpgradeTask,
  SuiteInstallTaskResponse,
  SuiteInstanceSummary,
} from '@/api/interface/suites'
import { VeyButton, VeyCheckbox, VeyDescriptions, VeySelect, VeyTag } from '@/components/ui'
import ApplicationDialog from '@/components/layout/ApplicationDialog.vue'
import AppIcon from '@/components/icons/AppIcon.vue'
import { suitesApi } from '@/api/modules/suites'
import { suiteRuntimeStatus } from './suiteHealth'
import SuiteStoragePanel from './SuiteStoragePanel.vue'
import SuiteDiagnostics from './SuiteDiagnostics.vue'
import SuiteDockerNotice from './SuiteDockerNotice.vue'
import type { SuiteDocker } from './useSuiteDocker'
import SuiteInstallProgress from './SuiteInstallProgress.vue'

const props = defineProps<{
  suite: SuiteCatalogItem | null
  instance?: SuiteInstanceSummary
  upgradeTask?: SuiteUpgradeTask
  task?: SuiteInstallTaskResponse
  statusLabel: string
  statusType: 'primary' | 'success' | 'warning' | 'danger' | 'info' | 'default'
  resolveNode?: (id: string) => string
  nodeId?: string
  failure?: SuiteInstallTaskResponse
  library?: boolean
  nodeName: string
  snapshot?: SuiteHealth
  checkingHealth?: boolean
  healthUpdatedAt?: number
  healthError?: string
  downloading?: boolean
  busy: boolean
  nodeUnavailable: boolean
  docker: SuiteDocker
  pollingError?: string
}>()
const emit = defineEmits<{
  refreshHealth: []
  close: []
  cancelDownload: []
  upgrade: [id?: string]
  install: [packageId: string, adoptRetainedData: boolean, autoEnable: boolean]
  enable: []
  disable: []
  uninstall: []
  delete: [packageId?: string]
  cancel: [taskId: string]
  retry: [taskId: string]
}>()
const { t } = useI18n()
const packageId = ref<string | number | null>(null)
const adoptRetainedData = ref(false)
const autoEnable = ref(true)
type DetailTab = 'overview' | 'versions' | 'diagnostics' | 'data'
const tab = ref<DetailTab>('overview')
const tabs: DetailTab[] = ['overview', 'diagnostics', 'data']
const runtimeBlocked = computed(() => props.nodeUnavailable || !props.docker.available)
/** 仅在实例意图与节点实际运行情况不符时补充说明。 */
const mismatch = computed(() => {
  const instance = props.instance
  if (
    runtimeBlocked.value ||
    !instance ||
    !['enabled', 'installed', 'disabled'].includes(instance.status) ||
    suiteRuntimeStatus(instance, props.snapshot) !== 'abnormal'
  )
    return ''
  return t(
    instance.status === 'enabled'
      ? 'app.suiteCenter.enabledAbnormal'
      : 'app.suiteCenter.disabledRunning',
  )
})
const conflicts = computed(() => props.suite?.versions.filter((v) => v.conflictingChecksum) ?? [])
const checking = ref(false)
const checkError = ref('')
const confirmed = ref(false)
const canUpgrade = computed(
  () =>
    !!props.instance &&
    ['enabled', 'disabled', 'installed'].includes(props.instance.status) &&
    !!props.suite?.hasUpdate,
)
const canInstall = computed(
  () => !props.library && (!props.instance || canUpgrade.value) && !props.task,
)
watch([packageId, () => props.instance?.instanceId, () => props.nodeId, runtimeBlocked], () => {
  confirmed.value = false
})
const available = computed(
  () =>
    props.suite?.versions.filter(
      (item) => item.installable && (!props.instance || item.upgradeable),
    ) ?? [],
)
const selectedPackage = computed(() =>
  available.value.find((item) => item.packageId === packageId.value),
)
const installedPackage = computed(() =>
  props.suite?.versions.find((item) => item.packageId === props.instance?.packageId),
)
const displayPackage = computed(() =>
  props.library ? props.suite : (installedPackage.value ?? selectedPackage.value ?? props.suite),
)
const options = computed(() =>
  available.value.map((item) => ({
    value: item.packageId,
    label:
      item.version +
      (item.online ? ' · ' + t('app.suiteCenter.online') : '') +
      (item.prerelease ? ' · ' + t('app.suiteCenter.prerelease') : ''),
  })),
)
const needsAdoption = computed(
  () => props.failure?.errorCode === 'SUITE_RETAINED_DATA_REQUIRES_ADOPTION',
)
watch(
  [
    () => props.suite?.suiteId,
    () => props.nodeId ?? props.nodeName,
    () => props.library,
    () => props.instance?.instanceId,
  ],
  () => {
    packageId.value = props.suite?.recommendedPackageId ?? null
    adoptRetainedData.value = false
    autoEnable.value = true
    tab.value = props.library ? 'versions' : 'overview'
  },
  { immediate: true },
)
watch(available, (items) => {
  if (!items.some((item) => item.packageId === packageId.value)) packageId.value = null
})
let checkSequence = 0
/** 节点切换后丢弃迟到的检查结果，提交时由 Master 再次验证。 */
async function checkNode() {
  const id = ++checkSequence
  checkError.value = ''
  checking.value = false
  if (
    !props.nodeId ||
    runtimeBlocked.value ||
    !props.suite ||
    !canInstall.value ||
    !available.value.length
  )
    return
  checking.value = true
  try {
    const result = await suitesApi.preflight(props.nodeId)
    if (id === checkSequence && !result.success) {
      checkError.value = result.message || t('app.suiteCenter.checkError')
      void props.docker.recheck()
    }
  } catch {
    if (id === checkSequence) {
      checkError.value = t('app.suiteCenter.checkError')
      void props.docker.recheck()
    }
  } finally {
    if (id === checkSequence) checking.value = false
  }
}
watch(
  [
    () => props.nodeId,
    () => props.suite?.suiteId,
    runtimeBlocked,
    canInstall,
    () => available.value.length,
  ],
  checkNode,
  { immediate: true },
)
const blocked = computed(
  () =>
    !selectedPackage.value ||
    props.busy ||
    runtimeBlocked.value ||
    checking.value ||
    !!checkError.value,
)
const canEnable = computed(
  () =>
    !!props.instance &&
    ['installed', 'disabled', 'error'].includes(props.instance.status) &&
    !props.task,
)
const descriptions = computed(() => [
  { label: t('app.suiteCenter.fields.node'), value: props.nodeName },
  {
    label: t('app.suiteCenter.fields.installedVersion'),
    value: props.instance?.version ?? t('app.suiteCenter.notInstalled'),
  },
])

/** 提交具体的包身份，避免版本库变化导致安装目标漂移。 */
function install() {
  if (selectedPackage.value && canInstall.value && !blocked.value) {
    if (props.instance) {
      if (!confirmed.value) {
        confirmed.value = true
        return
      }
      confirmed.value = false
      emit('upgrade', selectedPackage.value.packageId)
      return
    }
    emit(
      'install',
      selectedPackage.value.packageId,
      needsAdoption.value && adoptRetainedData.value,
      autoEnable.value,
    )
  }
}
</script>

<template>
  <ApplicationDialog
    :visible="suite !== null"
    :title="displayPackage?.name || ''"
    width="min(48rem, 100vw)"
    data-ui="suite-detail-dialog"
    :style="{ background: 'var(--vdl-bg-panel)', color: 'var(--vdl-text-primary)' }"
    return-focus-selector=".suite-card__main"
    @close="$emit('close')"
  >
    <div v-if="suite" class="suite-detail" data-slot="suite-detail-content">
      <div class="suite-detail__head">
        <AppIcon
          :name="displayPackage?.icon || suite.icon"
          :size="44"
          :label="displayPackage?.name"
        />
        <div>
          <strong>{{ displayPackage?.name }}</strong>
        </div>
        <VeyTag v-if="!library" :type="statusType" effect="light">{{ statusLabel }}</VeyTag>
      </div>
      <p v-if="!confirmed">{{ displayPackage?.summary }}</p>
      <div
        v-if="instance && !library && !confirmed"
        class="suite-detail__actions"
        data-ui="suite-tabs"
      >
        <VeyButton
          v-for="key in tabs"
          :data-ui="'suite-tab-' + key"
          :key="key"
          size="small"
          :type="tab === key ? 'primary' : 'secondary'"
          :aria-pressed="tab === key"
          @click="tab = key"
          >{{ t('app.suiteCenter.' + key) }}</VeyButton
        >
      </div>
      <div
        v-if="conflicts.length && (tab === 'overview' || library)"
        class="suite-detail__library"
        role="alert"
        data-ui="suite-conflict-details"
      >
        <strong>{{ t('app.suiteCenter.sourceConflict') }}</strong>
        <span>{{ t('app.suiteCenter.conflictHint') }}</span>
        <div v-for="item in conflicts" :key="item.packageId">
          <strong>{{ item.version }}</strong>
          <div>
            {{ t('app.suiteCenter.localDigest') }} <code>{{ item.checksum }}</code>
          </div>
          <div>
            {{ t('app.suiteCenter.officialDigest') }} <code>{{ item.conflictingChecksum }}</code>
          </div>
        </div>
      </div>
      <SuiteDockerNotice
        v-if="!library && !nodeUnavailable && !docker.available && tab !== 'data'"
        :docker="docker"
        :centered="tab === 'diagnostics'"
      />
      <SuiteDiagnostics
        v-else-if="tab === 'diagnostics' && instance"
        :instance="instance"
        :snapshot="snapshot"
        :suite-name="displayPackage?.name || suite.name"
        :offline="nodeUnavailable"
        :loading="checkingHealth"
        :updated-at="healthUpdatedAt"
        :error="healthError"
        @refresh="$emit('refreshHealth')"
      />
      <SuiteStoragePanel
        v-if="tab === 'data' && instance"
        :docker="docker"
        :node-id="instance.nodeId"
        :node-name="nodeName"
        :project="instance.composeProjectName"
        :names="new Map([[instance.composeProjectName, displayPackage?.name || suite.name]])"
        :instance="instance"
        :offline="nodeUnavailable"
      />
      <template v-if="tab === 'overview'">
        <div
          v-if="failure?.currentStep === 'enable_failed' && instance?.status === 'error'"
          role="alert"
        >
          {{ t('app.suiteCenter.enableFailed') }}
        </div>
        <div
          v-else-if="(failure?.error || failure?.errorCode) && !instance?.lastError"
          data-ui="suite-install-failure"
          role="alert"
        >
          {{ localizeErrorSummary(failure.errorCode, failure.error) }}
        </div>
        <div v-if="mismatch" data-ui="suite-intent">{{ mismatch }}</div>
        <div data-ui="suite-version-summary">
          {{
            t('app.suiteCenter.availableVersions', {
              count: suite.versions.filter((v) => v.installable).length,
            })
          }}
          <span v-if="suite.recommendedPackageId">
            · {{ t('app.suiteCenter.latest', { version: suite.version }) }}</span
          >
        </div>
        <VeyDescriptions :items="descriptions" :column="1" border />
        <div v-if="instance?.lastError" role="alert">{{ instance.lastError }}</div>
        <SuiteInstallProgress
          v-if="task"
          :task="task"
          :error="pollingError"
          @cancel="$emit('cancel', task.taskId)"
          @retry="$emit('retry', task.taskId)"
        />
        <div class="suite-detail__actions" data-ui="suite-instance-actions">
          <VeyButton v-if="canEnable" :disabled="busy || runtimeBlocked" @click="$emit('enable')">{{
            t('app.suiteCenter.actions.enable')
          }}</VeyButton>
          <VeyButton
            v-if="instance?.status === 'enabled'"
            :disabled="busy || !!task || runtimeBlocked"
            @click="$emit('disable')"
            >{{ t('app.suiteCenter.actions.disable') }}</VeyButton
          >
          <VeyButton
            v-if="instance && instance.status !== 'upgrading'"
            type="danger"
            :disabled="busy || !!task || runtimeBlocked"
            data-ui="suite-uninstall-action"
            @click="$emit('uninstall')"
            >{{ t('app.suiteCenter.actions.uninstall') }}</VeyButton
          >
        </div>
      </template>
      <div
        v-if="tab === 'versions'"
        class="suite-detail__library"
        data-slot="suite-version-library"
      >
        <strong>{{ t('app.suiteCenter.versionLibrary') }}</strong>
        <div
          v-for="item in suite.versions"
          :key="item.packageId"
          class="suite-detail__version"
          :data-slot="item.packageId"
        >
          <span
            >{{ item.version }}
            <VeyTag v-if="item.prerelease" type="warning" effect="plain">{{
              t('app.suiteCenter.prerelease')
            }}</VeyTag></span
          >
          <span>{{ (item.sizeBytes / 1024).toFixed(1) }} KiB</span>
          <span>{{ item.createdAt.slice(0, 10) }}</span>
          <span
            >{{ t('app.suiteCenter.versionInstances', { count: item.instanceCount }) }}
            <small v-if="item.nodeIds?.length">{{
              item.nodeIds.map((id) => resolveNode?.(id) ?? id).join(' · ')
            }}</small></span
          >
          <VeyButton
            type="danger"
            :disabled="busy || item.instanceCount > 0"
            data-ui="suite-delete-version"
            @click="$emit('delete', item.packageId)"
            >{{ t('app.suiteCenter.actions.deletePackage') }}</VeyButton
          >
        </div>
      </div>
      <div
        v-if="!library && instance?.status === 'upgrading' && upgradeTask"
        role="status"
        data-ui="suite-upgrade-task"
      >
        {{ upgradeTask.fromVersion }} → {{ upgradeTask.toVersion }} ·
        {{ t('app.suiteCenter.upgradeState.' + upgradeTask.status) }}
      </div>
      <VeyButton
        v-if="!library && instance?.status === 'upgrading' && upgradeTask?.status === 'pending'"
        :disabled="busy || runtimeBlocked"
        data-ui="suite-resume"
        @click="$emit('upgrade')"
        >{{ t('app.suiteCenter.resume') }}</VeyButton
      >
      <div v-if="downloading" aria-live="polite" data-ui="suite-download">
        {{ t('app.suiteCenter.downloading') }}
        <VeyButton size="small" @click="$emit('cancelDownload')">{{
          t('common.cancel')
        }}</VeyButton>
      </div>
      <div
        v-if="canInstall && tab === 'overview'"
        data-ui="suite-install-options"
        class="suite-detail__install"
      >
        <div v-if="!available.length">{{ t('app.suiteCenter.noVersion') }}</div>
        <div v-else-if="nodeUnavailable">{{ t('app.suiteCenter.nodeUnavailable') }}</div>
        <div v-else-if="docker.available && checkError" role="alert">
          {{ checkError }}
          <VeyButton size="small" @click="checkNode">{{
            t('app.suiteCenter.retryCheck')
          }}</VeyButton>
        </div>
        <div v-else-if="docker.available && !confirmed" aria-live="polite">
          {{ t(checking ? 'app.suiteCenter.check' : 'app.suiteCenter.ready') }}
        </div>
        <div v-if="available.length && !selectedPackage" role="alert">
          {{ t('app.suiteCenter.selectAgain') }}
        </div>
        <VeySelect
          v-model="packageId"
          :options="options"
          :placeholder="t('app.suiteCenter.chooseVersion')"
          :aria-label="t('app.suiteCenter.chooseVersion')"
          :disabled="busy || nodeUnavailable"
          data-ui="suite-version-select"
        />
        <div v-if="instance && confirmed" role="alert" data-ui="suite-upgrade-warning">
          {{
            t('app.suiteCenter.upgradeHint', {
              old: instance.version,
              next: selectedPackage?.version,
            })
          }}
        </div>
        <VeyCheckbox
          v-if="!instance"
          v-model="autoEnable"
          :disabled="busy"
          data-ui="suite-auto-enable"
          >{{ t('app.suiteCenter.autoEnable') }}</VeyCheckbox
        >
        <VeyCheckbox
          v-if="!instance && needsAdoption"
          v-model="adoptRetainedData"
          :disabled="busy"
          data-ui="suite-adopt-retained-data"
          >{{ t('app.suiteCenter.adoptRetainedData') }}</VeyCheckbox
        >
      </div>
    </div>
    <template #footer>
      <VeyButton
        v-if="canInstall && tab === 'overview'"
        type="primary"
        :disabled="blocked"
        :aria-busy="busy"
        :data-ui="instance ? 'suite-upgrade-action' : 'suite-install-action'"
        @click="install"
        >{{
          t(
            instance
              ? confirmed
                ? 'app.suiteCenter.confirmUpgrade'
                : 'app.suiteCenter.upgrade'
              : 'app.suiteCenter.actions.install',
          )
        }}</VeyButton
      >

      <VeyButton
        v-if="library"
        type="danger"
        :disabled="busy || !!suite?.instanceCount"
        data-ui="suite-delete-all"
        @click="$emit('delete')"
        >{{ t('app.suiteCenter.deleteAllVersions') }}</VeyButton
      >
      <VeyButton type="secondary" @click="$emit('close')">{{ t('common.close') }}</VeyButton>
    </template>
  </ApplicationDialog>
</template>

<style scoped>
.suite-detail p {
  margin: 0;
}
[data-ui='suite-upgrade-warning'] {
  padding: var(--vdl-space-3);
  background: var(--vdl-bg-panel);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  line-height: 1.6;
}

.suite-detail {
  display: grid;
  gap: var(--vdl-space-4);
  min-width: 0;
  overflow-wrap: anywhere;
}
.suite-detail__head,
.suite-detail__actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--vdl-space-3);
}
.suite-detail__library {
  display: grid;
  gap: var(--vdl-space-3);
  border-top: 1px solid var(--vdl-border-default);
  padding-top: var(--vdl-space-4);
}
.suite-detail__version {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--vdl-space-3);
}
.suite-detail__install {
  display: grid;
  gap: var(--vdl-space-3);
}
</style>
