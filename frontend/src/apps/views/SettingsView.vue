<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import { formatDateTime } from '@/utils/time'
import { securityApi } from '@/api/modules/security'
import {
  upgradesApi,
  type SuiteCompatibilityReport,
  type UpgradePlanDetail,
  type UpgradePreflight,
  type UpgradeReleaseCatalog,
  type UpgradeReleaseAsset,
  type UpgradeReleaseRecord,
  type UpgradeTargetRecord,
} from '@/api/modules/upgrades'
import { useToastStore } from '@/stores/toast'
import { useWindowManagerStore } from '@/stores/window-manager'
import ApplicationConfirmationDialog from '@/components/layout/ApplicationConfirmationDialog.vue'
import { useApplicationConfirmation } from '@/composables/useApplicationConfirmation'
import { forgetLoginEntry, rememberLoginEntry } from '@/utils/login-entry'
import {
  VeyButton,
  VeyAlert,
  VeyCard,
  VeyFormItem,
  VeyMenu,
  VeyInput,
  VeyEmpty,
  VeyLoading,
  VeyTag,
  VeySwitch,
} from '@/components/ui'
import SettingsLoading from './settings/SettingsLoading.vue'
import AboutSettings from './settings/AboutSettings.vue'
import NetworkSettings from './settings/NetworkSettings.vue'

const props = defineProps<{
  isMaximized?: boolean
  windowId?: string
  payload?: Record<string, unknown>
}>()

const router = useRouter()
const { t, te } = useI18n()
const toastStore = useToastStore()
const windowStore = useWindowManagerStore()
const { confirmationState, showConfirmation, handleConfirmationResponse } =
  useApplicationConfirmation()
const securityLoaded = ref(false)
const savedSecurity = ref({ safeEntry: '', passwordComplexity: false })
const fieldErrors = ref({ safeEntry: '', username: '', password: '', confirm: '' })
const releasesLoaded = ref(false)
const releaseLoadFailed = ref(false)

const networkBusy = ref(false)
const securityLoading = ref(false)
const securitySaving = ref(false)
const credentialSaving = ref<'username' | 'password' | null>(null)
const securityForm = ref({
  safeEntry: '',
  passwordComplexity: false,
})
const usernameForm = ref('')
const passwordForm = ref({
  newPassword: '',
  confirmPassword: '',
})

const aboutBusy = ref(false)
const upgradeLoading = ref(false)
const deletingVersion = ref('')
const upgradeStarting = ref(false)
const upgradeUploading = ref(false)
const upgradeReleases = ref<UpgradeReleaseRecord[]>([])
const selectedUpgradeVersion = ref('')
const upgradePlan = ref<UpgradePlanDetail | null>(null)
const compatibilityCheckingVersion = ref('')
const compatibilityReport = ref<SuiteCompatibilityReport | null>(null)

// 上传与回显相关变量
const uploadSet = ref<{
  file: File
  checksum: File
  signature: File
  version: string
  platform: string
} | null>(null)
const preflight = ref<UpgradePreflight | null>(null)
const preflightVersion = ref('')
const syncing = ref(false)
const includePrerelease = ref(false)
const savingChannel = ref(false)

/** 只展示完整版本包，各组件和校验附件不单独列出。 */
function releasePlatforms(release: UpgradeReleaseRecord): UpgradeReleaseAsset[] {
  const assets: UpgradeReleaseAsset[] = JSON.parse(release.assets || '[]')
  return assets.filter((asset) => asset.targetTriple && !asset.component)
}
const uploadProgress = ref(0)
const fileInputRef = ref<HTMLInputElement | null>(null)
const isValidating = ref(false)

const uploadStatusText = computed(() => {
  if (uploadProgress.value >= 100 || isValidating.value) {
    return t('app.settings.upgrade.validating')
  }
  return t('app.settings.upgrade.uploadProgress', { percent: uploadProgress.value })
})

// 升级进度百分比计算
const upgradeProgressPercent = computed(() => {
  if (!upgradePlan.value || upgradePlan.value.targets.length === 0) return 0
  const finished = upgradePlan.value.targets.filter((target) =>
    ['succeeded', 'failed', 'canceled'].includes(target.status),
  ).length
  return Math.round((finished * 100) / upgradePlan.value.targets.length)
})

const upgradeBusy = computed(
  () =>
    !!preflightVersion.value ||
    syncing.value ||
    savingChannel.value ||
    !!deletingVersion.value ||
    upgradeLoading.value ||
    upgradeUploading.value ||
    upgradeStarting.value ||
    !!compatibilityCheckingVersion.value,
)
const securityBusy = computed(() => securitySaving.value || !!credentialSaving.value)
const settingsBusy = computed(
  () =>
    networkBusy.value ||
    securityLoading.value ||
    securityBusy.value ||
    aboutBusy.value ||
    upgradeBusy.value,
)
watch(
  settingsBusy,
  (busy) => {
    if (!props.windowId) return
    windowStore.updateWindowRuntimeState(props.windowId, {
      busy,
      dirty: false,
      allowsNodeSwitch: false,
      blockLevel: busy ? 'busy' : 'open',
      blockReason: busy ? t('app.settings.guardBusy') : t('app.settings.guardOpen'),
    })
  },
  { immediate: true },
)

// --- 菜单定义 ---
const menuItems = computed(() => [
  {
    key: 'system',
    label: t('app.settings.menu.system'),
    children: [
      { key: 'about', label: t('app.settings.menu.about') },
      { key: 'network', label: t('app.settings.menu.network') },
      { key: 'security', label: t('app.settings.menu.security') },
      { key: 'upgrade', label: t('app.settings.menu.upgrade') },
    ],
  },
])
const activeMenu = ref('about')

/** 升级目标按主机组织，主控服务和本地节点 Agent 共享一个升级单元。 */
const upgradeHosts = computed(() => {
  const targets = upgradePlan.value?.targets ?? []
  const controller = targets.find((target) => target.targetType === 'controller')
  const local = targets.find((target) => target.nodeId === 'local')
  const localTargets = [controller, local].filter((target): target is UpgradeTargetRecord =>
    Boolean(target),
  )
  const hosts = localTargets.length
    ? [{ id: 'local', name: t('upgradeProgress.targetType.controller'), targets: localTargets }]
    : []
  return hosts.concat(
    targets
      .filter((target) => target.targetType !== 'controller' && target.nodeId !== 'local')
      .map((target) => ({
        id: target.nodeId ?? target.targetId,
        name:
          upgradePlan.value?.nodeNames?.[target.nodeId ?? ''] ??
          target.nodeId ??
          t('upgradeProgress.targetType.unknownNode'),
        targets: [target],
      })),
  )
})

/** 校验结果使用用户可读状态，不展示服务端枚举值。 */
const verificationLabel = (status: string) => {
  const key = `app.settings.upgrade.verification.${status}`
  return te(key) ? t(key) : t('app.settings.upgrade.verification.unknown')
}

