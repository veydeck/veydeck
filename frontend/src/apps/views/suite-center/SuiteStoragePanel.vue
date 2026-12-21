<script setup lang="ts">
/** 读取当前节点实际分配的目录和卷，用户请求时才统计占用。 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { VeyButton, VeyTag } from '@/components/ui'
import { useWindowManagerStore } from '@/stores/window-manager'
import { dockerApi } from '@/api/modules/docker'
import type {
  SuiteStorage,
  SuiteBackup,
  SuiteInstanceSummary,
  SuiteBackupResource,
} from '@/api/interface/suites'
import { formatBytes } from '@/utils/units'

const props = defineProps<{
  nodeId: string
  nodeName: string
  offline: boolean
  names?: Map<string, string>
  project?: string
  instance?: SuiteInstanceSummary
}>()
const { t } = useI18n()
const windows = useWindowManagerStore()
const items = ref<SuiteStorage[]>([])
const busy = ref(false)
const measured = ref(false)
const error = ref(false)
const partial = ref(false)
const retainedOnly = ref(false)
const visible = computed(() => items.value.filter((item) => !retainedOnly.value || item.retained))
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
  return [props.names?.get(project), kind, multiple ? volume : null].filter(Boolean).join(' · ')
}
const writing = ref(false)
const failed = ref(false)
const backupError = ref(false)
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
    backupError.value = false
  } catch {
    if (token === snapshotRequest) backupError.value = true
  }
}
/** 恢复需要用户再次确认，提交后刷新快照以显示自动保留的恢复点。 */
async function changeData(volume: string | null, id?: string) {
  if (!stopped.value || props.offline || writing.value || !props.instance) return
  if (id && confirmRestore.value !== id) {
    confirmRestore.value = id
    return
  }
  const token = identity
  const api = dockerApi.forNode(props.nodeId)
  writing.value = true
  failed.value = false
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
    if (token === identity) failed.value = true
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
    failed.value = backupError.value = writing.value = false
    confirmRestore.value = ''
    void readBackups()
  },
  { immediate: true },
)
/** 同步刷新目录归属与备份记录。 */
function refresh() {
  void load()
  void readBackups()
}
let sequence = 0
/** 节点切换立即清理旧路径，容量计算失败时保留已读取的归属。 */
async function load(measure = false) {
  const current = ++sequence
  busy.value = false
  error.value = false
  if (!measure) {
    items.value = []
    partial.value = false
    measured.value = false
  }
  if (props.offline) return
  busy.value = true
  try {
    const result = await dockerApi.forNode(props.nodeId).suiteStorage(measure)
    if (current !== sequence) return
    if (!result.success || !result.data) throw new Error(result.message)
    items.value = result.data.items.filter((i) => !props.project || i.project === props.project)
    measured.value = measure
    partial.value = result.data.partial
  } catch {
    if (current === sequence) error.value = true
  } finally {
    if (current === sequence) busy.value = false
  }
}
watch(
  () => [props.nodeId, props.offline, props.project],
  () => {
    retainedOnly.value = false
    void load()
  },
  { immediate: true },
)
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
    <header>
      <strong>{{ t('app.suiteCenter.data') }}</strong>
      <VeyButton
        v-if="!project"
        size="small"
        :type="retainedOnly ? 'primary' : 'secondary'"
        :aria-pressed="retainedOnly"
        data-ui="suite-retained"
        @click="retainedOnly = !retainedOnly"
        >{{ t('app.suiteCenter.retained') }}</VeyButton
      >
      <VeyButton size="small" :disabled="offline || busy" @click="refresh">{{
        t('common.refresh')
      }}</VeyButton>
      <VeyButton
        size="small"
        :disabled="offline || busy || !items.length"
        data-ui="suite-measure"
        @click="load(true)"
        >{{ t('app.suiteCenter.measure') }}</VeyButton
      >
    </header>
    <div class="storage-list" data-slot="suite-storage-list">
      <div role="status" v-if="offline">{{ t('app.suiteCenter.nodeUnavailable') }}</div>
      <div role="alert" v-else-if="error || partial">
        {{ t(error ? 'app.suiteCenter.readError' : 'app.suiteCenter.partialData') }}
      </div>
      <div role="status" v-if="busy">{{ t('app.suiteCenter.reading') }}</div>
      <div v-else-if="!error && !partial && !offline && !visible.length">
        {{ t('app.suiteCenter.noData') }}
      </div>
      <small v-if="instance && items.length">{{ t('app.suiteCenter.backupNote') }}</small>
      <div v-if="failed || backupError" role="alert">{{ t('app.suiteCenter.backupError') }}</div>
      <div v-if="writing" role="status">{{ t('app.suiteCenter.backupBusy') }}</div>
      <article v-for="item in visible" :key="item.project + item.path" data-ui="suite-storage-item">
        <div class="identity">
          <strong>{{ resourceName(item.project, item.volume) }}</strong>
          <code>{{ item.path }}</code>
        </div>
        <VeyTag v-if="item.retained" type="warning" effect="plain">{{
          t('app.suiteCenter.retained')
        }}</VeyTag>
        <span>{{
          item.bytes !== null
            ? formatBytes(item.bytes)
            : t(measured ? 'app.suiteCenter.sizeUnknown' : 'app.suiteCenter.notMeasured')
        }}</span>
        <VeyButton
          v-if="instance"
          data-ui="suite-backup"
          size="small"
          :disabled="!stopped || writing || offline"
          @click="changeData(item.volume)"
          >{{ t('app.suiteCenter.backup') }}</VeyButton
        >
        <VeyButton
          size="small"
          :disabled="offline || !item.path.startsWith('/')"
          data-ui="suite-browse"
          @click="browse(item.path)"
          >{{ t('app.suiteCenter.browse') }}</VeyButton
        >
      </article>
      <strong v-if="backups.length">{{ t('app.suiteCenter.localBackups') }}</strong>
      <template v-for="row in backups" :key="row.id">
        <article data-ui="suite-snapshot">
          <div class="identity">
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
            :disabled="!stopped || writing || offline || row.resource.version !== instance?.version"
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
    <small data-slot="suite-storage-note">{{ t('app.suiteCenter.dataNote') }}</small>
  </section>
</template>
<style scoped>
.storage {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-4);
  padding: var(--vdl-space-4);
  flex: 1;
  min-height: 0;
  font: var(--vdl-font-body-sm);
}
.storage-list {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-4);
  flex: 1 1 auto;
  min-height: 0;
  overflow: auto;
}
.storage-list > * {
  flex-shrink: 0;
}
header,
article {
  display: flex;
  gap: var(--vdl-space-3);
  align-items: center;
  flex-wrap: wrap;
}
header strong {
  margin-right: auto;
}
article {
  border-bottom: 1px solid var(--vdl-border-subtle);
  padding-bottom: var(--vdl-space-3);
}
.identity {
  flex: 1 1 14rem;
  min-width: 0;
  display: grid;
  gap: var(--vdl-space-1);
  overflow-wrap: anywhere;
}
.identity span,
small,
code {
  color: var(--vdl-text-secondary);
}
</style>
