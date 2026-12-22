<script setup lang="ts">
/** 列表为空或筛选无匹配时，在工具栏下方的可滚动区域内居中显示提示。 */
import { VeyEmpty } from '@/components/ui'

defineProps<{ description: string }>()
</script>

<template>
  <div class="list-empty" data-ui="docker-list-empty">
    <VeyEmpty :description="description" />
  </div>
</template>

<style scoped>
.list-empty {
  display: grid;
  place-items: center;
  min-height: 100%;
}
</style>