/** 将计划与组件的执行阶段转换为本地化状态。 */
const upgradeStatusLabel = (status: string) => {
  if (status.startsWith('downloading:')) {
    return t('upgradeProgress.status.downloadingPercent', {
      percent: status.slice('downloading:'.length),
    })
  }
  const normalized = status === 'restart_scheduled' ? 'restarting' : status
  const key = `upgradeProgress.status.${normalized}`
  return te(key) ? t(key) : t('upgradeProgress.status.unknown')
}

/** 主控单元内部区分服务与 Agent，其他主机沿用节点名称。 */
const componentName = (target: UpgradeTargetRecord) => {
  if (target.targetType === 'controller') return t('upgradeProgress.targetType.controllerService')
  return target.nodeId === 'local'
    ? t('upgradeProgress.targetType.localAgent')
    : t('upgradeProgress.targetType.agent')
}

const generateSafeEntryValue = () => {
  const chars = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'
  const cryptoApi = window.crypto
  const bytes = new Uint8Array(16)
  cryptoApi.getRandomValues(bytes)
  return Array.from(bytes, (byte) => chars[byte % chars.length]).join('')
}

const reservedSafeEntryPrefixes = [
  'api',
  'assets',
  'images',
  'favicon',
  'static',
  'public',
  'health',
  'metrics',
  'ws',
  'wss',
  'robots',
]

const isValidSafeEntry = (value: string) => {
  if (!/^[A-Za-z0-9]{8,32}$/.test(value)) return false
  const lower = value.toLowerCase()
  return !reservedSafeEntryPrefixes.some((prefix) => lower.startsWith(prefix))
}

/** 首次读取成功后才允许提交，保留分区间切换时的草稿。 */
const loadSecuritySettings = async () => {
  if (securityLoading.value || securityLoaded.value) return
  securityLoading.value = true
  try {
    const response = await securityApi.fetchSettings()
    if (!response.success || !response.data) {
      toastStore.error(response.message || t('app.settings.security.loadFailed'))
      return
    }
    securityForm.value.safeEntry = response.data.safeEntry
    securityForm.value.passwordComplexity = response.data.passwordComplexity
    savedSecurity.value = { ...securityForm.value }
    securityLoaded.value = true
  } catch {
    toastStore.error(t('app.settings.security.loadFailed'))
  } finally {
    securityLoading.value = false
  }
}

/** 关闭已有入口需要明确确认，提交期间冻结同组输入。 */
const saveSecuritySettings = async () => {
  if (!securityLoaded.value || securityBusy.value) return
  const safeEntry = securityForm.value.safeEntry.trim()
  if (safeEntry && !isValidSafeEntry(safeEntry)) {
    fieldErrors.value.safeEntry = 'safeEntryInvalid'
    return
  }
  securitySaving.value = true
  try {
    if (
      savedSecurity.value.safeEntry &&
      !safeEntry &&
      !(await showConfirmation(
        t('app.settings.security.disableConfirm'),
        t('app.settings.security.disable'),
        t('app.settings.security.disable'),
        t('common.cancel'),
        'danger',
      ))
    )
      return
    const response = await securityApi.updateSettings({
      safeEntry,
      passwordComplexity: securityForm.value.passwordComplexity,
    })
    if (!response.success) {
      toastStore.error(response.message || t('app.settings.security.saveFailed'))
      return
    }
    securityForm.value.safeEntry = safeEntry
    savedSecurity.value = { ...securityForm.value }
    if (safeEntry) {
      rememberLoginEntry(`/${safeEntry}`)
    } else {
      forgetLoginEntry()
    }
    toastStore.success(t('app.settings.security.saveSuccess'))
  } catch {
    toastStore.error(t('app.settings.security.saveFailed'))
  } finally {
    securitySaving.value = false
  }
}

const regenerateSafeEntry = () => {
  do {
    securityForm.value.safeEntry = generateSafeEntryValue()
  } while (!isValidSafeEntry(securityForm.value.safeEntry))
}

const clearSafeEntry = () => {
  securityForm.value.safeEntry = ''
}

watch(
  () => securityForm.value.safeEntry,
  () => {
    fieldErrors.value.safeEntry = ''
  },
)
watch(usernameForm, () => {
  fieldErrors.value.username = ''
})
watch(
  () => passwordForm.value.newPassword,
  () => {
    fieldErrors.value.password = ''
    fieldErrors.value.confirm = ''
  },
)
watch(
  () => passwordForm.value.confirmPassword,
  () => {
    fieldErrors.value.confirm = ''
  },
)
/** 用户名和密码分别提交，避免并发覆盖。 */
const saveUsername = async () => {
  if (!securityLoaded.value || securityBusy.value) return
  const username = usernameForm.value.trim()
  if (!/^[A-Za-z0-9_][A-Za-z0-9_-]{0,63}$/.test(username)) {
    fieldErrors.value.username = 'usernameInvalid'
    return
  }
  credentialSaving.value = 'username'
  try {
    const response = await securityApi.updateUsername(username)
    if (!response.success) {
      toastStore.error(response.message || t('app.settings.security.usernameFailed'))
      return
    }
    usernameForm.value = ''
    toastStore.success(t('app.settings.security.usernameSuccess'))
  } catch {
    toastStore.error(t('app.settings.security.usernameFailed'))
  } finally {
    credentialSaving.value = null
  }
}

/** 与主控使用相同的 UTF-8 字节长度及字符分类，依据已保存策略校验。 */
const savePassword = async () => {
  if (!securityLoaded.value || securityBusy.value) return
  const password = passwordForm.value.newPassword
  const length = new TextEncoder().encode(password).length
  const classes = [/[A-Za-z]/, /[0-9]/, /[^A-Za-z0-9]/].filter((pattern) =>
    pattern.test(password),
  ).length
  if (!password) fieldErrors.value.password = 'passwordRequired'
  else if (savedSecurity.value.passwordComplexity && (length < 8 || length > 30 || classes < 2))
    fieldErrors.value.password = 'complexityInvalid'
  else if (length < 5) fieldErrors.value.password = 'passwordTooShort'
  else if (password !== passwordForm.value.confirmPassword)
    fieldErrors.value.confirm = 'passwordMismatch'
  if (fieldErrors.value.password || fieldErrors.value.confirm) return
  credentialSaving.value = 'password'
  try {
    const response = await securityApi.updatePassword(passwordForm.value.newPassword)
    if (!response.success) {
      toastStore.error(response.message || t('app.settings.security.passwordFailed'))
      return
    }
    passwordForm.value.newPassword = ''
    passwordForm.value.confirmPassword = ''
    toastStore.success(t('app.settings.security.passwordSuccess'))
  } catch {
    toastStore.error(t('app.settings.security.passwordFailed'))
  } finally {
    credentialSaving.value = null
  }
}

