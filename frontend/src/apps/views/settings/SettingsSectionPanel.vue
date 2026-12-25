<script setup lang="ts">
/**
 * @file SettingsSectionPanel.vue
 * @description 设置应用分区的统一页面骨架。
 */
import { VeyCard } from '@/components/ui'

defineProps<{
  title: string
  page: string
}>()
</script>

<template>
  <VeyCard class="settings-section-panel" :data-page="page" shadow="never" full-height>
    <template #header>
      <div class="settings-section-header" data-slot="header">
        <h2>{{ title }}</h2>
        <div v-if="$slots.actions" class="settings-section-actions" data-slot="actions">
          <slot name="actions" />
        </div>
      </div>
    </template>
    <div class="settings-section-content" data-slot="content">
      <slot />
    </div>
  </VeyCard>
</template>

<style scoped>
.settings-section-panel {
  min-height: 0;
}

.settings-section-header {
  /* 为小号操作按钮预留高度，切换分区时标题栏保持等高。 */
  min-height: 24px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--vdl-space-3);
}

.settings-section-header h2 {
  margin: 0;
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-subtitle);
  font-weight: 700;
}

.settings-section-actions {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
}

.settings-section-content {
  flex: 1;
  min-height: 0;
  overflow: auto;
  scrollbar-gutter: stable;
  padding: var(--vdl-space-5) var(--vdl-space-6);
}

@container (max-width: 940px) {
  .settings-section-content {
    padding: var(--vdl-space-4);
  }
}
</style>
