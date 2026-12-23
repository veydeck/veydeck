<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { RuntimeLogFile, RuntimeLogLine, RuntimeLogQuery } from '@/api/generated'
import ApplicationDialog from '@/components/layout/ApplicationDialog.vue'
import { useToastStore } from '@/stores/toast'
import { runtimeLogApi } from '@/api/modules/runtime-log'
import { nodesApi, type NodeSummaryResponse } from '@/api/modules/nodes'
import {
  VeyButton,
  VeyEmpty,
  VeyFormItem,
  VeyInput,
  VeyLoading,
  VeySelect,
  VeyTag,
  VeyTooltip,
} from '@/components/ui'

const { t } = useI18n()
const nodes = ref<NodeSummaryResponse[]>([])
const files = ref<RuntimeLogFile[]>([])
const lines = ref<RuntimeLogLine[]>([])
const availability = ref('unavailable')
const filesLoading = ref(false)
const toast = useToastStore()
const filesFailed = ref(false)
const queryLoading = ref(false)
const queryFailed = ref(false)
const applied = ref<RuntimeLogQuery>()
const nextCursor = ref<string>()
const scanTruncated = ref(false)
const activeLine = ref<RuntimeLogLine>()
let nodesSequence = 0
const filtersExpanded = ref(false)
const truncatedFields = reactive(new Set<string>())
let filesSequence = 0
let querySequence = 0
let filesController: AbortController | undefined
let queryController: AbortController | undefined

const form = reactive({
  service: 'master',
  nodeId: 'local',
  fileId: '',
  level: '',
  target: '',
  keyword: '',
})
const serviceOptions = computed(() => [
  { label: t('app.runtimeLog.services.master'), value: 'master' },
  { label: t('app.runtimeLog.services.agent'), value: 'agent' },
])
const nodeOptions = computed(() => [
  { label: t('app.runtimeLog.localNode'), value: 'local' },
  ...nodes.value
    .filter((node) => node.nodeId !== 'local')
    .map((node) => ({ label: node.name || node.nodeId, value: node.nodeId })),
])
const fileOptions = computed(() =>
  files.value.map((file) => ({
    label: `${file.fileName} · ${formatBytes(file.sizeBytes)}`,
    value: file.fileId,
  })),
)
const levelOptions = [
  { label: 'ALL', value: '' },
  { label: 'ERROR', value: 'ERROR' },
  { label: 'WARN', value: 'WARN' },
  { label: 'INFO', value: 'INFO' },
  { label: 'DEBUG', value: 'DEBUG' },
]
const selectedFile = computed(() => files.value.find((file) => file.fileId === form.fileId))
const availabilityText = computed(() => t(`app.runtimeLog.availability.${availability.value}`))

function formatBytes(value: number) {
  if (value < 1024) return `${value} B`
  const units = ['KiB', 'MiB', 'GiB']
  let size = value / 1024
  let index = 0
  while (size >= 1024 && index < units.length - 1) {
    size /= 1024
    index += 1
  }
  return `${size.toFixed(size >= 10 ? 0 : 1)} ${units[index]}`
}
function levelTag(level?: string) {
  const value = level?.toUpperCase()
  return value === 'ERROR'
    ? 'danger'
    : value === 'WARN'
      ? 'warning'
      : value === 'INFO'
        ? 'info'
        : 'default'
}

/** 根据当前网格列宽更新日志字段的截断状态。 */
function updateFieldTruncation(event: PointerEvent, fieldKey: string) {
  const wrapper = event.currentTarget as HTMLElement
  const field = wrapper.querySelector<HTMLElement>('[data-slot="log-field"]')
  if (field && field.scrollWidth > field.clientWidth) truncatedFields.add(fieldKey)
  else truncatedFields.delete(fieldKey)
}
const source = computed(() => ({
  service: form.service,
  nodeId: form.service === 'agent' ? form.nodeId : undefined,
}))
const criteria = computed(() => ({
  level: form.level || undefined,
  target: form.target.trim() || undefined,
  keyword: form.keyword.trim() || undefined,
}))
const changed = computed(
  () =>
    applied.value &&
    (applied.value.level !== criteria.value.level ||
      applied.value.target !== criteria.value.target ||
      applied.value.keyword !== criteria.value.keyword),
)

/** 先使正在返回的响应失效，再清理只属于当前文件的展示状态。 */
function resetQuery() {
  querySequence++
  queryController?.abort()
  queryLoading.value = false
  queryFailed.value = false
  applied.value = undefined
  activeLine.value = undefined
  truncatedFields.clear()
  lines.value = []
  nextCursor.value = undefined
  scanTruncated.value = false
}