/** 切换通道后只保留仍可见的选择。 */
function applyCatalog(catalog: UpgradeReleaseCatalog) {
  includePrerelease.value = catalog.includePrerelease
  upgradeReleases.value = catalog.releases.filter((release) => release.upgradeEligible)
  releasesLoaded.value = true
  releaseLoadFailed.value = false
  if (!upgradeReleases.value.some((release) => release.version === selectedUpgradeVersion.value)) {
    selectedUpgradeVersion.value = upgradeReleases.value[0]?.version || ''
  }
}

/** 以主控保存结果为准，失败时保留原通道和检查结果。 */
async function updateChannel(include: boolean) {
  if (upgradeBusy.value || !releasesLoaded.value) return
  savingChannel.value = true
  try {
    const response = await upgradesApi.updateChannel(include)
    if (!response.success || !response.data) throw new Error(response.message)
    applyCatalog(response.data)
    preflight.value = null
    compatibilityReport.value = null
  } catch {
    toastStore.error(t('app.settings.upgrade.channelFailed'))
  } finally {
    savingChannel.value = false
  }
}

/** 读取失败时保留现有列表，允许手动重试。 */
const loadUpgradeReleases = async () => {
  if (upgradeLoading.value) return
  releaseLoadFailed.value = false
  upgradeLoading.value = true
  try {
    const response = await upgradesApi.listReleases()
    if (!response.success || !response.data) {
      releaseLoadFailed.value = true
      toastStore.error(response.message || t('app.settings.upgrade.loadFailed'))
      return
    }
    applyCatalog(response.data)
  } catch {
    releaseLoadFailed.value = true
    toastStore.error(t('app.settings.upgrade.loadFailed'))
  } finally {
    upgradeLoading.value = false
  }
}

/** 手动刷新时清除之前的预检结论，防止与新制品状态并列。 */
async function refreshReleaseList() {
  if (upgradeBusy.value) return
  await loadUpgradeReleases()
  if (!releaseLoadFailed.value) {
    preflight.value = null
    compatibilityReport.value = null
  }
}

/** 同步远端目录后保留当前列表位置，清除过期的检查结果。 */
async function syncReleases() {
  if (upgradeBusy.value) return
  syncing.value = true
  try {
    const response = await upgradesApi.syncReleases()
    if (!response.success || !response.data) throw new Error(response.message)
    applyCatalog(response.data)
    preflight.value = null
    compatibilityReport.value = null
  } catch {
    toastStore.error(t('app.settings.upgrade.syncFailed'))
  } finally {
    syncing.value = false
  }
}

const triggerFileSelect = () => {
  fileInputRef.value?.click()
}

/** 按完整文件名关联三件套，不依赖系统文件选择顺序。 */
const onUpgradeFileChange = (event: Event) => {
  const input = event.target as HTMLInputElement
  const files = Array.from(input.files || [])
  input.value = ''
  const file = files.find((item) => item.name.endsWith('.tar.gz'))
  const match = file?.name.match(
    /^veydeck-(\d+\.\d+\.\d+(?:-[\w.-]+)?)-(linux-(?:x86_64|aarch64))\.tar\.gz$/,
  )
  const checksum = files.find((item) => item.name === file?.name + '.sha256')
  const signature = files.find((item) => item.name === file?.name + '.sig')
  if (
    files.length !== 3 ||
    !file ||
    !match ||
    !checksum ||
    !signature ||
    checksum.size > 16384 ||
    signature.size > 16384
  ) {
    uploadSet.value = null
    toastStore.error(t('app.settings.upgrade.invalidFormat'))
    return
  }
  uploadSet.value = { file, checksum, signature, version: match[1]!, platform: match[2]! }
}

/** 只读取两个小附件的文本，完整包交由浏览器直接流式上传。 */
const uploadUpgradeRelease = async () => {
  if (upgradeBusy.value) return
  if (!uploadSet.value) {
    toastStore.error(t('app.settings.upgrade.selectFile'))
    return
  }
  upgradeUploading.value = true
  isValidating.value = false
  uploadProgress.value = 0
  try {
    const formData = new FormData()
    const { file, checksum, signature, version, platform } = uploadSet.value
    formData.append('version', version)
    formData.append('targetTriple', platform)
    formData.append('channel', version.includes('-') ? 'prerelease' : 'stable')
    formData.append('sha256', await checksum.text())
    formData.append('signature', await signature.text())
    formData.append('file', file)

    const response = await upgradesApi.uploadRelease(formData, (progressEvent) => {
      if (progressEvent.total) {
        uploadProgress.value = Math.round((progressEvent.loaded * 100) / progressEvent.total)
        if (uploadProgress.value >= 100) {
          isValidating.value = true
        }
      }
    })

    if (!response.success) {
      const msg = response.message || 'app.settings.upgrade.uploadFailed'
      toastStore.error(te(msg) ? t(msg) : msg)
      await loadUpgradeReleases()
      return
    }

    compatibilityReport.value = null
    preflight.value = null
    await loadUpgradeReleases()
    const hidden = version.includes('-') && !includePrerelease.value
    const uploaded = response.data
    if (hidden) {
      toastStore.success(t('app.settings.upgrade.uploadHidden'))
    } else if (uploaded?.nodeSyncEligible) {
      toastStore.success(t('app.settings.upgrade.uploadNodeSync'))
    } else {
      toastStore.success(t('app.settings.upgrade.uploadSuccess'))
    }
    if (upgradeReleases.value.some((item) => item.version === version)) {
      selectedUpgradeVersion.value = version
    }
    // 上传成功后清空选择的文件
    uploadSet.value = null
    if (fileInputRef.value) {
      fileInputRef.value.value = ''
    }
  } catch {
    toastStore.error(t('app.settings.upgrade.uploadFailed'))
  } finally {
    upgradeUploading.value = false
    isValidating.value = false
    uploadProgress.value = 0
  }
}

const startClusterUpgrade = async () => {
  if (!selectedUpgradeVersion.value) {
    toastStore.error(t('app.settings.upgrade.selectVersion'))
    return
  }
  upgradeStarting.value = true
  try {
    const createResponse = await upgradesApi.createPlan({
      targetVersion: selectedUpgradeVersion.value,
      component: 'cluster',
      includeOffline: true,
    })
    if (!createResponse.success || !createResponse.data) {
      toastStore.error(createResponse.message || t('app.settings.upgrade.startFailed'))
      return
    }
    const startResponse = await upgradesApi.startPlan(createResponse.data.plan.planId)
    if (!startResponse.success || !startResponse.data) {
      toastStore.error(startResponse.message || t('app.settings.upgrade.startFailed'))
      return
    }
    upgradePlan.value = startResponse.data
    window.sessionStorage.setItem('veydeck.activeUpgradePlanId', startResponse.data.plan.planId)
    window.sessionStorage.setItem(
      'veydeck.activeUpgradePlanDetail',
      JSON.stringify(startResponse.data),
    )
    toastStore.success(t('app.settings.upgrade.startSuccess'))
    router.push({ path: '/upgrade-progress', query: { planId: startResponse.data.plan.planId } })
  } catch {
    toastStore.error(t('app.settings.upgrade.startFailed'))
  } finally {
    upgradeStarting.value = false
  }
}

