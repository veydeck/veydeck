<script setup lang="ts">
/** 首次读取失败时在原内容区提供重试，具体错误由 Toast 展示。 */
import { useI18n } from 'vue-i18n'
import { VeyButton, VeyEmpty } from '@/components/ui'
defineProps<{ label?: string; busy?: boolean }>()
defineEmits<{ retry: [] }>()
const { t } = useI18n()
</script>
<template>
  <div class="load-failure" data-ui="docker-load-failure">
    <VeyEmpty :description="label || t('app.docker.readFailed')" />
    <VeyButton size="small" :disabled="busy" data-ui="docker-retry" @click="$emit('retry')">{{
      t('common.retry')
    }}</VeyButton>
  </div>
</template>
<style scoped>
.load-failure {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-4);
  min-height: 8rem;
}
</style>
