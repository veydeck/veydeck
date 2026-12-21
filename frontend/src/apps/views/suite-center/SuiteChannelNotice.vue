<script setup lang="ts">
/** 正式通道中的测试套件引导。仅打开设置，通道变更仍需管理员确认。 */
import { useI18n } from 'vue-i18n'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import { VeyButton, VeyCard } from '@/components/ui'

defineProps<{ suites: number; compact?: boolean }>()
defineEmits<{ settings: [] }>()
const { t } = useI18n()
</script>

<template>
  <VeyCard
    class="channel-notice"
    :class="{ 'channel-notice--compact': compact }"
    :glass="false"
    :content-style="{ padding: '0' }"
    shadow="never"
    data-ui="hidden-prereleases"
    :data-slot="compact ? 'compact' : 'empty'"
  >
    <div class="channel-notice__body">
      <span class="channel-notice__icon">
        <VeyIcon name="package" :size="compact ? 20 : 32" decorative />
      </span>
      <div class="channel-notice__copy">
        <strong>{{ t('app.suiteCenter.testChannelSuites', { suites }, suites) }}</strong>
        <p v-if="!compact">{{ t('app.suiteCenter.testChannelHint') }}</p>
      </div>
      <VeyButton
        :type="compact ? 'secondary' : 'primary'"
        :size="compact ? 'small' : 'default'"
        data-ui="suite-notice-settings"
        @click="$emit('settings')"
      >
        <VeyIcon name="settings" :size="16" decorative />
        {{ t('app.suiteCenter.channelSettings') }}
      </VeyButton>
    </div>
  </VeyCard>
</template>

<style scoped>
.channel-notice {
  width: min(100%, 26rem);
  min-width: 0;
}

.channel-notice__body {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--vdl-space-5);
  padding: var(--vdl-space-8) var(--vdl-space-5);
  text-align: center;
}

.channel-notice__icon {
  display: grid;
  place-items: center;
  flex: none;
  width: 3.5rem;
  aspect-ratio: 1;
  border-radius: var(--vdl-radius-lg);
  background: var(--vdl-bg-active);
  color: var(--vdl-primary);
}

.channel-notice__copy {
  overflow-wrap: anywhere;
  text-wrap: balance;
}

.channel-notice__copy strong {
  font-size: var(--vdl-font-title);
  font-weight: 600;
  line-height: 1.4;
  color: var(--vdl-text-primary);
}

.channel-notice__copy p {
  margin: var(--vdl-space-2) 0 0;
  font-size: var(--vdl-font-body);
  color: var(--vdl-text-secondary);
  line-height: 1.65;
}

.channel-notice--compact {
  width: 100%;
  margin-bottom: var(--vdl-space-3);
}

.channel-notice--compact .channel-notice__body {
  flex-flow: row wrap;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3) var(--vdl-space-4);
  text-align: start;
}

.channel-notice--compact .channel-notice__icon {
  width: 2rem;
  border-radius: var(--vdl-radius-md);
}

.channel-notice--compact .channel-notice__copy {
  flex: 1 1 12rem;
}

.channel-notice--compact strong {
  font-size: var(--vdl-font-body);
}
</style>