const goToNodeUpgradeGuide = () => {
  windowStore.openWindowWithPayload('node-manager', { highlightUpgrade: true })
}

let refreshingPlan = false
let planFault = false
/** 轮询串行执行，故障期间保留快照，恢复后重新允许提示。 */
const refreshUpgradePlan = async () => {
  const planId = upgradePlan.value?.plan.planId
  if (!planId || refreshingPlan) return
  refreshingPlan = true
  try {
    const response = await upgradesApi.detail(planId)
    if (planId !== upgradePlan.value?.plan.planId) return
    if (!response.success || !response.data) throw new Error(response.message)
    upgradePlan.value = response.data
    planFault = false
  } catch {
    if (!planFault && planId === upgradePlan.value?.plan.planId)
      toastStore.error(t('app.settings.upgrade.loadFailed'))
    planFault = true
  } finally {
    refreshingPlan = false
  }
}

function statusTagType(status?: string) {
  if (status === 'succeeded' || status === 'verified') return 'success'
  if (status === 'failed' || status === 'missing') return 'danger'
  if (status === 'running' || status === 'pending') return 'info'
  if (status === 'deferred' || status === 'unknown') return 'warning'
  return 'default'
}

const isTargetVersionEligible = (targetVersion: string) => {
  const release = upgradeReleases.value.find((item) => item.version === targetVersion)
  return release?.upgradeEligible ?? false
}

/** 预检无阻断时才展示确认窗口，仍由主控在启动时重新检查。 */
const startUpgradeForVersion = async (version: string) => {
  if (upgradeBusy.value) return
  preflightVersion.value = version
  preflight.value = null
  try {
    const response = await upgradesApi.preflight({
      targetVersion: version,
      component: 'cluster',
      includeOffline: true,
    })
    if (!response.success || !response.data) throw new Error(response.message)
    preflight.value = response.data
    compatibilityReport.value = response.data.compatibility
    await loadUpgradeReleases()
    if (response.data.blockers.length) return
  } catch {
    toastStore.error(t('app.settings.upgrade.preflightFailed'))
    return
  } finally {
    preflightVersion.value = ''
  }
  const summary = preflight.value.nodes
    .map((node) =>
      [
        node.name,
        node.targetTriple,
        t(node.online ? 'app.settings.upgrade.online' : 'app.settings.upgrade.offline'),
      ].join(' · '),
    )
    .join('\n')
  const confirmed = await showConfirmation(
    [
      preflight.value.currentVersion + ' → ' + version,
      summary,
      t('app.settings.upgrade.startConfirm', { version }),
    ].join('\n'),
    t('app.settings.upgrade.start'),
    t('common.confirm'),
    t('common.cancel'),
    'danger',
  )
  if (!confirmed || upgradeBusy.value) return
  if (!isTargetVersionEligible(version)) return
  planFault = false
  selectedUpgradeVersion.value = version
  await startClusterUpgrade()
}

/** 检测目标版本与当前已安装套件的平台契约兼容性。 */
const checkSuiteCompatibility = async (version: string) => {
  if (upgradeBusy.value) return
  compatibilityCheckingVersion.value = version
  try {
    const response = await upgradesApi.checkSuiteCompatibility(version)
    if (!response.success || !response.data) {
      toastStore.error(response.message || t('app.settings.upgrade.compatibilityCheckFailed'))
      return
    }
    compatibilityReport.value = response.data
    await loadUpgradeReleases()
  } catch {
    toastStore.error(t('app.settings.upgrade.compatibilityCheckFailed'))
  } finally {
    compatibilityCheckingVersion.value = ''
  }
}

const isUpgradeFinished = (status?: string) => {
  if (!status) return false
  return (
    status === 'succeeded' || status === 'failed' || status === 'canceled' || status === 'unknown'
  )
}

const resetUpgradeFlow = () => {
  upgradePlan.value = null
}

const deleteReleaseForVersion = async (version: string) => {
  if (upgradeBusy.value) return
  const confirmed = await showConfirmation(
    t('app.settings.upgrade.deleteConfirm', { version }),
    t('app.settings.upgrade.delete'),
    t('common.confirm'),
    t('common.cancel'),
    'danger',
  )
  if (!confirmed || upgradeBusy.value) return
  deletingVersion.value = version
  try {
    const response = await upgradesApi.deleteRelease(version)
    if (response.success) {
      upgradeReleases.value = upgradeReleases.value.filter((item) => item.version !== version)
      if (preflight.value?.targetVersion === version) preflight.value = null
      if (compatibilityReport.value?.releaseVersion === version) compatibilityReport.value = null
      toastStore.success(t('app.settings.upgrade.deleteSuccess'))
      await loadUpgradeReleases()
    } else {
      toastStore.error(response.message || t('app.settings.upgrade.deleteFailed'))
    }
  } catch {
    toastStore.error(t('app.settings.upgrade.deleteFailed'))
  } finally {
    deletingVersion.value = ''
  }
}

/** 首次读取失败不会占用已加载标记。 */
watch(activeMenu, (section) => {
  if (section === 'security') void loadSecuritySettings()
  if (
    section === 'upgrade' &&
    !upgradeBusy.value &&
    (!releasesLoaded.value || releaseLoadFailed.value)
  )
    void loadUpgradeReleases()
})
let upgradeRefreshTimer: number | undefined

/** 停止升级计划轮询。 */
const stopUpgradeRefreshTimer = () => {
  if (upgradeRefreshTimer !== undefined) {
    window.clearInterval(upgradeRefreshTimer)
    upgradeRefreshTimer = undefined
  }
}

/** 根据升级计划状态启停轮询，离开分区后不保留后台任务。 */
const syncUpgradeRefreshTimer = () => {
  stopUpgradeRefreshTimer()

  if (
    activeMenu.value !== 'upgrade' ||
    !upgradePlan.value ||
    isUpgradeFinished(upgradePlan.value.plan.status)
  ) {
    return
  }

  upgradeRefreshTimer = window.setInterval(() => void refreshUpgradePlan(), 10000)
}

watch([activeMenu, () => upgradePlan.value?.plan.status], syncUpgradeRefreshTimer)
onBeforeUnmount(() => {
  stopUpgradeRefreshTimer()
  upgradePlan.value = null
})
</script>

