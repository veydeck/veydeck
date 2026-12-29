<script setup lang="ts">
/** 读取当前节点实际分配的目录和卷，用户请求时才统计占用。 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { VeyButton, VeyEmpty, VeyTag } from '@/components/ui'
import RefreshButton from '@/components/RefreshButton.vue'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import AppIcon from '@/components/icons/AppIcon.vue'
import { useToastStore } from '@/stores/toast'
import { useWindowManagerStore } from '@/stores/window-manager'
import { dockerApi } from '@/api/modules/docker'
import type {
  SuiteStorage,
  SuiteBackup,
  SuiteInstanceSummary,
  SuiteBackupResource,
} from '@/api/interface/suites'
import { formatBytes } from '@/utils/units'
import SuiteDockerNotice from './SuiteDockerNotice.vue'
import type { SuiteDocker } from './useSuiteDocker'

const props = defineProps<{
  nodeId: string
  nodeName: string
  offline: boolean
  docker: SuiteDocker
  names?: Map<string, string>
  icons?: Map<string, string>
  project?: string
  instance?: SuiteInstanceSummary
}>()
const { t } = useI18n()
const windows = useWindowManagerStore()
const toast = useToastStore()
const items = ref<(SuiteStorage & { measured: boolean })[]>([])
const request = ref<'refresh' | 'measure' | null>(null)
const busy = computed(() => request.value !== null)
const delayed = ref(false)
const loaded = ref(false)
let feedbackTimer: ReturnType<typeof setTimeout> | undefined
const error = ref(false)
const partial = ref(false)
const retainedOnly = ref(false)
const visible = computed(() =>
  items.value.filter(
    (item) => (props.docker.available || !item.volume) && (!retainedOnly.value || item.retained),
  ),
)
const readOnly = computed(() => props.offline || !props.docker.available)
const backups = ref<SuiteBackup[]>([])
const volumeNames = computed(() => {
  const volumes = new Map<string, Set<string>>()
  for (const { project, volume } of [...items.value, ...backups.value.map((row) => row.resource)]) {
    if (!volume) continue
    const names = volumes.get(project) ?? new Set<string>()
    names.add(volume)
    volumes.set(project, names)
  }
  return volumes
})
/** 同项目有多个卷时保留卷名，避免备份或恢复时选错数据。 */
function resourceName(project: string, volume: string | null) {
  const kind = volume ? t('app.suiteCenter.volume') : t('app.suiteCenter.directory')
  const multiple = (volumeNames.value.get(project)?.size ?? 0) > 1
  return [props.names?.get(project) || project, kind, multiple ? volume : null]
    .filter(Boolean)
    .join(' · ')
}
const writing = ref(false)

