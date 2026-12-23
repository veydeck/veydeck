<script setup lang="ts">
/** 分区等待占位始终保留空间，慢请求才挂载指示器，避免短请求闪烁。 */
import { onMounted, onBeforeUnmount, ref } from 'vue'
import { VeyLoading } from '@/components/ui'

defineProps<{ text: string }>()
const visible = ref(false)
let timer: number | undefined
onMounted(() => {
  timer = window.setTimeout(() => {
    visible.value = true
  }, 200)
})
onBeforeUnmount(() => window.clearTimeout(timer))
</script>

<template>
  <div class="settings-loading" data-ui="settings-loading" aria-busy="true">
    <VeyLoading v-if="visible" loading :text="text" />
  </div>
</template>

<style scoped>
.settings-loading {
  flex: 1;
  display: grid;
  place-items: center;
  min-height: 120px;
  --vdl-bg-backdrop: transparent;
}
</style>