<template>
  <div class="settings" data-page="settings" data-veydeck-app="settings">
    <div class="sidebar" data-slot="navigation">
      <VeyMenu v-model="activeMenu" class="settings-menu" :items="menuItems" />
    </div>

    <div class="content" data-slot="content">
      <KeepAlive>
        <NetworkSettings
          v-if="activeMenu === 'network'"
          class="section"
          @busy-change="networkBusy = $event"
        />
      </KeepAlive>

      <div v-if="activeMenu === 'security'" class="section">
        <VeyCard class="card" shadow="never">
          <template #header>
            <h2 class="section-title">{{ t('app.settings.security.label') }}</h2>
          </template>

          <div class="form-wrapper">
            <p class="description">{{ t('app.settings.security.description') }}</p>

            <div v-if="securityLoaded" class="vl-form security-form" data-page="settings-security">
              <VeyFormItem
                for="settings-safeEntry"
                :error="
                  fieldErrors.safeEntry ? t('app.settings.security.' + fieldErrors.safeEntry) : ''
                "
                :label="t('app.settings.security.safeEntry')"
              >
                <div class="inline-row">
                  <VeyInput
                    id="settings-safeEntry"
                    :disabled="securityBusy"
                    v-model="securityForm.safeEntry"
                    :placeholder="t('app.settings.security.safeEntryPlaceholder')"
                  />
                  <VeyButton :disabled="securityBusy" @click="regenerateSafeEntry">
                    {{ t('app.settings.security.regenerate') }}
                  </VeyButton>
                  <VeyButton
                    :disabled="securityBusy"
                    data-ui="security-clear"
                    @click="clearSafeEntry"
                  >
                    {{ t('app.settings.security.disable') }}
                  </VeyButton>
                </div>
              </VeyFormItem>

              <VeyFormItem :label="t('app.settings.security.passwordComplexity')">
                <label class="checkbox-line">
                  <input
                    :disabled="securityBusy"
                    v-model="securityForm.passwordComplexity"
                    type="checkbox"
                  />
                  <span>{{ t('app.settings.security.passwordComplexityHint') }}</span>
                </label>
              </VeyFormItem>

              <div class="form-actions">
                <VeyButton
                  type="primary"
                  data-ui="security-save"
                  :loading="securitySaving"
                  :disabled="securityBusy"
                  @click="saveSecuritySettings"
                >
                  {{ t('app.settings.security.save') }}
                </VeyButton>
              </div>

              <div class="settings-divider" />

              <VeyFormItem
                for="settings-username"
                :error="
                  fieldErrors.username ? t('app.settings.security.' + fieldErrors.username) : ''
                "
                :label="t('app.settings.security.newUsername')"
              >
                <div class="inline-row">
                  <VeyInput
                    id="settings-username"
                    :disabled="securityBusy"
                    v-model="usernameForm"
                    :placeholder="t('app.settings.security.usernamePlaceholder')"
                  />
                  <VeyButton
                    :loading="credentialSaving === 'username'"
                    :disabled="securityBusy"
                    @click="saveUsername"
                  >
                    {{ t('app.settings.security.changeUsername') }}
                  </VeyButton>
                </div>
              </VeyFormItem>

              <form class="credential-password-form" @submit.prevent>
                <input
                  v-model="usernameForm"
                  type="text"
                  name="username"
                  autocomplete="username"
                  class="sr-only"
                  tabindex="-1"
                />
                <VeyFormItem
                  for="settings-password"
                  :error="
                    fieldErrors.password ? t('app.settings.security.' + fieldErrors.password) : ''
                  "
                  :label="t('app.settings.security.newPassword')"
                >
                  <VeyInput
                    id="settings-password"
                    :disabled="securityBusy"
                    v-model="passwordForm.newPassword"
                    type="password"
                    autocomplete="new-password"
                    :placeholder="t('app.settings.security.newPasswordPlaceholder')"
                  />
                </VeyFormItem>
                <VeyFormItem
                  for="settings-confirm"
                  :error="
                    fieldErrors.confirm ? t('app.settings.security.' + fieldErrors.confirm) : ''
                  "
                  :label="t('app.settings.security.confirmPassword')"
                >
                  <div class="inline-row">
                    <VeyInput
                      id="settings-confirm"
                      :disabled="securityBusy"
                      v-model="passwordForm.confirmPassword"
                      type="password"
                      autocomplete="new-password"
                      :placeholder="t('app.settings.security.confirmPasswordPlaceholder')"
                    />
                    <VeyButton
                      :loading="credentialSaving === 'password'"
                      :disabled="securityBusy"
                      @click="savePassword"
                    >
                      {{ t('app.settings.security.changePassword') }}
                    </VeyButton>
                  </div>
                </VeyFormItem>
              </form>
            </div>
            <VeyButton
              v-else-if="!securityLoading"
              data-ui="security-retry"
              @click="loadSecuritySettings"
              >{{ t('common.retry') }}</VeyButton
            >
            <SettingsLoading v-else :text="t('app.settings.security.loading')" />
          </div>
        </VeyCard>
      </div>

      <div v-if="activeMenu === 'upgrade'" class="section">
        <VeyCard class="card" shadow="never">
          <template #header>
            <h2 class="section-title">{{ t('app.settings.upgrade.label') }}</h2>
          </template>

          <div class="upgrade-wrapper" data-page="settings-upgrade">
            <!-- 状态 A：没有正在执行的升级计划 -->
            <div v-if="!upgradePlan" class="upgrade-main-flow">
              <div class="upgrade-toolbar">
                <h3 class="sub-title">{{ t('app.settings.upgrade.releases') }}</h3>
                <VeySwitch
                  data-ui="upgrade-include-prerelease"
                  :model-value="includePrerelease"
                  :active-text="t('app.settings.upgrade.includePrerelease')"
                  :aria-label="t('app.settings.upgrade.includePrerelease')"
                  :disabled="upgradeBusy || !releasesLoaded"
                  @update:model-value="updateChannel"
                />
                <VeyButton
                  type="secondary"
                  size="small"
                  data-ui="upgrade-sync"
                  :loading="syncing"
                  :disabled="upgradeBusy"
                  @click="syncReleases"
                  >{{ t('app.settings.upgrade.sync') }}</VeyButton
                >
                <VeyButton
                  type="secondary"
                  size="small"
                  data-ui="upgrade-refresh"
                  :disabled="upgradeBusy"
                  @click="refreshReleaseList"
                  >{{ t('common.refresh') }}</VeyButton
                >
                <VeyButton
                  type="secondary"
                  size="small"
                  data-ui="node-upgrade-guide"
                  @click="goToNodeUpgradeGuide"
                >
                  {{ t('app.settings.upgrade.fineGrainedLink') }}
                </VeyButton>
              </div>

              <div class="upgrade-upload-area" data-ui="upgrade-upload-panel">
                <input
                  ref="fileInputRef"
                  type="file"
                  multiple
                  accept=".tar.gz,.sha256,.sig"
                  :disabled="upgradeBusy"
                  style="display: none"
                  @change="onUpgradeFileChange"
                />

                <div class="upload-control-row">
                  <div class="upload-file-summary" data-slot="upload-path-input">
                    <span class="upload-file-label">{{
                      t('app.settings.upgrade.packageFile')
                    }}</span>
                    <span
                      class="upload-file-name"
                      :class="{ 'is-empty': !uploadSet }"
                      data-ui="upgrade-file-name"
                    >
                      {{ uploadSet?.file.name || t('app.settings.upgrade.noFileSelected') }}
                    </span>
                  </div>
                  <div class="upload-actions">
                    <!-- 选择文件按钮 -->
                    <VeyButton
                      type="secondary"
                      :disabled="upgradeBusy"
                      data-ui="upgrade-file-select"
                      @click="triggerFileSelect"
                    >
                      {{ t('app.settings.upgrade.selectFileButton') }}
                    </VeyButton>
                    <!-- 上传按钮 -->
                    <VeyButton
                      type="primary"
                      :loading="upgradeUploading && !isValidating"
                      :disabled="!uploadSet || upgradeBusy"
                      data-ui="upgrade-upload-submit"
                      @click="uploadUpgradeRelease"
                    >
                      {{ t('app.settings.upgrade.upload') }}
                    </VeyButton>
                  </div>
                </div>

                <!-- 上传进度条 -->
                <div v-if="upgradeUploading" class="progress-container upload-progress-bar">
                  <div class="progress-text">
                    {{ uploadStatusText }}
                  </div>
                  <div class="progress-bar-bg">
                    <div class="progress-bar-fill" :style="{ width: uploadProgress + '%' }"></div>
                  </div>
                </div>

                <VeyLoading
                  :loading="isValidating"
                  :text="t('app.settings.upgrade.validating')"
                  cover
                />
              </div>

              <div class="releases-section" data-slot="upgrade-releases-list">
                <SettingsLoading
                  v-if="upgradeLoading && !releasesLoaded"
                  :text="t('app.settings.upgrade.loading')"
                />
                <div
                  v-if="upgradeReleases.length > 0"
                  class="release-list"
                  data-ui="upgrade-release-list"
                >
                  <div
                    v-for="release in upgradeReleases"
                    :key="release.releaseId"
                    class="release-item"
                    data-ui="upgrade-release-item"
                    :data-version="release.version"
                  >
                    <div class="release-heading">
                      <div class="release-identity">
                        <h4 class="release-version code-text">{{ release.version }}</h4>
                        <VeyTag :type="release.channel === 'stable' ? 'success' : 'warning'">
                          {{
                            release.channel === 'stable'
                              ? t('app.settings.upgrade.stableChannel')
                              : t('app.settings.upgrade.prereleaseChannel')
                          }}
                        </VeyTag>
                        <VeyTag data-slot="release-source">{{
                          release.source === 'github'
                            ? 'GitHub'
                            : t('app.settings.upgrade.localUpload')
                        }}</VeyTag>
                        <VeyTag
                          v-for="asset in releasePlatforms(release)"
                          :key="asset.name"
                          :type="statusTagType(asset.signatureStatus)"
                          data-slot="release-platform"
                          >{{ asset.targetTriple }} ·
                          {{ verificationLabel(asset.signatureStatus || 'unknown') }}</VeyTag
                        >
                      </div>
                      <div class="release-actions">
                        <VeyButton
                          size="small"
                          type="primary"
                          :loading="
                            preflightVersion === release.version ||
                            (upgradeStarting && selectedUpgradeVersion === release.version)
                          "
                          :disabled="!isTargetVersionEligible(release.version) || upgradeBusy"
                          data-ui="upgrade-release-start"
                          @click="startUpgradeForVersion(release.version)"
                        >
                          {{ t('app.settings.upgrade.startUpgrade') }}
                        </VeyButton>
                        <VeyButton
                          size="small"
                          type="secondary"
                          :loading="compatibilityCheckingVersion === release.version"
                          :disabled="upgradeBusy"
                          data-ui="suite-compatibility-check"
                          @click="checkSuiteCompatibility(release.version)"
                        >
                          {{ t('app.settings.upgrade.checkCompatibility') }}
                        </VeyButton>
                        <VeyButton
                          size="small"
                          type="danger"
                          :disabled="upgradeBusy"
                          :loading="deletingVersion === release.version"
                          data-ui="upgrade-release-delete"
                          @click="deleteReleaseForVersion(release.version)"
                        >
                          {{ t('app.settings.upgrade.delete') }}
                        </VeyButton>
                      </div>
                    </div>
                    <dl class="release-details">
                      <div>
                        <dt>{{ t('app.settings.upgrade.checksum') }}</dt>
                        <dd>
                          <VeyTag :type="statusTagType(release.checksumStatus)">{{
                            verificationLabel(release.checksumStatus)
                          }}</VeyTag>
                        </dd>
                      </div>
                      <div>
                        <dt>{{ t('app.settings.upgrade.signature') }}</dt>
                        <dd>
                          <VeyTag :type="statusTagType(release.signatureStatus)">{{
                            verificationLabel(release.signatureStatus)
                          }}</VeyTag>
                        </dd>
                      </div>
                      <div>
                        <dt>{{ t('app.settings.upgrade.publishedAt') }}</dt>
                        <dd class="code-text">
                          {{ release.publishedAt ? formatDateTime(release.publishedAt) : '--' }}
                        </dd>
                      </div>
                    </dl>
                    <div
                      v-if="preflight?.targetVersion === release.version"
                      data-ui="upgrade-preflight"
                      aria-live="polite"
                    >
                      <strong>{{ preflight.currentVersion }} → {{ release.version }}</strong>
                      <div
                        v-for="node in preflight.nodes"
                        :key="node.nodeId"
                        data-slot="preflight-node"
                      >
                        {{ node.name }} · {{ node.targetTriple || '—' }} ·
                        {{
                          t(
                            node.online
                              ? 'app.settings.upgrade.online'
                              : 'app.settings.upgrade.offline',
                          )
                        }}
                      </div>
                      <div
                        v-for="reason in preflight.blockers"
                        :key="reason"
                        data-slot="preflight-blocker"
                      >
                        {{ reason }}
                      </div>
                    </div>
                    <div
                      v-if="compatibilityReport?.releaseVersion === release.version"
                      class="compatibility-report"
                      data-ui="suite-compatibility-report"
                    >
                      <VeyAlert
                        :type="compatibilityReport.compatible ? 'success' : 'warning'"
                        :title="
                          t(
                            compatibilityReport.compatible
                              ? 'app.settings.upgrade.compatibilityPassed'
                              : 'app.settings.upgrade.compatibilityWarning',
                            {
                              version: compatibilityReport.releaseVersion,
                              total: compatibilityReport.summary.total,
                              incompatible: compatibilityReport.summary.incompatible,
                              contracts:
                                compatibilityReport.supportedSuiteContractVersions.join(', '),
                            },
                          )
                        "
                        show-icon
                      />
                      <ul
                        v-if="compatibilityReport.summary.incompatible > 0"
                        class="compatibility-instances"
                        data-slot="incompatible-suite-instances"
                      >
                        <li
                          v-for="instance in compatibilityReport.instances.filter(
                            (item) => item.status === 'incompatible',
                          )"
                          :key="instance.instanceId"
                        >
                          {{ instance.suiteName }} · {{ instance.nodeName }} ·
                          {{
                            t('app.settings.upgrade.contractVersion', {
                              version: instance.platformContractVersion,
                            })
                          }}
                        </li>
                      </ul>
                    </div>
                  </div>
                </div>
                <VeyButton
                  v-if="releaseLoadFailed"
                  :disabled="upgradeBusy"
                  data-ui="upgrade-retry"
                  @click="loadUpgradeReleases"
                  >{{ t('common.retry') }}</VeyButton
                >
                <VeyEmpty
                  v-else-if="!upgradeLoading && !upgradeReleases.length"
                  data-ui="upgrade-empty"
                  class="releases-empty"
                  :description="t('app.settings.upgrade.noReleases')"
                />
              </div>
            </div>

            <!-- 状态 B：正在进行升级或者升级结束 -->
            <div v-else class="upgrade-execution-flow" data-ui="upgrade-execution-panel">
              <div class="execution-header-panel">
                <div class="execution-title-row">
                  <h3 class="execution-title">
                    {{ t('app.settings.upgrade.plan') }}
                    <VeyTag :type="statusTagType(upgradePlan.plan.status)" class="status-tag">
                      {{ upgradeStatusLabel(upgradePlan.plan.status) }}
                    </VeyTag>
                  </h3>
                  <VeyButton
                    v-if="isUpgradeFinished(upgradePlan.plan.status)"
                    size="small"
                    type="secondary"
                    data-ui="upgrade-back-button"
                    @click="resetUpgradeFlow"
                  >
                    {{ t('app.settings.upgrade.back') }}
                  </VeyButton>
                </div>

                <div class="execution-metrics-row">
                  <div class="metric-block">
                    <span class="m-label">{{ t('app.settings.upgrade.targetVersion') }}</span>
                    <span class="m-value code-text">{{ upgradePlan.plan.targetVersion }}</span>
                  </div>
                  <div class="metric-block">
                    <span class="m-label">{{ t('app.settings.upgrade.planId') }}</span>
                    <span class="m-value code-text">{{ upgradePlan.plan.planId }}</span>
                  </div>
                </div>

                <!-- 进度条 -->
                <div class="progress-container upgrade-progress-bar">
                  <div class="progress-header">
                    <span class="progress-label">{{
                      t('app.settings.upgrade.upgradeProgress')
                    }}</span>
                    <span class="progress-percent font-bold">{{ upgradeProgressPercent }}%</span>
                  </div>
                  <div class="progress-bar-bg">
                    <div
                      class="progress-bar-fill"
                      :style="{ width: upgradeProgressPercent + '%' }"
                    ></div>
                  </div>
                </div>
              </div>

              <div class="upgrade-detail" data-slot="upgrade-plan-detail">
                <h3 class="sub-title">{{ t('app.settings.upgrade.targets') }}</h3>
                <div
                  v-for="host in upgradeHosts"
                  :key="host.id"
                  class="upgrade-host"
                  data-ui="settings-upgrade-host"
                  :data-host-id="host.id"
                >
                  <div class="upgrade-host-heading">
                    <h4>{{ host.name }}</h4>
                    <VeyTag type="default">{{
                      t('upgradeProgress.labels.componentCount', { count: host.targets.length })
                    }}</VeyTag>
                  </div>
                  <div v-if="host.id !== 'local'" class="upgrade-host-id code-text">
                    {{ host.id }}
                  </div>
                  <div
                    v-for="target in host.targets"
                    :key="target.targetId"
                    class="upgrade-component"
                    data-ui="settings-upgrade-component"
                    :data-target-id="target.targetId"
                  >
                    <div class="upgrade-component-heading">
                      <span>{{ componentName(target) }}</span>
                      <VeyTag :type="statusTagType(target.status)">{{
                        upgradeStatusLabel(
                          target.status === 'running'
                            ? target.subStatus || target.status
                            : target.status,
                        )
                      }}</VeyTag>
                    </div>
                    <dl class="release-details component-details">
                      <div>
                        <dt>{{ t('upgradeProgress.labels.currentVersion') }}</dt>
                        <dd class="code-text">
                          {{
                            target.status === 'succeeded'
                              ? target.targetVersion
                              : target.currentVersion || t('upgradeProgress.status.unknown')
                          }}
                        </dd>
                      </div>
                      <div>
                        <dt>{{ t('app.settings.upgrade.targetVersion') }}</dt>
                        <dd class="code-text">{{ target.targetVersion }}</dd>
                      </div>
                    </dl>
                    <div
                      v-if="target.errorDetail"
                      class="error-text"
                      data-ui="settings-upgrade-error"
                    >
                      {{ target.errorDetail }}
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </VeyCard>
      </div>

      <KeepAlive>
        <AboutSettings
          v-if="activeMenu === 'about'"
          class="section"
          @busy-change="aboutBusy = $event"
        />
      </KeepAlive>
    </div>
    <ApplicationConfirmationDialog
      v-bind="confirmationState"
      @confirm="handleConfirmationResponse(true)"
      @cancel="handleConfirmationResponse(false)"
    />
  </div>