/** 节点列表仅提供选择项，失败不应阻塞本地文件读取。 */
async function loadNodes(report: (message: string) => void) {
  const sequence = ++nodesSequence
  try {
    const response = await nodesApi.list()
    if (sequence !== nodesSequence) return
    if (!response.success || !response.data) throw new Error(response.message)
    nodes.value = response.data
  } catch (error) {
    if (sequence === nodesSequence)
      report((error instanceof Error && error.message) || t('app.runtimeLog.nodesFailed'))
  }
}

/** 同来源刷新优先保留原文件，仅在文件身份改变时清空查询。 */
async function loadFiles(report: (message: string) => void = toast.error) {
  const sequence = ++filesSequence
  filesController?.abort()
  filesController = new AbortController()
  filesLoading.value = true
  filesFailed.value = false
  const previous = selectedFile.value
  try {
    const response = await runtimeLogApi.files(source.value, filesController.signal)
    if (sequence !== filesSequence) return
    if (!response.success || !response.data) throw new Error(response.message)
    files.value = response.data.files
    availability.value = response.data.availability
    const file = files.value.find((item) => item.fileId === previous?.fileId) ?? files.value[0]
    if (file && file.fileId === previous?.fileId && file.fileVersion !== previous.fileVersion)
      resetQuery()
    form.fileId = file?.fileId ?? ''
  } catch (error) {
    if (sequence !== filesSequence) return
    filesFailed.value = true
    report((error instanceof Error && error.message) || t('app.runtimeLog.filesFailed'))
  } finally {
    if (sequence === filesSequence) filesLoading.value = false
  }
}

/** 刷新文件清单时也重试节点发现，不改变仍然有效的阅读位置。 */
function refresh() {
  // 两个请求独立完成，同一轮刷新只通知一次相同故障。
  const reported = new Set<string>()
  const report = (message: string) => {
    if (reported.has(message)) return
    reported.add(message)
    toast.error(message)
  }
  void loadNodes(report)
  void loadFiles(report)
}

/** 游标只随成功查询的快照续用，筛选草稿不会被拼进历史结果。 */
async function queryLogs(loadMore = false) {
  const file = selectedFile.value
  if (!file || filesLoading.value || queryLoading.value) return
  if (loadMore && (!applied.value || !nextCursor.value || changed.value)) return
  const query =
    loadMore && applied.value
      ? applied.value
      : {
          ...source.value,
          ...criteria.value,
          fileId: file.fileId,
          fileName: file.fileName,
          limit: 200,
        }
  const sequence = ++querySequence
  queryController = new AbortController()
  queryLoading.value = true
  queryFailed.value = false
  try {
    const response = await runtimeLogApi.query(
      { ...query, cursor: loadMore ? nextCursor.value : undefined },
      queryController.signal,
    )
    if (sequence !== querySequence) return
    if (!response.success || !response.data) {
      if (response.errorCode === 'RUNTIME_LOG_CURSOR_STALE') {
        resetQuery()
        toast.warning(t('app.runtimeLog.cursorStale'))
        await loadFiles()
        return
      }
      throw new Error(response.message)
    }
    if (!loadMore) truncatedFields.clear()
    applied.value = query
    lines.value = loadMore ? [...lines.value, ...response.data.lines] : response.data.lines
    nextCursor.value = response.data.hasMore ? response.data.nextCursor : undefined
    scanTruncated.value = response.data.scanTruncated
  } catch (error) {
    if (sequence !== querySequence) return
    queryFailed.value = true
    toast.error((error instanceof Error && error.message) || t('app.runtimeLog.queryFailed'))
  } finally {
    if (sequence === querySequence) queryLoading.value = false
  }
}

watch(
  source,
  () => {
    files.value = []
    form.fileId = ''
    availability.value = 'unavailable'
    void loadFiles()
  },
  { flush: 'sync' },
)
watch(() => form.fileId, resetQuery, { flush: 'sync' })
onMounted(refresh)
onBeforeUnmount(() => {
  nodesSequence++
  filesSequence++
  querySequence++
  filesController?.abort()
  queryController?.abort()
})
</script>