const confirmRestore = ref('')
const stopped = computed(() => ['disabled', 'installed'].includes(props.instance?.status ?? ''))
/** 绑定操作时看到的节点和版本，避免旧的确认动作覆盖其他实例。 */
function resource(volume: string | null): SuiteBackupResource {
  const i = props.instance!
  return { project: i.composeProjectName, instanceId: i.instanceId, version: i.version, volume }
}
let identity = 0
let snapshotRequest = 0
/** 快照列表读取失败不影响浏览现有数据。 */
async function readBackups() {
  const token = ++snapshotRequest
  if (!props.instance || props.offline) return
  try {
    const result = await dockerApi.forNode(props.nodeId).suiteBackups(resource(null))
    if (token !== snapshotRequest) return
    if (!result.success || !result.data) throw new Error(result.message)
    backups.value = result.data
  } catch {
    if (token === snapshotRequest) toast.error(t('app.suiteCenter.backupError'))
  }
}
/** 恢复需要用户再次确认，提交后刷新快照以显示自动保留的恢复点。 */
async function changeData(volume: string | null, id?: string) {
  if (!stopped.value || readOnly.value || writing.value || !props.instance) return
  if (id && confirmRestore.value !== id) {
    confirmRestore.value = id
    return
  }
  const token = identity
  const api = dockerApi.forNode(props.nodeId)
  writing.value = true

  confirmRestore.value = ''
  try {
    const result = id
      ? await api.restoreSuite(resource(volume), id)
      : await api.backupSuite(resource(volume))
    if (!result.success) throw new Error(result.message)
    if (token === identity) {
      await Promise.all([readBackups(), load()])
    }
  } catch {
    if (token === identity) {
      toast.error(t('app.suiteCenter.backupError'))
      void props.docker.recheck()
    }
  } finally {
    if (token === identity) writing.value = false
  }
}
watch(
  [
    () => props.nodeId,
    () => props.instance?.instanceId,
    () => props.instance?.version,
    () => props.instance?.status,
    () => props.offline,
  ],
  () => {
    identity++
    backups.value = []
    writing.value = false
    confirmRestore.value = ''
    void readBackups()
  },
  { immediate: true },
)
/** 同步刷新目录归属与备份记录。 */
function refresh() {
  if (busy.value || props.offline) return
  void load()
  void readBackups()
}
let sequence = 0
/** 同一上下文保留快照，只有最新请求可以更新列表和结束反馈。 */
async function load(measure = false) {
  if (props.offline || (measure && !visible.value.length)) return
  const current = ++sequence
  clearTimeout(feedbackTimer)
  delayed.value = false
  request.value = measure ? 'measure' : 'refresh'
  feedbackTimer = setTimeout(() => {
    delayed.value = true
  }, 300)
  try {
    const result = await dockerApi.forNode(props.nodeId).suiteStorage(measure)
    if (current !== sequence) return
    if (!result.success || !result.data) throw new Error(result.message)
    // 读取卷期间引擎可能已启停。重新探测，避免旧快照直接覆盖更晚的节点状态。
    if (props.docker.status !== result.data.dockerStatus) void props.docker.recheck()
    const next = result.data.items.filter((i) => !props.project || i.project === props.project)
    // 普通刷新不计算容量，同一路径保留上次统计值，新资源仍显示未统计。
    const previous = new Map(items.value.map((item) => [resourceKey(item), item]))
    items.value = next.map((item) => {
      const cached = measure ? undefined : previous.get(resourceKey(item))
      return {
        ...item,
        bytes: item.bytes ?? cached?.bytes ?? null,
        measured: measure || !!cached?.measured,
      }
    })
    loaded.value = true
    error.value = false
    partial.value = result.data.partial
  } catch {
    if (current !== sequence) return
    toast.error(t('app.suiteCenter.readError'))
    if (!loaded.value) error.value = true
  } finally {
    if (current === sequence) {
      clearTimeout(feedbackTimer)
      delayed.value = false
      request.value = null
    }
  }
}
/** 节点内以项目、卷和路径标识数据，避免复用其他资源的统计值。 */
function resourceKey(item: SuiteStorage) {
  return JSON.stringify([item.project, item.volume, item.path])
}
onBeforeUnmount(() => {
  snapshotRequest++
  identity++
  sequence++
  clearTimeout(feedbackTimer)
})
watch(
  [() => props.nodeId, () => props.offline, () => props.project],
  () => {
    sequence++
    clearTimeout(feedbackTimer)
    request.value = null
    delayed.value = loaded.value = error.value = partial.value = false
    items.value = []
    retainedOnly.value = false
    if (!props.offline && props.docker.status !== 'checking') void load()
  },
  { immediate: true },
)
/** 引擎恢复后重新查询卷；停用时仅保留可确认归属的业务目录。 */
watch(
  () => props.docker.status,
  (status) => {
    confirmRestore.value = ''
    if (!props.offline && status !== 'checking') void load()
  },
)
/** 复制实际资源路径，剪贴板不可用时保留可手动选择的路径文本。 */
async function copyPath(path: string) {
  try {
    await navigator.clipboard.writeText(path)
    toast.success(t('fileProperties.copied'))
  } catch {
    toast.error(t('app.fileManager.copyPathUnsupported'))
  }
}
/** 文件管理器固定在产生目录快照的节点。 */
function browse(path: string) {
  if (props.offline || !path.startsWith('/')) return
  windows.openWindowWithPayload(
    'file-manager',
    { nodeId: props.nodeId, path },
    { instanceId: 'file-manager-' + crypto.randomUUID() },
  )
}
</script>

