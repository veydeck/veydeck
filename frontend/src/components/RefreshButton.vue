<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import { VeyButton } from '@/components/ui'

defineProps<{ busy: boolean; disabled?: boolean }>()
const { t } = useI18n()
</script>

<template>
  <VeyButton
    type="secondary"
    :disabled="disabled || busy"
    :aria-busy="busy"
    :aria-label="t('common.refresh')"
    :title="t('common.refresh')"
  >
    <VeyIcon name="refresh" :size="16" decorative class="request-icon" />
  </VeyButton>
</template>

<style scoped>
/* 短请求不启动动画，长请求只旋转原图标。 */
@media (prefers-reduced-motion: no-preference) {
  [aria-busy='true'] .request-icon {
    animation: rotate-request 1s linear 300ms infinite;
  }
}
@keyframes rotate-request {
  to {
    transform: rotate(1turn);
  }
}
</style>
