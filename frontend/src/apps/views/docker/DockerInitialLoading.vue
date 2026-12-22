<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { ref, watch } from 'vue'

const { t } = useI18n()
const props = defineProps<{ loading: boolean }>()
const visible = ref(false)
/** 仅在首次读取超过 300ms 时占位，快速返回或离开时撤销计时。 */
watch(
  () => props.loading,
  (loading, _, cleanup) => {
    visible.value = false
    if (!loading) return
    const timer = setTimeout(() => {
      visible.value = true
    }, 300)
    cleanup(() => clearTimeout(timer))
  },
  { immediate: true },
)
</script>
<template>
  <div
    v-if="visible"
    data-ui="docker-initial-loading"
    class="placeholder"
    role="status"
    :aria-label="t('app.docker.loading')"
  >
    <span v-for="n in 3" :key="n" />
  </div>
</template>
<style scoped>
.placeholder {
  position: absolute;
  inset: 0;
  display: grid;
  align-content: start;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-4);
  background: var(--vdl-bg-panel);
  overflow: hidden;
  pointer-events: none;
}
.placeholder span {
  height: 2.25rem;
  background: var(--vdl-bg-muted);
  border-radius: var(--vdl-radius-md);
}
.placeholder span:last-child {
  width: 65%;
}
</style>
