<script setup lang="ts">
/**
 * @file NetworkSettings.vue
 * @description Master 监听地址与节点默认回连地址设置。
 */

import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { veydeckApi } from '@/api/modules/veydeck'
import { VeyAlert, VeyButton, VeyFormItem, VeyInput, VeySelect } from '@/components/ui'
import { useToastStore } from '@/stores/toast'
import ApplicationConfirmationDialog from '@/components/layout/ApplicationConfirmationDialog.vue'
import { useApplicationConfirmation } from '@/composables/useApplicationConfirmation'
import SettingsLoading from './SettingsLoading.vue'
import SettingsSectionPanel from './SettingsSectionPanel.vue'

const emit = defineEmits<{
  busyChange: [busy: boolean]
  dirtyChange: [dirty: boolean]
}>()

interface InterfaceOption {
  value: string
  label: string
}

const { t } = useI18n()
const toastStore = useToastStore()
const loading = ref(false)
const saving = ref(false)
const { confirmationState, showConfirmation, handleConfirmationResponse } =
  useApplicationConfirmation()
const failed = ref(false)
const hostError = ref('')
const portError = ref('')
const form = ref({ host: '', port: 0, publicHost: '' })
const loadedSnapshot = ref<typeof form.value>()
const fetchedInterfaces = ref<InterfaceOption[]>([])
const busy = computed(() => loading.value || saving.value)
const restartRequired = computed(
  () =>
    !!loadedSnapshot.value &&
    (form.value.host !== loadedSnapshot.value.host ||
      form.value.port !== loadedSnapshot.value.port),
)
const dirty = computed(
  () =>
    !!loadedSnapshot.value &&
    (restartRequired.value || form.value.publicHost.trim() !== loadedSnapshot.value.publicHost),
)

watch(
  () => form.value.port,
  () => {
    portError.value = ''
  },
)
watch(
  () => form.value.host,
  () => {
    hostError.value = ''
  },
)
watch(busy, (value) => emit('busyChange', value), { immediate: true })
watch(dirty, (value) => emit('dirtyChange', value), { immediate: true })

const interfaceOptions = computed<InterfaceOption[]>(() => {
  const items = [...fetchedInterfaces.value]
  if (form.value.host && !items.some((item) => item.value === form.value.host))
    items.push({ value: form.value.host, label: form.value.host })
  return items.map((item) => {
    if (item.value === '::')
      return { value: item.value, label: t('app.settings.network.interfaceOptions.dualStack') }
    if (item.value === '0.0.0.0')
      return { value: item.value, label: t('app.settings.network.interfaceOptions.ipv4Only') }
    return item
  })
})

/** 加载监听配置和可用网卡地址。 */
const loadConfig = async () => {
  if (busy.value) return
  loading.value = true
  failed.value = false
  try {
    const [interfacesResponse, configResponse] = await Promise.all([
      veydeckApi.fetchInterfaces(),
      veydeckApi.fetchNetwork(),
    ])
    if (!interfacesResponse.success || !interfacesResponse.data)
      throw new Error(interfacesResponse.message)
    fetchedInterfaces.value = interfacesResponse.data.map((item) => ({
      value: item.ip,
      label: item.label,
    }))
    if (!configResponse.success || !configResponse.data) {
      throw new Error(configResponse.message || t('app.settings.network.loadFailed'))
    }
    form.value = {
      host: configResponse.data.host,
      port: configResponse.data.port,
      publicHost: configResponse.data.publicHost || '',
    }
    loadedSnapshot.value = { ...form.value }
  } catch {
    failed.value = true
    toastStore.error(t('app.settings.network.loadFailed'))
  } finally {
    loading.value = false
  }
}

