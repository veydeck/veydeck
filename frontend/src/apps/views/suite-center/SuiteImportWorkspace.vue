<script setup lang="ts">
/** 多文件导入工作台，单包独立请求，批次结束只刷新一次目录。 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { VeyButton, VeyTag } from '@/components/ui'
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
const busy = ref(false)
const dragging = ref(false)
let nextId = 0
let closed = false
const pending = computed(() => rows.value.some((row) => row.status === 'queue'))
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
  void nextTick(() =>
    document.querySelector<HTMLElement>('[data-ui="suite-import"]')?.focus({ preventScroll: true }),
  )
})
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
    <header>
      <VeyButton
        type="secondary"
        :disabled="busy"
        data-ui="suite-import-header-back"
        @click="emit('back')"
        >{{ t('common.back') }}</VeyButton
      >
      <h2 ref="titleElement" tabindex="-1">{{ t('app.suiteCenter.importTitle') }}</h2>
    </header>
    <div
      class="body"
      data-slot="body"
      @dragover.prevent="dragging = !busy"
      @dragleave.self="dragging = false"
      @drop.prevent="append($event.dataTransfer?.files)"
    >
      <div class="picker" :class="{ dragging }" data-slot="package-picker">
        <span>{{ t('app.suiteCenter.batchHint') }}</span>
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
          type="secondary"
          :disabled="busy"
          data-ui="suite-file-select"
          @click="fileInput?.click()"
          >{{
            t(rows.length ? 'app.suiteCenter.importAnother' : 'app.suiteCenter.selectPackage')
          }}</VeyButton
        >
      </div>
      <div v-if="!rows.length" class="empty" data-slot="selected-package">
        {{ t('app.suiteCenter.noPackageSelected') }}
      </div>
      <div v-for="row in rows" :key="row.id" class="row" data-ui="suite-import-row">
        <div class="name">
          <strong data-slot="selected-package">{{ row.file.name }}</strong>
          <small :role="row.status === 'failed' ? 'alert' : undefined"
            >{{ (row.file.size / 1024).toFixed(1) }} KiB {{ row.message }}</small
          >
        </div>
        <VeyTag
          effect="plain"
          :type="row.status === 'failed' ? 'danger' : row.status === 'done' ? 'success' : 'default'"
          >{{ t('app.suiteCenter.' + row.status) }}</VeyTag
        >
        <VeyButton
          v-if="row.status === 'queue' || row.status === 'failed'"
          size="small"
          type="secondary"
          @click="rows = rows.filter((item) => item.id !== row.id)"
          >{{ t('app.suiteCenter.remove') }}</VeyButton
        >
      </div>
    </div>
    <footer>
      <span aria-live="polite">{{ summary }}</span>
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
<style scoped>
.import-workspace {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
  background: var(--vdl-bg-panel);
  font: var(--vdl-font-body-sm);
}
header,
footer,
.row,
.picker {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-4);
  border-bottom: 1px solid var(--vdl-border-subtle);
}
h2 {
  font: var(--vdl-font-title);
  margin: 0;
}
.body {
  overflow: auto;
  flex: 1;
  padding: var(--vdl-space-4);
}
.picker {
  justify-content: space-between;
  border: 1px dashed var(--vdl-border-strong);
  border-radius: var(--vdl-radius-lg);
  background: var(--vdl-bg-canvas);
}
.dragging {
  border-color: var(--vdl-primary);
  background: var(--vdl-bg-active);
}
.name,
footer span {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
}
small {
  display: block;
  margin-top: var(--vdl-space-1);
  color: var(--vdl-text-secondary);
}
.empty {
  text-align: center;
  color: var(--vdl-text-secondary);
  padding: var(--vdl-space-5);
}
footer {
  flex-wrap: wrap;
  border-top: 1px solid var(--vdl-border-subtle);
}
</style>