</template>

<style scoped>
.settings {
  container-type: inline-size;
  display: flex;
  height: 100%;
  background: var(--vdl-bg-canvas);
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3);
  overflow: hidden;
  box-sizing: border-box;
}

.sidebar {
  width: 240px;
  flex-shrink: 0;
  min-height: 0;
}

.settings-menu {
  height: 100%;
  box-sizing: border-box;
  padding: var(--vdl-space-4) var(--vdl-space-3);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-lg);
  background: var(--vdl-bg-panel);
  overflow-y: auto;
}

.content {
  flex: 1;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}

.section {
  width: 100%;
  height: 100%;
  min-height: 0;
}

.card {
  height: 100%;
}

.card :deep(.vl-card-content) {
  display: flex;
  flex-direction: column;
  min-height: 0;
  padding: var(--vdl-space-5) var(--vdl-space-6);
}

.form-wrapper,
.upgrade-wrapper {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
  position: relative;
}

.form-wrapper {
  overflow-y: auto;
  padding-right: var(--vdl-space-2);
}

.section-title {
  margin: 0;
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-subtitle);
  font-weight: 700;
}

.description {
  font-size: var(--vdl-font-body-sm);
  color: var(--vdl-text-muted);
  margin-top: 0;
  margin-bottom: var(--vdl-space-4);
}

