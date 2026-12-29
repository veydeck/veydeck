<script setup lang="ts">
import { useErrorToast } from '@/composables/useErrorToast'
import { computed, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { dockerApi } from '@/api/modules/docker'
import { useNodeStore } from '@/stores/node'
import { VeyButton, VeyCard, VeyDialog } from '@/components/ui'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import { useDockerInstall } from './composables/useDockerInstall'

const props = defineProps<{ dockerStatusCode: string; checking: boolean }>()
const emit = defineEmits<{ recheck: []; 'install-state-change': [busy: boolean] }>()
const { t } = useI18n()
const nodes = useNodeStore()
const starting = ref(false)
const error = ref('')
const {
  isInstallingDocker,
  showInstallConsole,
  installLogs,
  installSuccess,
  startInstallDocker,
  elapsed,
  consoleElement,
} = useDockerInstall({
  // 探活阶段不改变父组件的展示状态，否则安装控制台会在任务结束前被卸载。
  async fetchDockerAvailability() {
    const result = await dockerApi.forNode(nodes.currentNodeId).fetchStatus()
    return result.success && !!result.data?.dockerAvailable
  },
})
const busy = computed(() => starting.value || isInstallingDocker.value)
watch(busy, (value) => emit('install-state-change', value))
onUnmounted(() => emit('install-state-change', false))
const hint = computed(() => {
  switch (props.dockerStatusCode) {
    case 'notInstalled':
      return t('app.docker.install.notDetectedDesc')
    case 'notRunning':
      return t('app.docker.install.stoppedHint')
    case 'masked':
      return t('app.docker.install.maskedHint')
    case 'permissionDenied':
      return t('app.docker.install.permissionHint')
    default:
      return t('app.docker.install.unknownHint')
  }
})
/** 服务启动不会执行安装脚本。 */
async function start() {
  if (busy.value || props.checking) return
  starting.value = true
  error.value = ''
  try {
    const result = await dockerApi.forNode(nodes.currentNodeId).startService()
    if (result.success) emit('recheck')
    else error.value = result.message || t('common.unknownError')
  } catch (e) {
    error.value = e instanceof Error ? e.message : t('common.unknownError')
  } finally {
    starting.value = false
  }
}
/** 后台任务重开日志时不重复提交安装。 */
async function install() {
  if (isInstallingDocker.value) {
    showInstallConsole.value = true
    return
  }
  if (await startInstallDocker()) emit('recheck')
}
/** 新一轮检测不沿用上次启动失败信息。 */
function recheck() {
  error.value = ''
  emit('recheck')
}
useErrorToast(() => error.value)
</script>
<template>
  <div class="install" data-ui="docker-availability">
    <VeyCard class="status-card" shadow="never">
      <div class="status-body">
        <span class="service-icon"><VeyIcon name="package" :size="32" decorative /></span>
        <h2>{{ t('app.docker.status.' + dockerStatusCode) }}</h2>
        <p role="status">
          {{
            isInstallingDocker ? t('app.docker.install.progressInfo', { seconds: elapsed }) : hint
          }}
        </p>

        <div class="actions">
          <VeyButton
            data-ui="docker-recheck"
            :disabled="checking || busy"
            :aria-busy="checking"
            @click="recheck"
            >{{ t('app.docker.install.retry') }}</VeyButton
          >
          <VeyButton
            v-if="dockerStatusCode === 'notInstalled'"
            type="primary"
            :disabled="checking"
            data-ui="docker-install"
            @click="install"
            >{{
              isInstallingDocker
                ? t('app.docker.install.viewProgress')
                : t('app.docker.install.runBtn')
            }}</VeyButton
          >
          <VeyButton
            v-if="dockerStatusCode === 'notRunning'"
            type="primary"
            :disabled="checking || starting"
            :aria-busy="starting"
            data-ui="docker-start"
            @click="start"
            >{{ t('app.docker.install.start') }}</VeyButton
          >
        </div>
      </div>
    </VeyCard>
    <VeyDialog
      :visible="showInstallConsole"
      :title="t('app.docker.install.consoleTitle')"
      width="680px"
      data-ui="docker-install-console"
      @close="showInstallConsole = false"
    >
      <div ref="consoleElement" class="output" data-native-context-menu>
        <div v-for="(line, index) in installLogs" :key="index">{{ line }}</div>
      </div>
      <template #footer>
        <span v-if="isInstallingDocker">{{
          t('app.docker.install.progressInfo', { seconds: elapsed })
        }}</span>
        <span v-else-if="installSuccess === false" class="failure">{{
          t('app.docker.install.failedInfo')
        }}</span>
        <VeyButton @click="showInstallConsole = false">{{
          isInstallingDocker
            ? t('app.docker.install.closeConsoleBackground')
            : t('app.docker.install.closeConsole')
        }}</VeyButton>
      </template>
    </VeyDialog>
  </div>
</template>
<style scoped>
.install {
  display: flex;
  flex: 1;
  padding: var(--vdl-space-4);
  overflow: auto;
}
.status-card {
  width: min(100%, 30rem);
  margin: auto;
}
.status-body {
  display: flex;
  align-items: center;
  flex-direction: column;
  text-align: center;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-5);
}
.service-icon {
  display: grid;
  place-items: center;
  width: 4rem;
  height: 4rem;
  border-radius: var(--vdl-radius-lg);
  background: var(--vdl-bg-active);
  color: var(--vdl-primary);
}
h2,
p {
  margin: 0;
}
h2 {
  font-size: var(--vdl-font-title);
}
p {
  color: var(--vdl-text-secondary);
  line-height: 1.65;
  overflow-wrap: anywhere;
}
.actions {
  display: flex;
  gap: var(--vdl-space-3);
  flex-wrap: wrap;
  justify-content: center;
  margin-top: var(--vdl-space-2);
}
.output {
  height: min(20rem, 50vh);
  overflow: auto;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  user-select: text;
  font-family: var(--vdl-font-mono);
  background: var(--vdl-bg-canvas);
  border-radius: var(--vdl-radius-md);
  padding: var(--vdl-space-3);
}
.failure {
  color: var(--vdl-danger);
}
</style>
