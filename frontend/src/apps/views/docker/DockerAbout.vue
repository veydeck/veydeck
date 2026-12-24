<script setup lang="ts">
import { useErrorToast } from '@/composables/useErrorToast'
import DockerLoadFailure from './DockerLoadFailure.vue'
import DockerInitialLoading from './DockerInitialLoading.vue'
/** Docker 关于页面，展示引擎信息、磁盘用量及清理操作。 */
import { VeyButton, VeyDescriptions, VeyEmpty } from '@/components/ui'
import { useDockerStore } from '@/stores/docker'
import { computed, onMounted } from 'vue'
import { useI18n } from 'vue-i18n'

const { t, locale } = useI18n()
const store = useDockerStore()
const cleanupResources = ['images', 'containers', 'networks'] as const

const systemInfoItems = computed(() => [
  {
    label: t('app.docker.about.systemInfo.version'),
    value: store.systemInfo?.ServerVersion || '-',
  },
  { label: t('app.docker.about.systemInfo.driver'), value: store.systemInfo?.Driver || '-' },
])

const diskCategories = computed(() => {
  const usage = store.diskUsage
  if (!usage) return []
  return [
    { key: 'images', label: t('app.docker.about.disk.images'), value: usage.images },
    { key: 'containers', label: t('app.docker.about.disk.containers'), value: usage.containers },
    { key: 'volumes', label: t('app.docker.about.disk.volumes'), value: usage.volumes },
    { key: 'buildCache', label: t('app.docker.about.disk.buildCache'), value: usage.buildCache },
  ]
})

/** 按 Docker CLI 的十进制单位和四位有效数字格式化磁盘容量。 */
function formatDockerDiskBytes(bytes: number) {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0B'
  const units = ['B', 'kB', 'MB', 'GB', 'TB', 'PB']
  const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1000)), units.length - 1)
  const value = bytes / 1000 ** index
  return `${Number(value.toPrecision(4))}${units[index]}`
}

/** 按当前语言显示磁盘统计的更新时间。 */
function formatTimestamp(timestamp?: number | null) {
  if (!timestamp) return '-'
  return new Intl.DateTimeFormat(locale.value, {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  }).format(new Date(timestamp * 1000))
}

onMounted(() => {
  void Promise.all([store.fetchDockerInfo(), store.fetchDockerDiskUsage()])
})
useErrorToast(() => store.systemInfoError)
useErrorToast(() => store.diskUsageError)
</script>

<template>
  <div class="docker-about" data-page="docker-about">
    <DockerLoadFailure
      v-if="store.systemInfoError && !store.systemInfo"
      @retry="store.fetchDockerInfo()"
    />
    <div class="system-panel" data-ui="system-info">
      <VeyDescriptions v-if="store.systemInfo" :items="systemInfoItems" :column="2" border />
      <DockerInitialLoading :loading="store.systemInfoLoading && !store.systemInfo" />
    </div>

    <div class="disk-panel" data-ui="disk-usage">
      <div class="panel-heading">
        <h3>{{ t('app.docker.about.disk.title') }}</h3>
        <span
          >{{ t('app.docker.about.updatedAt') }}:
          {{ formatTimestamp(store.diskUsage?.collectedAt) }}</span
        >
      </div>
      <DockerLoadFailure
        v-if="store.diskUsageError && !store.diskUsage"
        @retry="store.fetchDockerDiskUsage()"
      />
      <div v-if="diskCategories.length" class="disk-grid">
        <div v-for="category in diskCategories" :key="category.key" class="disk-item">
          <span class="disk-label">{{ category.label }}</span>
          <strong>{{ formatDockerDiskBytes(category.value.sizeBytes) }}</strong>
          <span>
            {{ t('app.docker.about.disk.reclaimable') }}:
            {{ formatDockerDiskBytes(category.value.reclaimableBytes) }}
          </span>
          <span>{{ category.value.activeCount }}/{{ category.value.totalCount }}</span>
        </div>
      </div>
      <VeyEmpty
        v-else-if="!store.diskUsageLoading && !store.diskUsageError"
        :description="t('app.docker.about.noData')"
      />
      <DockerInitialLoading :loading="store.diskUsageLoading && !store.diskUsage" />
    </div>

    <div class="cleanup-panel" data-ui="system-cleanup">
      <h3>{{ t('app.docker.about.cleanup.title') }}</h3>
      <div
        v-for="resource in cleanupResources"
        :key="resource"
        class="cleanup-row"
        :data-slot="resource"
      >
        <div>
          <strong>{{ t(`app.docker.about.cleanup.${resource}.title`) }}</strong>
          <p>{{ t(`app.docker.about.cleanup.${resource}.desc`) }}</p>
        </div>
        <VeyButton
          type="danger"
          :data-ui="`prune-${resource}`"
          :aria-busy="store.pruning === resource"
          :disabled="!!store.pruning || !store.dockerAvailable"
          @click="store.handlePrune(resource)"
        >
          {{ t(`app.docker.about.cleanup.${resource}.action`) }}
        </VeyButton>
      </div>
    </div>
  </div>
</template>

<style scoped>
.docker-about {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-4);
  padding: var(--vdl-space-3) var(--vdl-space-4) var(--vdl-space-4);
}
.system-panel,
.disk-panel {
  position: relative;
}
.panel-heading,
.cleanup-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--vdl-space-4);
}
.panel-heading h3,
.cleanup-panel h3 {
  margin: 0;
  font-size: var(--vdl-font-subtitle);
}
.disk-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  margin-top: var(--vdl-space-3);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  overflow: hidden;
}
.disk-item {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: var(--vdl-space-1);
  padding: var(--vdl-space-3);
  border-right: 1px solid var(--vdl-border-subtle);
}
.disk-item:last-child {
  border-right: 0;
}
.disk-item strong {
  font-size: var(--vdl-font-title);
}
.cleanup-panel {
  padding-top: var(--vdl-space-4);
  border-top: 1px solid var(--vdl-border-subtle);
}
.cleanup-row {
  padding: var(--vdl-space-3) 0;
}
.cleanup-row + .cleanup-row {
  border-top: 1px solid var(--vdl-border-subtle);
}
.cleanup-row > button {
  flex-shrink: 0;
}
.cleanup-panel p {
  margin: var(--vdl-space-1) 0 0;
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-body-sm);
}

.panel-heading span,
.disk-item span {
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-body-sm);
}

@container docker-content (max-width: 920px) {
  .disk-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .disk-item:nth-child(2) {
    border-right: 0;
  }
  .disk-item:nth-child(-n + 2) {
    border-bottom: 1px solid var(--vdl-border-subtle);
  }
}

@container docker-content (max-width: 640px) {
  .disk-grid {
    grid-template-columns: 1fr;
  }
  .disk-item {
    border-right: 0;
    border-bottom: 1px solid var(--vdl-border-subtle);
  }
  .disk-item:last-child {
    border-bottom: 0;
  }
  .cleanup-row {
    gap: var(--vdl-space-2);
    align-items: flex-start;
    flex-direction: column;
  }
}
</style>