<template>
  <div class="runtime-log" data-page="runtime-log" data-veydeck-app="runtime-log">
    <div class="toolbar" data-ui="toolbar" data-slot="controls">
      <VeyFormItem
        class="primary-select"
        :label="t('app.runtimeLog.service')"
        for="runtime-log-service"
      >
        <VeySelect
          id="runtime-log-service"
          v-model="form.service"
          name="runtimeLogService"
          :options="serviceOptions"
        />
      </VeyFormItem>
      <VeyFormItem class="primary-select" :label="t('app.runtimeLog.node')" for="runtime-log-node">
        <VeySelect
          id="runtime-log-node"
          :model-value="source.nodeId ?? 'local'"
          @update:model-value="(value) => (form.nodeId = String(value))"
          name="runtimeLogNode"
          :options="nodeOptions"
          :disabled="form.service === 'master'"
        />
      </VeyFormItem>
      <VeyFormItem class="file-select" :label="t('app.runtimeLog.file')" for="runtime-log-file">
        <VeySelect
          id="runtime-log-file"
          v-model="form.fileId"
          name="runtimeLogFile"
          :options="fileOptions"
          :disabled="filesLoading || !files.length"
        />
      </VeyFormItem>
      <div class="toolbar-actions" data-ui="toolbar-actions" data-slot="actions">
        <VeyButton
          :aria-expanded="filtersExpanded"
          aria-controls="runtime-log-advanced-filters"
          @click="filtersExpanded = !filtersExpanded"
          >{{
            filtersExpanded ? t('app.runtimeLog.collapseFilters') : t('app.runtimeLog.moreFilters')
          }}</VeyButton
        >
        <VeyButton
          type="primary"
          data-ui="query"
          :disabled="!selectedFile || filesLoading || queryLoading"
          @click="queryLogs(false)"
          >{{ t('app.runtimeLog.query') }}</VeyButton
        >
        <VeyButton
          data-ui="refresh-files"
          :disabled="queryLoading || filesLoading"
          @click="refresh"
          >{{ t('common.refresh') }}</VeyButton
        >
      </div>
    </div>

    <div
      v-if="filtersExpanded"
      id="runtime-log-advanced-filters"
      class="advanced-filters"
      data-ui="filters"
      data-slot="controls"
    >
      <VeyFormItem class="level-select" :label="t('app.runtimeLog.level')" for="runtime-log-level">
        <VeySelect
          id="runtime-log-level"
          v-model="form.level"
          name="runtimeLogLevel"
          :options="levelOptions"
        />
      </VeyFormItem>
      <VeyFormItem
        class="advanced-input"
        :label="t('app.runtimeLog.target')"
        for="runtime-log-target"
      >
        <VeyInput
          id="runtime-log-target"
          v-model="form.target"
          name="runtimeLogTarget"
          :aria-label="t('app.runtimeLog.target')"
        />
      </VeyFormItem>
      <VeyFormItem
        class="advanced-input"
        :label="t('app.runtimeLog.keyword')"
        for="runtime-log-keyword"
      >
        <VeyInput
          id="runtime-log-keyword"
          v-model="form.keyword"
          name="runtimeLogKeyword"
          :aria-label="t('app.runtimeLog.keyword')"
          @keyup.enter="queryLogs(false)"
        />
      </VeyFormItem>
    </div>

    <div class="log-shell" data-ui="runtime-log-lines" data-slot="content">
      <div v-if="lines.length" class="log-lines" role="log" aria-live="polite">
        <div
          v-for="line in lines"
          :key="`${line.offset}:${line.timestamp ?? ''}`"
          class="log-line"
          data-slot="log-line"
          role="button"
          tabindex="0"
          @click="activeLine = line"
          @keydown.enter.prevent="activeLine = line"
          @keydown.space.prevent="activeLine = line"
        >
          <time>{{ line.timestamp }}</time>
          <div class="level-cell" data-slot="log-level">
            <VeyTag :type="levelTag(line.level)">{{
              line.level || t('app.runtimeLog.unparsed')
            }}</VeyTag>
          </div>
          <VeyTooltip
            class="log-field-tooltip target-tooltip"
            :text="line.target || ''"
            :disabled="!line.target || !truncatedFields.has(`${line.offset}:target`)"
            position="bottom"
            @pointerover.capture="updateFieldTruncation($event, `${line.offset}:target`)"
          >
            <span class="target" data-slot="log-field">{{ line.target || '' }}</span>
          </VeyTooltip>
          <VeyTooltip
            class="log-field-tooltip"
            :text="line.message"
            :disabled="!truncatedFields.has(`${line.offset}:message`)"
            position="bottom"
            @pointerover.capture="updateFieldTruncation($event, `${line.offset}:message`)"
          >
            <span class="message" data-slot="log-field">{{ line.message }}</span>
          </VeyTooltip>
        </div>
      </div>
      <div
        v-else-if="(!filesLoading || files.length) && (!queryLoading || applied)"
        class="centered"
        data-slot="empty"
      >
        <VeyButton v-if="filesFailed && !files.length" data-ui="retry-files" @click="refresh">{{
          t('common.retry')
        }}</VeyButton>
        <VeyButton v-else-if="queryFailed && !applied" data-ui="retry-query" @click="queryLogs()">{{
          t('common.retry')
        }}</VeyButton>
        <VeyEmpty
          v-else
          :description="
            !files.length
              ? availabilityText
              : !applied
                ? t('app.runtimeLog.selectAndQuery')
                : nextCursor
                  ? t('app.runtimeLog.noMatchesYet')
                  : t('app.runtimeLog.noMatches')
          "
        />
      </div>
      <VeyLoading :loading="(filesLoading && !files.length) || (queryLoading && !applied)" cover />
    </div>
    <div class="log-status" data-slot="footer">
      <span role="status">{{
        filesLoading || queryLoading
          ? t('app.runtimeLog.loading')
          : changed
            ? t('app.runtimeLog.pending')
            : scanTruncated
              ? t('app.runtimeLog.scanTruncated')
              : ''
      }}</span>
      <VeyButton
        v-if="nextCursor"
        data-slot="load-more"
        :disabled="filesLoading || queryLoading || changed"
        @click="queryLogs(true)"
        >{{ t('app.runtimeLog.loadMore') }}</VeyButton
      >
    </div>
    <ApplicationDialog
      :visible="!!activeLine"
      :title="t('app.runtimeLog.lineDetail')"
      data-ui="line-detail"
      width="720px"
      @close="activeLine = undefined"
    >
      <template v-if="activeLine">
        <div class="line-meta">
          {{
            [activeLine.timestamp, activeLine.level, activeLine.target, activeLine.source]
              .filter(Boolean)
              .join(' · ')
          }}
        </div>
        <pre data-slot="message">{{ activeLine.message }}</pre>
      </template>
    </ApplicationDialog>
  </div>
