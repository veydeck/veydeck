<script setup lang="ts">
/** 展示当前节点的持续性引擎状态，保留无需 Docker 的目录、版本库和数据视图。 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import { VeyButton } from '@/components/ui'
import type { SuiteDocker } from './useSuiteDocker'

const props = defineProps<{ docker: SuiteDocker; centered?: boolean }>()
const { t } = useI18n()
const busy = computed(() => props.docker.checking || props.docker.starting)
const hint = computed(() => {
  switch (props.docker.status) {
    case 'notInstalled':
      return t('app.suiteCenter.dockerInstallHint')
    case 'notRunning':
      return t('app.suiteCenter.dockerStartHint')
    case 'masked':
      return t('app.docker.install.maskedHint')
    case 'permissionDenied':
      return t('app.docker.install.permissionHint')
    default:
      return t('app.docker.install.unknownHint')
  }
})
</script>

<template>
  <div
    class="docker-notice"
    :class="{ centered }"
    data-ui="suite-docker-notice"
    :data-status="docker.status"
  >
    <VeyIcon v-if="centered" name="package" :size="36" decorative />
    <div role="status" class="docker-notice__message">
      <span v-if="docker.status === 'checking'">{{ t('app.suiteCenter.dockerChecking') }}</span>
      <template v-else>
        <strong>{{ t('app.docker.status.' + docker.status) }}</strong>
        <span>{{ hint }}</span>
      </template>
    </div>
    <div v-if="docker.status !== 'checking'" class="docker-notice__actions">
      <VeyButton
        v-if="docker.status === 'notInstalled'"
        type="primary"
        data-ui="suite-open-docker"
        :disabled="busy"
        @click="docker.openDocker()"
        >{{ t('app.suiteCenter.openDocker') }}</VeyButton
      >
      <VeyButton
        v-if="docker.status === 'notRunning'"
        type="primary"
        data-ui="suite-start-docker"
        :disabled="busy"
        :aria-busy="docker.starting"
        @click="docker.start()"
        >{{ t('app.docker.install.start') }}</VeyButton
      >
      <VeyButton
        data-ui="suite-recheck-docker"
        :disabled="busy"
        :aria-busy="docker.checking"
        @click="docker.recheck(true)"
        >{{ t('app.docker.install.retry') }}</VeyButton
      >
    </div>
  </div>
</template>

<style scoped>
.docker-notice,
.docker-notice__actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--vdl-space-3);
}
.docker-notice {
  padding: var(--vdl-space-3);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-panel);
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-body-sm);
  line-height: 1.5;
  overflow-wrap: anywhere;
}
.docker-notice__message {
  flex: 1 1 14rem;
  min-width: 0;
  display: grid;
  gap: var(--vdl-space-1);
}
.docker-notice strong {
  color: var(--vdl-text-primary);
}
.docker-notice__actions {
  gap: var(--vdl-space-2);
}
.centered {
  flex-direction: column;
  flex-wrap: nowrap;
  margin: auto;
  text-align: center;
  background: none;
  border: none;
}
.centered .docker-notice__message {
  flex: none;
  max-width: 30rem;
  gap: var(--vdl-space-2);
}
.centered strong {
  font-size: var(--vdl-font-title);
}
.centered .docker-notice__actions {
  justify-content: center;
}
</style>