<template>
  <section class="storage" data-ui="suite-storage" :aria-busy="busy">
    <header class="workspace-toolbar" data-ui="suite-storage-toolbar">
      <h2>{{ t('app.suiteCenter.data') }}</h2>
      <div class="workspace-actions">
        <VeyButton
          v-if="!project"
          :type="retainedOnly ? 'primary' : 'secondary'"
          :aria-pressed="retainedOnly"
          data-ui="suite-retained"
          @click="retainedOnly = !retainedOnly"
          >{{ t('app.suiteCenter.retained') }}</VeyButton
        >
        <RefreshButton
          :busy="request === 'refresh'"
          :disabled="offline || busy"
          data-ui="suite-storage-refresh"
          @click="refresh"
        />
        <VeyButton
          :disabled="offline || delayed || !visible.length"
          :aria-disabled="offline || busy || !visible.length"
          :aria-busy="request === 'measure'"
          data-ui="suite-measure"
          @click="!busy && load(true)"
          >{{ t('app.suiteCenter.measure') }}</VeyButton
        >
      </div>
    </header>
    <div class="workspace-list" data-slot="suite-storage-list">
      <div role="status" v-if="offline">{{ t('app.suiteCenter.nodeUnavailable') }}</div>
      <SuiteDockerNotice
        v-else-if="!docker.available"
        :docker="docker"
        :centered="!visible.length && !backups.length"
      />
      <div role="alert" v-else-if="error || partial">
        {{ t(error ? 'app.suiteCenter.readError' : 'app.suiteCenter.partialData') }}
      </div>
      <div
        v-if="!loaded && delayed"
        class="storage-placeholder"
        role="status"
        :aria-label="t('app.suiteCenter.reading')"
      >
        <div v-for="n in 3" :key="n" class="workspace-item" />
      </div>
      <VeyEmpty
        v-if="!readOnly && loaded && !partial && !visible.length"
        icon="database"
        :description="t('app.suiteCenter.noData')"
      />
      <small v-if="!readOnly && instance && items.length">{{
        t('app.suiteCenter.backupNote')
      }}</small>

      <div v-if="writing" role="status">{{ t('app.suiteCenter.backupBusy') }}</div>
      <article
        v-for="item in visible"
        :key="resourceKey(item)"
        class="workspace-item"
        data-ui="suite-storage-item"
      >
        <AppIcon v-if="icons?.get(item.project)" :name="icons.get(item.project)!" :size="40" />
        <span v-else class="workspace-icon"
          ><VeyIcon :name="item.volume ? 'database' : 'folder'" :size="22" decorative
        /></span>
        <div class="workspace-identity">
          <div class="resource-title">
            <strong>{{ resourceName(item.project, item.volume) }}</strong>
            <VeyTag v-if="item.retained" type="warning" effect="light">{{
              t('app.suiteCenter.retained')
            }}</VeyTag>
          </div>
          <div class="resource-path">
            <code>{{ item.path }}</code>
            <button
              type="button"
              class="copy-path"
              data-ui="suite-copy-path"
              :title="t('app.fileManager.copyPath')"
              :aria-label="t('app.fileManager.copyPath') + ' ' + item.path"
              @click="copyPath(item.path)"
            >
              <VeyIcon name="copy" :size="15" decorative />
            </button>
          </div>
        </div>
        <div class="workspace-actions">
          <span
            class="storage-size"
            :class="{ measured: item.bytes !== null }"
            data-slot="storage-size"
            >{{
              item.bytes !== null
                ? formatBytes(item.bytes)
                : t(item.measured ? 'app.suiteCenter.sizeUnknown' : 'app.suiteCenter.notMeasured')
            }}</span
          >
          <VeyButton
            v-if="instance"
            data-ui="suite-backup"
            size="small"
            :disabled="!stopped || writing || readOnly"
            @click="changeData(item.volume)"
            >{{ t('app.suiteCenter.backup') }}</VeyButton
          >
          <VeyButton
            size="small"
            :disabled="offline || !item.path.startsWith('/')"
            type="secondary"
            data-ui="suite-browse"
            @click="browse(item.path)"
            >{{ t('app.suiteCenter.browse') }}</VeyButton
          >
        </div>
      </article>
      <strong v-if="backups.length">{{ t('app.suiteCenter.localBackups') }}</strong>
      <template v-for="row in backups" :key="row.id">
        <article class="workspace-item" data-ui="suite-snapshot">
          <div class="workspace-identity">
            <strong
              >{{ resourceName(row.resource.project, row.resource.volume) }} ·
              {{ row.resource.version }}</strong
            >
            <span
              >{{ new Date(row.createdAt * 1000).toLocaleString() }} ·
              {{ formatBytes(row.bytes) }}</span
            >
          </div>
          <VeyButton v-if="confirmRestore === row.id" size="small" @click="confirmRestore = ''">{{
            t('common.cancel')
          }}</VeyButton>
          <VeyButton
            data-ui="suite-restore"
            size="small"
            :disabled="
              !stopped || writing || readOnly || row.resource.version !== instance?.version
            "
            @click="changeData(row.resource.volume, row.id)"
            >{{
              t(
                confirmRestore === row.id
                  ? 'app.suiteCenter.confirmRestore'
                  : 'app.suiteCenter.restore',
              )
            }}</VeyButton
          >
        </article>
        <div role="alert" v-if="confirmRestore === row.id">
          {{ nodeName }} · {{ t('app.suiteCenter.restoreWarning') }}
        </div>
      </template>
    </div>
    <div class="storage-note" data-slot="suite-storage-note">
      <VeyIcon name="info" :size="16" decorative />
      <span>{{
        t(
          !offline && !docker.available
            ? 'app.suiteCenter.dockerReadOnly'
            : 'app.suiteCenter.dataNote',
        )
      }}</span>
    </div>
  </section>