.security-form {
  max-width: 520px;
}

.form-actions {
  margin-top: var(--vdl-space-4);
}

.inline-row {
  display: flex;
  gap: var(--vdl-space-2);
  align-items: center;
}

.inline-row > :deep(.vl-input) {
  flex: 1;
  min-width: 0;
}

.checkbox-line {
  display: inline-flex;
  align-items: center;
  gap: var(--vdl-space-2);
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-body-sm);
}

.settings-divider {
  height: 1px;
  background: var(--vdl-border-subtle);
  margin: var(--vdl-space-6) 0 var(--vdl-space-4);
}

.about-toolbar {
  margin-bottom: var(--vdl-space-3);
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: var(--vdl-space-3);
}

.about-toolbar .description {
  margin-bottom: 0;
  flex: 1;
}

.about-body {
  overflow-y: auto;
  flex: 1;
  min-height: 0;
  padding-bottom: var(--vdl-space-4);
  padding-right: var(--vdl-space-2);
}

.sub-title {
  margin: 0 0 var(--vdl-space-2);
  font-size: var(--vdl-font-body-sm);
  color: var(--vdl-text-primary);
  font-weight: 600;
}

.desc-block {
  margin-bottom: var(--vdl-space-4);
}

.upgrade-wrapper {
  height: 100%;
  display: flex;
  flex-direction: column;
  overflow-y: auto;
  overflow-x: hidden;
  container-type: inline-size;
  padding-right: var(--vdl-space-1);
  scrollbar-gutter: stable;
}

