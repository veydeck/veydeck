<script setup lang="ts">
/** 多文件导入工作台，单包独立请求，批次结束只刷新一次目录。 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { VeyButton, VeyGlassSurface, VeyTag } from '@/components/ui'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import { validateSuitePackage } from './useSuiteCenter'

interface ImportRow {
  id: number
  file: File
  status: 'queue' | 'uploading' | 'failed' | 'done' | 'skipped'
  message?: string
  invalid?: boolean
}
const props = defineProps<{
  upload: (file: File) => Promise<{ valid: boolean; skipped?: boolean; message?: string }>
}>()
const emit = defineEmits<{ back: []; complete: [] }>()
const { t } = useI18n()
const titleElement = ref<HTMLElement>()
const fileInput = ref<HTMLInputElement>()
const rows = ref<ImportRow[]>([])
const busy = defineModel<boolean>('busy', { default: false })
const dragging = ref(false)
let nextId = 0
let closed = false
const pending = computed(() => rows.value.filter((row) => row.status === 'queue').length)
const finished = computed(
  () => rows.value.filter((row) => row.status !== 'queue' && row.status !== 'uploading').length,
)
const statusColors = {
  queue: 'default',
  uploading: 'primary',
  failed: 'danger',
  done: 'success',
  skipped: 'warning',
} as const
const retryable = computed(() => rows.value.some((row) => row.status === 'failed' && !row.invalid))
const summary = computed(() =>
  t('app.suiteCenter.summary', {
    total: rows.value.length,
    done: rows.value.filter((row) => row.status === 'done').length,
    skipped: rows.value.filter((row) => row.status === 'skipped').length,
    failed: rows.value.filter((row) => row.status === 'failed').length,
  }),
)
onMounted(() => titleElement.value?.focus({ preventScroll: true }))
onBeforeUnmount(() => {
  closed = true
})
/** 仅显式返回时恢复导入按钮焦点，侧栏导航保留用户选中的焦点。 */
function goBack() {
  emit('back')
  void nextTick(() =>
    document.querySelector<HTMLElement>('[data-ui="suite-import"]')?.focus({ preventScroll: true }),
  )
}
/** 保留不同文件的独立校验结果，同名包由服务端按版本与摘要判断。 */
function append(files?: FileList | null) {
  dragging.value = false
  if (busy.value || !files) return
  for (const file of Array.from(files)) {
    const check = validateSuitePackage(file)
    rows.value.push({
      id: nextId++,
      file,
      status: check.valid ? 'queue' : 'failed',
      invalid: !check.valid,
      message: check.valid ? '' : t('app.suiteCenter.importValidation.' + check.reason),
    })
  }
  if (fileInput.value) fileInput.value.value = ''
}
/** 两个工作协程各自领取等待项，取消只影响未发出的请求。 */
async function submit(retry = false) {
  if (busy.value) return
  if (retry)
    for (const row of rows.value) if (row.status === 'failed' && !row.invalid) row.status = 'queue'
  if (!pending.value) return
  busy.value = true
  async function worker() {
    while (!closed) {
      const row = rows.value.find((item) => item.status === 'queue')
      if (!row) return
      row.status = 'uploading'
      row.message = ''
      try {
        const result = await props.upload(row.file)
        row.status = result.valid ? (result.skipped ? 'skipped' : 'done') : 'failed'
        row.message =
          result.message || (!result.valid ? t('app.suiteCenter.messages.importFailed') : '')
      } catch {
        row.status = 'failed'
        row.message = t('app.suiteCenter.messages.importFailed')
      }
    }
  }
  try {
    await Promise.all([worker(), worker()])
  } finally {
    busy.value = false
    emit('complete')
  }
}
</script>
<template>
  <section class="import-workspace" data-ui="suite-import-view">
    <VeyGlassSurface
      as="header"
      profile="control"
      class="workspace-toolbar"
      data-ui="suite-import-toolbar"
    >
      <VeyButton
        type="secondary"
        :disabled="busy"
        data-ui="suite-import-header-back"
        @click="goBack"
        ><VeyIcon name="arrow-left" :size="16" decorative />{{ t('common.back') }}</VeyButton
      >
      <h2 ref="titleElement" tabindex="-1">{{ t('app.suiteCenter.importTitle') }}</h2>
    </VeyGlassSurface>
    <div
      class="workspace-list"
      data-slot="body"
      @dragover.prevent="dragging = !busy"
      @dragleave.self="dragging = false"
      @drop.prevent="append($event.dataTransfer?.files)"
    >
      <VeyGlassSurface
        profile="control"
        class="picker"
        :class="{ dragging, standalone: !rows.length }"
        data-slot="package-picker"
      >
        <span class="workspace-icon"
          ><VeyIcon name="upload" :size="rows.length ? 24 : 32" decorative
        /></span>
        <div class="workspace-identity">
          <strong>{{ t('app.suiteCenter.dropPackages') }}</strong>
          <span>{{ t('app.suiteCenter.batchHint') }}</span>
        </div>
        <input
          id="suite-package-file"
          ref="fileInput"
          class="import-workspace__native-input"
          type="file"
          hidden
          multiple
          accept=".vsp"
          :disabled="busy"
          @change="append(fileInput?.files)"
        />
        <VeyButton
          :type="rows.length ? 'secondary' : 'primary'"
          :disabled="busy"
          data-ui="suite-file-select"
          @click="fileInput?.click()"
          >{{
            t(rows.length ? 'app.suiteCenter.importAnother' : 'app.suiteCenter.selectPackage')
          }}</VeyButton
        >
      </VeyGlassSurface>
      <div
        v-for="row in rows"
        :key="row.id"
        class="workspace-item"
        data-ui="suite-import-row"
        :data-status="row.status"
      >
        <span class="workspace-icon"><VeyIcon name="package" :size="21" decorative /></span>
        <div class="workspace-identity">
          <strong data-slot="selected-package">{{ row.file.name }}</strong>
          <span>{{ (row.file.size / 1024).toFixed(1) }} KiB</span>
          <span v-if="row.message" :role="row.status === 'failed' ? 'alert' : undefined">{{
            row.message
          }}</span>
        </div>
        <div class="workspace-actions">
          <VeyTag effect="light" :type="statusColors[row.status]">{{
            t('app.suiteCenter.' + row.status)
          }}</VeyTag>
          <VeyButton
            v-if="row.status === 'queue' || row.status === 'failed'"
            size="small"
            type="secondary"
            @click="rows = rows.filter((item) => item.id !== row.id)"
            >{{ t('app.suiteCenter.remove') }}</VeyButton
          >
        </div>
      </div>
    </div>
    <footer v-if="rows.length" data-slot="import-actions">
      <div class="summary" aria-live="polite">
        <strong>{{ t('app.suiteCenter.pendingImports', { count: pending }) }}</strong>
        <span v-if="finished || busy">{{ summary }}</span>
        <progress
          v-if="busy"
          :value="finished"
          :max="rows.length"
          :aria-label="t('app.suiteCenter.uploading')"
        />
      </div>
      <VeyButton
        v-if="busy && pending"
        type="secondary"
        @click="rows = rows.filter((item) => item.status !== 'queue')"
        >{{ t('app.suiteCenter.cancelPending') }}</VeyButton
      >
      <VeyButton
        v-if="retryable && !busy"
        data-ui="suite-retry-import"
        type="secondary"
        @click="submit(true)"
        >{{ t('app.suiteCenter.retryFailed') }}</VeyButton
      >
      <VeyButton
        type="primary"
        data-ui="suite-confirm-import"
        :disabled="busy || !pending"
        :loading="busy"
        @click="submit()"
        >{{ t('common.import') }}</VeyButton
      >
    </footer>
  </section>