</template>

<style scoped>
.runtime-log {
  container-type: inline-size;
  box-sizing: border-box;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3);
  background: var(--vdl-bg-canvas);
  color: var(--vdl-text-primary);
}
.toolbar,
.advanced-filters {
  display: flex;
  align-items: flex-end;
  flex-wrap: wrap;
  gap: var(--vdl-space-2);
}
.primary-select {
  flex: 0 0 180px;
  inline-size: 180px;
  max-inline-size: 100%;
}
.file-select {
  flex: 1 1 280px;
  min-inline-size: 240px;
}
.toolbar-actions {
  display: flex;
  align-items: flex-end;
  justify-content: flex-end;
  gap: var(--vdl-space-2);
  margin-block-end: var(--vdl-space-4);
  margin-inline-start: auto;
}
.advanced-filters {
  padding-block: var(--vdl-space-2);
  border-block: 1px solid var(--vdl-border-subtle);
}
.level-select {
  flex: 0 0 180px;
}
.advanced-input {
  flex: 1 1 240px;
}
.log-shell {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow: auto;
  border: 1px solid var(--vdl-border-subtle);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-muted);
}
.log-lines {
  min-width: 760px;
  font-family: var(--vdl-font-mono);
  font-size: var(--vdl-font-caption);
}
.log-line {
  display: grid;
  grid-template-columns: 19ch 74px 25ch minmax(0, 1fr);
  align-items: center;
  gap: var(--vdl-space-4);
  padding: var(--vdl-space-2) var(--vdl-space-3);
  border-bottom: 1px solid var(--vdl-border-subtle);
}
.log-line time,
.target {
  color: var(--vdl-text-muted);
}
.log-line time,
.log-field-tooltip,
.target,
.message {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.target,
.message {
  display: block;
}
.level-cell {
  display: flex;
  justify-content: center;
}
.log-line {
  cursor: pointer;
}
.log-line:hover,
.log-line:focus-visible {
  background: var(--vdl-bg-panel);
  outline: 1px solid var(--vdl-primary);
  outline-offset: -1px;
}
.line-meta,
pre {
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}
pre {
  font-family: var(--vdl-font-mono);
}
.centered {
  height: 100%;
  display: grid;
  place-items: center;
}
.log-status {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--vdl-space-2);
  min-height: 38px;
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-caption);
}
@container (max-width: 920px) {
  .toolbar > *,
  .advanced-filters > * {
    flex: 1 1 180px;
  }
  .toolbar-actions {
    flex-basis: 100%;
    margin-inline-start: 0;
  }
}
</style>
