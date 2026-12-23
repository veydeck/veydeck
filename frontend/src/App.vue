<script setup lang="ts">
import { RouterView } from 'vue-router'
import { useI18n } from 'vue-i18n'
import VeyToast from './components/ui/VeyToast.vue'
import VeyModal from './components/ui/VeyModal.vue'
import { useToastStore } from './stores/toast'
import { useConfirmationModalStore } from './stores/confirmation-modal'

const { t } = useI18n()
const toastStore = useToastStore()
const modalStore = useConfirmationModalStore()
</script>

<template>
  <Suspense>
    <template #default>
      <RouterView />
    </template>
    <template #fallback>
      <div class="app-loading">Loading...</div>
    </template>
  </Suspense>

  <!-- 全局 UI 组件 -->
  <VeyToast
    :toasts="
      toastStore.activeNotifications.map((n) => ({
        id: String(n.id),
        type: n.type,
        title: n.title || t(`notification.title.${n.type}`),
        message: n.message,
      }))
    "
    @close="(id) => toastStore.removeNotification(Number(id))"
  />
  <VeyModal
    :visible="modalStore.modalData.isVisible"
    :title="modalStore.modalData.title"
    :message="modalStore.modalData.message"
    :confirm-text="modalStore.modalData.confirmText"
    :cancel-text="modalStore.modalData.cancelText"
    :type="modalStore.modalData.type"
    data-ui="global-confirmation-modal"
    style="z-index: calc(var(--vdl-z-index-modal) + 10)"
    @confirm="modalStore.handleModalResponse(true)"
    @cancel="modalStore.handleModalResponse(false)"
  />
</template>

<style>
html,
body {
  margin: 0;
  padding: 0;
  width: 100%;
  height: 100%;
  overflow: hidden; /* 隐藏 body 级别的滚动条，交给子组件控制 */
  box-sizing: border-box; /* 使用 border-box 确保 padding 不会增加尺寸 */
}
#app {
  width: 100%;
  height: 100%;
}
.app-loading {
  width: 100%;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-body);
}
/* 确认信息中的完整资源 ID 和多行清单应可读，且不能挤出操作按钮。 */
[data-ui='global-confirmation-modal'] .vl-modal-message {
  white-space: pre-line;
  overflow-wrap: anywhere;
  max-height: 50dvh;
  overflow-y: auto;
}
</style>