</template>
<style scoped src="./suiteWorkspace.css"></style>
<style scoped>
.picker {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-3);
  flex-wrap: wrap;
  padding: var(--vdl-space-5);
  border: 1px dashed var(--vdl-border-strong);
  border-radius: var(--vdl-radius-lg);
}
.picker .workspace-icon {
  width: 3rem;
}
.picker.dragging {
  border-color: var(--vdl-primary);
  background: var(--vdl-bg-active);
}
.picker.standalone {
  flex-direction: column;
  flex-wrap: nowrap;
  width: min(100%, 30rem);
  box-sizing: border-box;
  margin: auto;
  padding: clamp(1.5rem, 5%, 3rem) var(--vdl-space-5);
  gap: var(--vdl-space-5);
  border-radius: var(--vdl-radius-lg);
  border-style: solid;
  text-align: center;
}
.standalone .workspace-icon {
  width: 4rem;
  border-radius: var(--vdl-radius-lg);
}
.standalone .workspace-identity {
  flex: none;
  gap: var(--vdl-space-2);
}
.standalone strong {
  font-size: var(--vdl-font-title);
}
[data-status='failed'] {
  border-color: var(--vdl-danger);
}
footer {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3) var(--vdl-space-4);
  background: var(--vdl-bg-card);
  border-top: 1px solid var(--vdl-border-subtle);
}
.summary {
  display: flex;
  flex: 1 1 auto;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--vdl-space-2) var(--vdl-space-4);
  color: var(--vdl-text-secondary);
}
.summary strong {
  color: var(--vdl-primary);
  font-size: var(--vdl-font-body);
}
progress {
  width: min(100%, 10rem);
  height: var(--vdl-space-2);
  accent-color: var(--vdl-primary);
}
</style>