/** 确认网络差异后提交，仅监听配置变化时随服务重启跳转。 */
const saveConfig = async () => {
  if (busy.value || !dirty.value || !loadedSnapshot.value) return
  hostError.value = form.value.host.trim() ? '' : t('app.settings.network.validationHost')
  portError.value =
    Number.isInteger(form.value.port) && form.value.port >= 1 && form.value.port <= 65535
      ? ''
      : t('app.settings.network.validationPort')
  if (hostError.value || portError.value) return

  saving.value = true
  try {
    const original = loadedSnapshot.value
    const next = {
      host: form.value.host.trim(),
      port: form.value.port,
      publicHost: form.value.publicHost.trim(),
    }
    const restart = restartRequired.value
    const changes = (['host', 'port', 'publicHost'] as const)
      .filter((key) => original[key] !== next[key])
      .map((key) =>
        [
          t('app.settings.network.' + key),
          original[key] || t('common.none'),
          '→',
          next[key] || t('common.none'),
        ].join(' '),
      )
    const message = [
      ...changes,
      t(restart ? 'app.settings.network.warning' : 'app.settings.network.hostOnly'),
    ].join('\n')
    if (
      !(await showConfirmation(
        message,
        t('app.settings.network.confirm'),
        t(restart ? 'app.settings.network.save' : 'common.save'),
        t('common.cancel'),
        restart ? 'danger' : 'primary',
      ))
    )
      return
    const response = await veydeckApi.updateNetwork({
      ...next,
      publicHost: next.publicHost || null,
    })
    if (!response.success || !response.data) throw new Error(response.message)
    form.value = next
    loadedSnapshot.value = { ...next }
    toastStore.success(
      t(restart ? 'app.settings.network.saveSuccess' : 'app.settings.network.hostSaved'),
    )
    if (restart) {
      const nextUrl = response.data.nextUrl
      window.setTimeout(() => window.location.replace(nextUrl), 400)
    }
  } catch {
    toastStore.error(t('app.settings.network.saveFailed'))
  } finally {
    saving.value = false
  }
}

onMounted(() => void loadConfig())
</script>

<template>
  <SettingsSectionPanel :title="t('app.settings.network.label')" page="settings-network">
    <div class="network-form" data-ui="network-form">
      <p class="description">{{ t('app.settings.network.description') }}</p>
      <VeyButton v-if="failed" data-ui="network-retry" @click="loadConfig">{{
        t('common.retry')
      }}</VeyButton>
      <template v-if="loadedSnapshot">
        <VeyFormItem
          :label="t('app.settings.network.host')"
          for="settings-network-host"
          :error="hostError"
        >
          <VeySelect
            :disabled="saving"
            id="settings-network-host"
            v-model="form.host"
            name="settingsNetworkHost"
            :options="interfaceOptions"
          />
        </VeyFormItem>
        <VeyFormItem
          :label="t('app.settings.network.port')"
          for="settings-network-port"
          :error="portError"
        >
          <VeyInput
            :disabled="saving"
            id="settings-network-port"
            v-model.number="form.port"
            name="settingsNetworkPort"
            type="number"
            :min="1"
            :max="65535"
          />
        </VeyFormItem>
        <VeyFormItem
          :label="t('app.settings.network.publicHost')"
          for="settings-network-public-host"
        >
          <VeyInput
            :disabled="saving"
            id="settings-network-public-host"
            v-model="form.publicHost"
            name="settingsNetworkPublicHost"
            :placeholder="t('app.settings.network.publicHostPlaceholder')"
          />
        </VeyFormItem>
        <VeyAlert
          v-if="restartRequired"
          type="warning"
          :title="t('app.settings.network.warning')"
          show-icon
        />
        <VeyButton
          type="primary"
          :loading="saving"
          :disabled="loading || !dirty"
          data-ui="network-save"
          @click="saveConfig"
        >
          {{ t(restartRequired ? 'app.settings.network.save' : 'common.save') }}
        </VeyButton>
      </template>
      <SettingsLoading v-if="loading" :text="t('app.settings.network.loading')" />
    </div>
    <ApplicationConfirmationDialog
      v-bind="confirmationState"
      @confirm="handleConfirmationResponse(true)"
      @cancel="handleConfirmationResponse(false)"
    />
  </SettingsSectionPanel>
</template>

<style scoped>
.network-form {
  max-width: 620px;
  min-height: 100%;
}
.network-form:has(> [data-ui='settings-loading']) {
  display: flex;
  flex-direction: column;
  max-width: none;
}
.description {
  margin: 0 0 var(--vdl-space-4);
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-body-sm);
}
</style>
