<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { localizeErrorSummary } from '@/api/error'
import type {
  SuiteCatalogItem,
  SuiteInstanceSummary,
  SuiteInstallTaskResponse,
} from '@/api/interface/suites'
import { VeyTag } from '@/components/ui'
import AppIcon from '@/components/icons/AppIcon.vue'

const { t } = useI18n()

const props = defineProps<{
  library?: boolean
  failure?: SuiteInstallTaskResponse
  suite: SuiteCatalogItem
  instance?: SuiteInstanceSummary
  statusLabel: string
  statusType: 'primary' | 'success' | 'warning' | 'danger' | 'info' | 'default'
}>()

/** 实例信息始终对应已安装包，避免新导入版本替换现有入口信息。 */
const display = computed(() => {
  return (
    (!props.library &&
      props.suite.versions.find((item) => item.packageId === props.instance?.packageId)) ||
    props.suite
  )
})
defineEmits<{
  select: []
}>()
</script>

<template>
  <article class="suite-card" data-ui="suite-card" :data-slot="suite.suiteId">
    <button
      type="button"
      class="suite-card__main"
      :aria-label="
        suite.hasUpdate && !library
          ? display.name + ' · ' + t('app.suiteCenter.updateAvailable')
          : display.name
      "
      @click="$emit('select')"
    >
      <div class="suite-card__head">
        <AppIcon :name="display.icon" :size="44" :label="display.name" />
        <div class="suite-card__identity">
          <div class="suite-card__title">
            <span>{{ display.name }}</span>
            <span
              v-if="suite.hasUpdate && !library"
              class="suite-update"
              data-ui="suite-update"
              :title="t('app.suiteCenter.updateAvailable')"
              aria-hidden="true"
            ></span>
          </div>
          <div v-if="library" data-slot="suite-version-summary">
            {{
              t('app.suiteCenter.storage', {
                size:
                  (suite.versions.reduce((sum, v) => sum + v.sizeBytes, 0) / 1048576).toFixed(2) +
                  ' MiB',
              })
            }}
            · {{ t('app.suiteCenter.storedVersions', { count: suite.versions.length }) }}
          </div>
        </div>
        <VeyTag
          v-if="library && suite.versions.every((v) => v.prerelease)"
          type="warning"
          effect="light"
          >{{ t('app.suiteCenter.prerelease') }}</VeyTag
        >
        <VeyTag v-else-if="!library" data-ui="suite-status" :type="statusType" effect="light">
          <span>{{ statusLabel }}</span>
        </VeyTag>
      </div>
      <div class="suite-card__summary">{{ display.summary }}</div>
      <div
        v-if="suite.versions.some((v) => v.conflictingChecksum)"
        class="suite-card__error"
        data-ui="suite-conflict"
      >
        {{ t('app.suiteCenter.sourceConflict') }}
      </div>
      <div v-if="failure && !library" class="suite-card__error" role="status">
        {{
          localizeErrorSummary(failure.errorCode, failure.error) ||
          t('app.suiteCenter.messages.installFailed')
        }}
      </div>
      <div v-else-if="instance?.lastError && !library" class="suite-card__error" role="status">
        {{ instance.lastError }}
      </div>
    </button>
  </article>
</template>

<style scoped>
.suite-card {
  display: grid;
  gap: var(--vdl-space-3);
  min-width: 0;
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-lg);
  background: var(--vdl-bg-card);
  transition:
    border-color 160ms ease,
    background-color 160ms ease;
}

.suite-card:hover {
  border-color: var(--vdl-border-strong);
  background: var(--vdl-bg-hover);
}

.suite-card__main {
  display: grid;
  grid-template-rows: auto 1fr;
  gap: var(--vdl-space-3);
  width: 100%;
  min-width: 0;
  padding: var(--vdl-space-4);
  border: 0;
  border-radius: inherit;
  color: inherit;
  font: inherit;
  text-align: left;
  background: transparent;
  cursor: pointer;
}

.suite-card__main:focus-visible {
  outline: 2px solid var(--vdl-primary);
  outline-offset: var(--vdl-space-2);
}

.suite-card__head {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-3);
  min-width: 0;
}

[data-ui='suite-status'] {
  flex-shrink: 0;
  border-color: color-mix(in srgb, currentColor 32%, transparent);
  border-radius: var(--vdl-radius-md);
  font-weight: 500;
}

/* 标签保留状态色，文字混入主题前景色，提升浅色背景上的可读性。 */
[data-ui='suite-status'] > span {
  color: color-mix(in srgb, currentColor 48%, var(--vdl-text-primary));
}

.suite-card__identity {
  min-width: 0;
  flex: 1;
}

.suite-update {
  flex: 0 0 0.55rem;
  height: 0.55rem;
  border-radius: 50%;
  background: var(--vdl-success);
}
.suite-card__title {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-subtitle);
  font-weight: 600;
}
.suite-card__title > span:first-child {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.suite-card__summary,
.suite-card__error {
  overflow: hidden;
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-body-sm);
  text-overflow: ellipsis;
}

.suite-card__summary {
  display: -webkit-box;
  min-height: 2.5em;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
}

.suite-card__error {
  color: var(--vdl-danger);
  white-space: nowrap;
}
</style>