</template>
<style scoped src="./suiteWorkspace.css"></style>
<style scoped>
.storage-placeholder {
  display: grid;
  gap: var(--vdl-space-3);
}
.storage-placeholder .workspace-item {
  min-height: 4.75rem;
  opacity: 0.55;
}
.resource-title,
.resource-path,
.storage-note {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
}
.resource-title {
  flex-wrap: wrap;
}
.resource-path {
  min-width: 0;
  gap: var(--vdl-space-1);
}
.resource-path code {
  min-width: 0;
  font-size: var(--vdl-font-caption);
  user-select: text;
}
.copy-path {
  flex: none;
  display: grid;
  place-items: center;
  width: 1.5rem;
  height: 1.5rem;
  padding: 0;
  border: none;
  border-radius: var(--vdl-radius-sm);
  background: transparent;
  color: var(--vdl-text-secondary);
  cursor: pointer;
}
.copy-path:is(:hover, :focus-visible) {
  color: var(--vdl-primary);
  background: var(--vdl-bg-active);
}
.storage-size {
  margin-inline-end: var(--vdl-space-2);
  font-variant-numeric: tabular-nums;
  color: var(--vdl-text-secondary);
}
.storage-size.measured {
  font-size: var(--vdl-font-body);
  font-weight: 600;
  color: var(--vdl-text-primary);
}
.storage-note {
  margin: 0 var(--vdl-space-3) var(--vdl-space-3);
  padding: var(--vdl-space-3) var(--vdl-space-4);
  background: var(--vdl-bg-active);
  color: var(--vdl-text-secondary);
  border-radius: var(--vdl-radius-md);
  line-height: 1.5;
}
.storage-note > :last-child {
  flex: 1;
}
</style>