.upgrade-main-flow,
.upgrade-execution-flow {
  flex: 0 0 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-4);
}

.upgrade-main-flow {
  flex-grow: 1;
}
.releases-section:has([data-ui='settings-loading']) {
  flex-grow: 1;
}
.upgrade-upload-area {
  padding: var(--vdl-space-4);
  border: 1px dashed var(--vdl-border-subtle);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-muted);
  position: relative;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  flex-shrink: 0;
}

.upgrade-toolbar,
.upload-control-row,
.release-heading,
.release-identity,
.release-actions,
.upload-actions,
.upgrade-host-heading,
.upgrade-component-heading {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--vdl-space-2);
  min-width: 0;
}

.upgrade-toolbar,
.upload-control-row,
.release-heading,
.upgrade-component-heading {
  justify-content: space-between;
}

.upgrade-toolbar .sub-title {
  margin: 0 auto 0 0;
}

[data-ui='upgrade-preflight'] {
  overflow-wrap: anywhere;
  display: grid;
  gap: var(--vdl-space-1);
}
[data-slot='preflight-blocker'] {
  color: var(--vdl-danger);
}
.upload-file-summary {
  flex: 1 1 200px;
  min-width: 0;
  display: grid;
  gap: var(--vdl-space-1);
}

.upload-file-label {
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-body-sm);
  font-weight: 600;
}

.upload-file-name {
  color: var(--vdl-text-primary);
  font-size: var(--vdl-font-caption);
  overflow-wrap: anywhere;
}

.upload-file-name.is-empty {
  color: var(--vdl-text-muted);
}

.upload-actions,
.release-actions {
  flex-shrink: 0;
  max-width: 100%;
}

.releases-section,
.release-list {
  display: grid;
  gap: var(--vdl-space-4);
  min-width: 0;
}

.release-item {
  display: grid;
  gap: var(--vdl-space-4);
  min-width: 0;
  padding: var(--vdl-space-4);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
}

.release-identity {
  flex: 1 1 160px;
}

.release-version {
  margin: 0;
  font-size: var(--vdl-font-body);
  font-weight: 600;
  color: var(--vdl-text-primary);
  overflow-wrap: anywhere;
  min-width: 0;
}

.release-details {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 140px), 1fr));
  gap: var(--vdl-space-3);
  margin: 0;
  min-width: 0;
}

.release-details > div {
  display: grid;
  align-content: start;
  gap: var(--vdl-space-2);
  min-width: 0;
}

.release-details dt {
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-caption);
}

.release-details dd {
  margin: 0;
  font-size: var(--vdl-font-body-sm);
  color: var(--vdl-text-primary);
  overflow-wrap: anywhere;
}

.releases-empty {
  min-height: 160px;
}

.compatibility-report {
  display: grid;
  gap: var(--vdl-space-3);
  margin-top: var(--vdl-space-4);
}

.compatibility-instances {
  display: grid;
  gap: var(--vdl-space-2);
  margin: 0;
  padding: var(--vdl-space-3) var(--vdl-space-5);
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-body-sm);
  background: var(--vdl-bg-muted);
  border: 1px solid var(--vdl-border-subtle);
  border-radius: var(--vdl-radius-md);
}

/* 进度条通用样式 */
.progress-container {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-1);
  margin-top: var(--vdl-space-2);
  width: 100%;
}

.progress-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-secondary);
}

.progress-text {
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-secondary);
  text-align: right;
  margin-bottom: 2px;
}

.progress-bar-bg {
  width: 100%;
  height: 8px;
  background: var(--vdl-bg-muted);
  border-radius: var(--vdl-radius-pill);
  overflow: hidden;
  border: 1px solid var(--vdl-border-subtle);
}

.progress-bar-fill {
  height: 100%;
  border-radius: var(--vdl-radius-pill);
  background: var(--vdl-primary);
  transition: width 0.3s cubic-bezier(0.4, 0, 0.2, 1);
}

/* 状态 B 的 execution 头部面板 */
.execution-header-panel {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-4);
}

.execution-title-row {
  display: flex;
  flex-wrap: wrap;
  gap: var(--vdl-space-2);
  justify-content: space-between;
  align-items: center;
}

.execution-title {
  margin: 0;
  font-size: var(--vdl-font-body);
  font-weight: 700;
  color: var(--vdl-text-primary);
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
}

.execution-metrics-row {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr));
  gap: var(--vdl-space-4);
}

.metric-block {
  min-width: 0;
  overflow-wrap: anywhere;
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-1);
}

.metric-block .m-label {
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-secondary);
}

.metric-block .m-value {
  font-size: var(--vdl-font-body-sm);
  color: var(--vdl-text-primary);
  font-weight: 600;
}

.upgrade-host {
  min-width: 0;
  border-top: 1px solid var(--vdl-border-subtle);
  padding-top: var(--vdl-space-4);
}

.upgrade-host-heading h4 {
  margin: 0;
  font-size: var(--vdl-font-body-sm);
  overflow-wrap: anywhere;
  min-width: 0;
}

.upgrade-host-id {
  margin-top: var(--vdl-space-1);
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-muted);
  overflow-wrap: anywhere;
}

.upgrade-component {
  display: grid;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3) 0;
  min-width: 0;
}

.upgrade-component + .upgrade-component {
  border-top: 1px solid var(--vdl-border-subtle);
}

.upgrade-component-heading {
  font-size: var(--vdl-font-body-sm);
  color: var(--vdl-text-secondary);
}

.upgrade-detail {
  display: grid;
  gap: var(--vdl-space-4);
  padding-bottom: var(--vdl-space-4);
}

.error-text {
  color: var(--vdl-danger);
  word-break: break-word;
}

.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  padding: 0;
  margin: -1px;
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  white-space: nowrap;
  border: 0;
}

@container (max-width: 940px) {
  .sidebar {
    width: 176px;
  }

  .settings-menu {
    padding: var(--vdl-space-3) var(--vdl-space-2);
  }

  .card :deep(.vl-card-content) {
    padding: var(--vdl-space-4);
  }
}

@container (max-width: 520px) {
  .release-heading {
    align-items: flex-start;
    flex-direction: column;
    gap: var(--vdl-space-3);
  }

  .release-identity {
    flex: 0 1 auto;
  }

  .upload-actions {
    width: 100%;
  }
}
</style>
