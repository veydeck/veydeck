<!-- 节点管理视图：卡片摘要、独立详情及节点生命周期操作。 -->
<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRouter } from 'vue-router'
import { upgradesApi, type UpgradeReleaseRecord } from '@/api/modules/upgrades'
import {
  nodesApi,
  type NodeCheckResponse,
  type NodeDetailResponse,
  type NodePrecheckResponse,
} from '@/api/modules/nodes'
import { useNodeStore, type NodeStatus, type NodeSummary } from '@/stores/node'
import { useWindowManagerStore } from '@/stores/window-manager'
import VeyIcon from '@/components/icons/VeyIcon.vue'
import NodeMetrics from './node-manager/NodeMetrics.vue'
import NodeContextMenu from './node-manager/NodeContextMenu.vue'
import {
  VeyEmpty,
  VeyButton,
  VeyCard,
  VeyTag,
  VeyInput,
  VeySelect,
  VeyAlert,
  VeyFormItem,
  VeyDescriptions,
  VeyCheckbox,
} from '@/components/ui'
import { useToastStore } from '@/stores/toast'
import { formatDateTime } from '@/utils/time'
import ApplicationDialog from '@/components/layout/ApplicationDialog.vue'
import ApplicationConfirmationDialog from '@/components/layout/ApplicationConfirmationDialog.vue'
import { useApplicationConfirmation } from '@/composables/useApplicationConfirmation'
import NodeProvisionWorkspace, {
  type NodeProvisionPhase,
} from './node-manager/NodeProvisionWorkspace.vue'

const props = defineProps<{
  isMaximized?: boolean
  windowId?: string
  payload?: Record<string, unknown>
}>()

const router = useRouter()
const { t } = useI18n()
const nodeStore = useNodeStore()
const windowStore = useWindowManagerStore()
const toastStore = useToastStore()
const { confirmationState, showConfirmation, handleConfirmationResponse } =
  useApplicationConfirmation()

const nodes = computed(() => nodeStore.nodes)
const currentNodeId = computed(() => nodeStore.currentNodeId)
const activeView = ref<'list' | NodeProvisionPhase>('list')
const isEditActive = ref(false)
const editTarget = ref<NodeSummary | null>(null)
const precheckSubmitting = ref(false)
const editSubmitting = ref(false)
const editDetailLoading = ref(false)
const isCheckDrawerVisible = ref(false)
const checkDetail = ref<NodeCheckResponse | null>(null)
const checkDetailTarget = ref<NodeSummary | null>(null)
const nodeDetailLoading = ref(false)
const selectedNodeDetail = ref<NodeDetailResponse | null>(null)
const precheckResult = ref<NodePrecheckResponse | null>(null)
const pendingDeployPayload = ref<Record<string, unknown> | null>(null)
const redeploying = ref(false)
const deployLogs = ref<string[]>([])
const deployError = ref('')
const deployTarget = ref<NodeSummary | null>(null)
const deployProgressPercent = ref(0)
const deployLaunching = ref(false)
const deployRunning = ref(false)
const deployFinished = ref(false)
let deployPollInterval: number | null = null
let disposed = false
let deployOperationId: string | null = null
const hasDeploySession = computed(
  () => deployLaunching.value || deployRunning.value || deployFinished.value,
)

const buildNodeSwitchBlockMessage = () => {
  const guard = windowStore.checkBeforeNodeSwitch()
  if (guard.allowed) return ''
  const details = guard.blockers
    .slice(0, 5)
    .map((item) => `${item.title}: ${item.reason}`)
    .join('；')
  const restCount = Math.max(0, guard.blockers.length - 5)
  const restText = restCount > 0 ? t('app.nodes.switchBlockedRest', { count: restCount }) : ''
  return t('app.nodes.switchBlocked', { details, rest: restText })
}

const switchCurrentNode = async (nodeId: string) => {
  if (nodeId === nodeStore.currentNodeId) return
  const guardMessage = buildNodeSwitchBlockMessage()
  if (guardMessage) {
    toastStore.error(guardMessage)
    return
  }
  const result = nodeStore.requestSwitchCurrentNode(nodeId)
  if (!result.switched) {
    toastStore.error(result.reason || t('app.nodes.switchFailed'))
    return
  }
  const targetNode = nodeStore.nodes.find((node) => node.id === nodeId)
  toastStore.success(t('app.nodes.switchSuccess', { name: targetNode?.name || nodeId }))
}
const createFormDefaults = () => ({
  name: '',
  groupId: 'default',
  groupCustom: '',
  description: '',
  addr: '',
  port: '22',
  user: 'root',
  authMode: 'key',
  pwd: '',
  privateKey: '~/.ssh/id_ed25519',
  privateKeyPassphrase: '',
  tags: '',
  installDir: '/opt',
  veydeckUrl: '',
})
const createForm = reactive(createFormDefaults())
const editForm = reactive({
  name: '',
  groupId: 'default',
  groupCustom: '',
  tags: '',
  description: '',
  addr: '',
  port: '',
  user: 'root',
  authMode: 'key',
  pwd: '',
  privateKey: '~/.ssh/id_ed25519',
  privateKeyPassphrase: '',
  veydeckUrl: '',
})
let originalFormJson = ''
let editRequest = 0
const checkingIds = ref<Set<string>>(new Set())
const deletingIds = ref<Set<string>>(new Set())
const refreshInterval = ref(5000)
const refreshOptions = computed(() => [
  { value: 0, label: t('app.nodes.refresh.off') },
  { value: 5000, label: t('app.nodes.refresh.seconds', { value: 5 }) },
  { value: 10000, label: t('app.nodes.refresh.seconds', { value: 10 }) },
  { value: 30000, label: t('app.nodes.refresh.seconds', { value: 30 }) },
])
const nodeDisplayName = (node: NodeSummary) => {
  if (node.id === 'local') return t('app.nodes.local')
  return node.name
}

const statusLabel = (status: NodeStatus) => {
  switch (status) {
    case 'draft':
      return t('app.nodes.status.draft')
    case 'deploying':
      return t('app.nodes.status.deploying')
    case 'deploy_failed':
      return t('app.nodes.status.deployFailed')
    case 'awaiting_registration':
      return t('app.nodes.status.awaitingRegistration')
    case 'online':
      return t('app.nodes.status.online')
    case 'degraded':
      return t('app.nodes.status.degraded')
    case 'offline':
      return t('app.nodes.status.offline')
    case 'conflict':
      return t('app.nodes.status.conflict')
    case 'retired':
      return t('app.nodes.status.retired')
    default:
      return t('app.nodes.status.unknown')
  }
}

const statusTagType = (status: NodeStatus): 'success' | 'danger' | 'warning' | 'info' => {
  if (status === 'deploying' || status === 'awaiting_registration') return 'warning'
  if (status === 'online') return 'success'
  if (status === 'degraded') return 'warning'
  if (['offline', 'conflict', 'deploy_failed'].includes(status)) return 'danger'
  return 'info'
}

/** 清除搜索和导航条件，重新展示全部节点。 */
function resetFilters() {
  filter.value = 'all'
  search.value = ''
}
const search = ref('')
const filter = ref('all')
const refreshDelayed = ref(false)
const refreshActive = ref(false)
let feedbackTimer: number | undefined
/** 状态筛选只将需要处理的异常归为一组，草稿和部署任务保留在全部节点。 */
function category(status: NodeStatus) {
  return ['degraded', 'conflict', 'deploy_failed', 'unknown'].includes(status) ? 'abnormal' : status
}
const filters = computed(() =>
  [
    { id: 'all', icon: 'network', label: t('app.nodes.browser.all') },
    { id: 'online', icon: 'activity', label: t('app.nodes.status.online') },
    { id: 'abnormal', icon: 'shield-check', label: t('app.nodes.browser.abnormal') },
    { id: 'offline', icon: 'server', label: t('app.nodes.status.offline') },
  ].map((item) => ({
    ...item,
    count:
      item.id === 'all'
        ? nodes.value.length
        : nodes.value.filter((n) => category(n.status) === item.id).length,
  })),
)
/** 分组使用独立前缀，避免与内置状态同名。 */
function groupKey(node: NodeSummary) {
  return 'group:' + (node.groupId || 'default')
}
const groups = computed(() => {
  const counts = new Map<string, number>()
  for (const node of nodes.value) counts.set(groupKey(node), (counts.get(groupKey(node)) ?? 0) + 1)
  return Array.from(counts, ([id, count]) => ({
    id,
    count,
    label: id === 'group:default' ? t('app.nodes.create.groupDefault') : id.slice(6),
  }))
})
const visibleNodes = computed(() => {
  const term = search.value.trim().toLowerCase()
  return nodes.value.filter(
    (node) =>
      (filter.value === 'all' ||
        filter.value === category(node.status) ||
        filter.value === groupKey(node)) &&
      (!term ||
        [nodeDisplayName(node), node.address, ...node.tags].some((value) =>
          value?.toLowerCase().includes(term),
        )),
  )
})
/** 仅展示当前快照中存在的 Agent 版本。 */
function agentVersion(node: NodeSummary) {
  const version = (node.metadata?.resource as { version?: unknown } | undefined)?.version
  return typeof version === 'string' ? version : ''
}
/** 地址复制不触发查看详情或切换节点。 */
async function copyAddress(address: string) {
  try {
    await navigator.clipboard.writeText(address)
    toastStore.success(t('fileProperties.copied'))
  } catch {
    toastStore.error(t('app.nodes.browser.copyFailed'))
  }
}
/** 快速刷新保持静默，慢请求仅旋转工具栏原有图标。 */
async function manualRefresh() {
  if (refreshActive.value) return
  refreshActive.value = true
  feedbackTimer = window.setTimeout(() => {
    refreshDelayed.value = true
  }, 300)
  try {
    if ((await nodeStore.refreshNodes()) === false && refreshActive.value)
      toastStore.error(t('app.nodes.browser.refreshFailed'))
  } catch {
    if (refreshActive.value) toastStore.error(t('app.nodes.browser.refreshFailed'))
  } finally {
    window.clearTimeout(feedbackTimer)
    refreshActive.value = false
    refreshDelayed.value = false
  }
}
const checkDetailItems = computed(() => {
  if (!checkDetail.value) return []
  return [
    { key: 'ssh', label: t('app.nodes.check.checks.ssh'), item: checkDetail.value.ssh },
    { key: 'service', label: t('app.nodes.check.checks.service'), item: checkDetail.value.service },
    { key: 'api', label: t('app.nodes.check.checks.api'), item: checkDetail.value.api },
  ]
})

const checkItemDetail = (item: NodeCheckResponse['ssh']) => {
  const base = item.message || ''
  if (item.code === 'service_missing') {
    const hint = t('app.nodes.check.messages.serviceMissingHint')
    return base ? `${base} · ${hint}` : hint
  }
  return base
}

const checkItemTagType = (status: string) => {
  if (status === 'passed') return 'success'
  if (status === 'warning') return 'warning'
  if (status === 'skipped') return 'info'
  return 'danger'
}

const checkItemStatusText = (status: string) => t(`app.nodes.precheck.status.${status}Short`)

const checkStatusLabel = computed(() => {
  const status = (checkDetail.value?.status ?? '').toLowerCase()
  if (status === 'online') return t('app.nodes.check.statusOnline')
  if (status === 'offline') return t('app.nodes.check.statusOffline')
  return t('app.nodes.check.statusUnknown')
})

/** 详情概览只显示有实际意义的版本、分组与最近在线时间。 */
const detailVersion = computed(() => {
  const version =
    selectedNodeDetail.value?.node.metadata?.resource?.version ??
    (detailNode.value && agentVersion(detailNode.value))
  return typeof version === 'string' && version ? version : t('app.nodes.status.unknown')
})
const detailGroup = computed(() => {
  const group = selectedNodeDetail.value?.node.groupName || detailNode.value?.groupId
  return group && group !== 'default' ? group : ''
})
const detailLastSeen = computed(() => {
  if (!detailNode.value || detailNode.value.status === 'online') return ''
  const lastSeen = selectedNodeDetail.value?.node.lastSeenAt || detailNode.value.lastSeenAt
  return lastSeen ? formatDateTime(lastSeen) : ''
})
const deploymentFailed = computed(() =>
  Boolean(
    selectedNodeDetail.value?.provisioning?.lastDeployResultStatus === 'failed' ||
    selectedNodeDetail.value?.provisioning?.lastDeployErrorSummary ||
    detailNode.value?.status === 'deploy_failed',
  ),
)

/** 将服务端枚举映射为面向用户的文案，未知状态不着色。 */
const detailValueLabel = (kind: 'runtime' | 'method', value?: string) => {
  const values =
    kind === 'runtime'
      ? ['active', 'expired', 'closed', 'revoked', 'superseded']
      : ['ssh_push', 'ssh_upgrade', 'ssh_repair', 'inventory_create', 'inventory_update']
  return value && values.includes(value)
    ? t(`app.nodes.detail.${kind}.${value}`)
    : t('app.nodes.status.unknown')
}

/** 部署信息使用单列键值展示，不重复输出内部部署任务状态。 */
const nodeDeployDetailItems = computed(() => {
  const provisioning = selectedNodeDetail.value?.provisioning
  if (!provisioning) return []
  const address = provisioning.sshAddr
  const sshTarget = address
    ? `${address.includes(':') && !address.startsWith('[') ? `[${address}]` : address}:${provisioning.sshPort ?? 22}`
    : t('app.nodes.status.unknown')
  return [
    {
      label: t('app.nodes.detail.deployMethod'),
      value: detailValueLabel('method', provisioning.deployMethod),
    },
    { label: t('app.nodes.detail.sshTarget'), value: sshTarget },
    {
      label: t('app.nodes.detail.installDir'),
      value: provisioning.installDir || t('app.nodes.status.unknown'),
    },
    { label: t('app.nodes.detail.deployAt'), value: formatDateTime(provisioning.lastDeployAt) },
  ]
})

/** 内部生命周期及完整会话信息仅放在可展开的连接诊断中。 */
const nodeDiagnosticItems = computed(() => {
  const node = selectedNodeDetail.value?.node
  const session = selectedNodeDetail.value?.session
  const items = [
    {
      label: t('app.nodes.detail.lifecycleStatus'),
      value: statusLabel(
        (node?.lifecycleStatus || detailNode.value?.lifecycleStatus) as NodeStatus,
      ),
    },
    {
      label: t('app.nodes.detail.runtimeStatus'),
      value: detailValueLabel('runtime', node?.runtimeStatus),
    },
  ]
  if (session)
    items.push(
      { label: t('app.nodes.detail.sessionId'), value: session.sessionId },
      { label: t('app.nodes.detail.registeredAt'), value: formatDateTime(session.registeredAt) },
      {
        label: t('app.nodes.detail.lastHeartbeatAt'),
        value: formatDateTime(session.lastHeartbeatAt),
      },
      {
        label: t('app.nodes.detail.leaseExpiresAt'),
        value: formatDateTime(session.leaseExpiresAt),
      },
    )
  return items
})

/** 批量升级选中的节点 ID 列表 */
const selectedNodeIds = ref<string[]>([])
const selectionMode = ref(false)

/** 退出批量选择时清理勾选。 */
const exitSelection = () => {
  selectionMode.value = false
  selectedNodeIds.value = []
}

/** 筛选范围变化后清除旧选择，避免提交当前不可见的节点。 */
watch([filter, search], () => {
  selectedNodeIds.value = []
  menu.value = null
})
watch(groups, (list) => {
  if (filter.value.startsWith('group:') && !list.some((item) => item.id === filter.value))
    filter.value = 'all'
})
const showUpgradeGuide = ref(!!props.payload?.highlightUpgrade)

watch(
  () => props.payload,
  (newPayload) => {
    if (newPayload?.highlightUpgrade) {
      showUpgradeGuide.value = true
    }
  },
  { deep: true },
)

/** 判断节点是否允许同步主控版本（排除本地节点，且必须在线） */
const isNodeUpgradable = (node: NodeSummary) => {
  return node.id !== 'local' && node.status === 'online'
}

/** 是否全部在线可升级节点均已选中 */
const isAllSelected = computed(() => {
  const upgradableNodes = visibleNodes.value.filter(isNodeUpgradable)
  if (upgradableNodes.length === 0) return false
  return upgradableNodes.every((n) => selectedNodeIds.value.includes(n.id))
})

/** 全选/全取消 */
const handleSelectAll = (val: boolean) => {
  if (val) {
    const upgradableNodes = visibleNodes.value.filter(isNodeUpgradable)
    selectedNodeIds.value = upgradableNodes.map((n) => n.id)
  } else {
    selectedNodeIds.value = []
  }
}

/** 单选/取消单选 */
const handleSelectChange = (nodeId: string, val: boolean) => {
  if (val) {
    if (!visibleNodes.value.some((node) => node.id === nodeId && isNodeUpgradable(node))) return
    if (!selectedNodeIds.value.includes(nodeId)) {
      selectedNodeIds.value.push(nodeId)
    }
  } else {
    selectedNodeIds.value = selectedNodeIds.value.filter((id) => id !== nodeId)
  }
}

const closeCheckDrawer = () => {
  isCheckDrawerVisible.value = false
}

const detailNodeId = ref<string | null>(null)
const detailNode = computed(() => nodes.value.find((node) => node.id === detailNodeId.value))
const selectedNodeName = computed(() => (detailNode.value ? nodeDisplayName(detailNode.value) : ''))
const detailError = ref(false)
let detailRequest = 0
let loadingDetailId: string | null = null

/** 关闭详情时使在途请求失效，避免旧响应覆盖后续选择。 */
const closeNodeDetail = () => {
  detailRequest += 1
  loadingDetailId = null
  detailNodeId.value = null
  selectedNodeDetail.value = null
  nodeDetailLoading.value = false
  detailError.value = false
}

/** 仅为当前打开的外部节点请求详情。 */
const loadSelectedNodeDetail = async (silent = false) => {
  const nodeId = detailNodeId.value
  if (!nodeId || nodeId === 'local' || loadingDetailId === nodeId) return
  const request = ++detailRequest
  loadingDetailId = nodeId
  if (!silent) nodeDetailLoading.value = true
  try {
    const res = await nodesApi.detail(nodeId)
    if (request !== detailRequest || detailNodeId.value !== nodeId) return
    if (!res.success || !res.data) throw new Error()
    detailError.value = false
    selectedNodeDetail.value = res.data
  } catch {
    if (request !== detailRequest || detailNodeId.value !== nodeId) return
    if (!silent || !detailError.value) toastStore.error(t('app.nodes.detailLoadFailed'))
    detailError.value = true
  } finally {
    if (request === detailRequest) {
      loadingDetailId = null
      nodeDetailLoading.value = false
    }
  }
}

/** 普通模式查看详情，选择模式仅切换升级勾选。 */
const activateCard = (node: NodeSummary) => {
  menu.value = null
  if (selectionMode.value) {
    if (isNodeUpgradable(node))
      handleSelectChange(node.id, !selectedNodeIds.value.includes(node.id))
    return
  }
  closeNodeDetail()
  detailNodeId.value = node.id
  void loadSelectedNodeDetail()
}

const menu = ref<{ nodeId: string; x: number; y: number } | null>(null)
const menuNode = computed(() => nodes.value.find((node) => node.id === menu.value?.nodeId))
const menuActions = computed(() => {
  const node = menuNode.value
  if (!node) return []
  return [
    {
      label: node.id === currentNodeId.value ? t('app.nodes.current') : t('app.nodes.switchToNode'),
      disabled: node.id === currentNodeId.value || node.status !== 'online',
      handler: () => switchCurrentNode(node.id),
    },
    ...(node.id === 'local' ? [] : getNodeActions(node)),
  ]
})

/** 右键与键盘菜单入口共享目标，不触发卡片查看或勾选。 */
const openNodeMenu = (event: MouseEvent | KeyboardEvent, node: NodeSummary) => {
  event.preventDefault()
  event.stopPropagation()
  const card = event.currentTarget as HTMLElement
  card.focus()
  const rect = card.getBoundingClientRect()
  const anchor = event.type === 'click'
  menu.value = {
    nodeId: node.id,
    x: anchor ? rect.left : 'clientX' in event ? event.clientX : rect.left + 16,
    y: anchor ? rect.bottom + 4 : 'clientY' in event ? event.clientY : rect.top + 32,
  }
}

/** 使用键盘查看卡片或打开其上下文菜单。 */
const handleCardKeydown = (event: KeyboardEvent, node: NodeSummary) => {
  if (event.target !== event.currentTarget) return
  if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))
    openNodeMenu(event, node)
  else if (event.key === 'Enter' || event.key === ' ') {
    event.preventDefault()
    activateCard(node)
  }
}

const fetchNodes = async () => {
  try {
    await nodeStore.refreshNodes()
  } catch {
    return
  }
}

const isChecking = (id?: string) => {
  if (!id) return false
  return checkingIds.value.has(id)
}

const setChecking = (id: string, active: boolean) => {
  const next = new Set(checkingIds.value)
  if (active) {
    next.add(id)
  } else {
    next.delete(id)
  }
  checkingIds.value = next
}

const isDeleting = (id?: string) => {
  if (!id) return false
  return deletingIds.value.has(id)
}

const setDeleting = (id: string, active: boolean) => {
  const next = new Set(deletingIds.value)
  if (active) {
    next.add(id)
  } else {
    next.delete(id)
  }
  deletingIds.value = next
}

/** 手动检测只展示本次诊断结果，卡片状态仍由会话刷新维护。 */
const checkNode = async (node: NodeSummary) => {
  if (!node.id || node.id === 'local') return
  if (isChecking(node.id)) return
  setChecking(node.id, true)
  try {
    const res = await nodesApi.check(node.id)
    if (!res.success) {
      toastStore.error(res.message || t('app.nodes.check.failed'))
      return
    }
    const payload = res.data as NodeCheckResponse | undefined
    if (!payload) {
      toastStore.error(t('app.nodes.check.failed'))
      return
    }
    checkDetail.value = payload
    checkDetailTarget.value = node
    isCheckDrawerVisible.value = true
  } catch {
    toastStore.error(t('app.nodes.check.failed'))
  } finally {
    setChecking(node.id, false)
  }
}

const startCreate = () => {
  if (hasDeploySession.value) return
  Object.assign(createForm, createFormDefaults())
  activeView.value = 'create'
  isEditActive.value = false
  editTarget.value = null
  precheckResult.value = null
  pendingDeployPayload.value = null
  deployError.value = ''
}

const cancelCreate = () => {
  activeView.value = 'list'
  Object.assign(createForm, createFormDefaults())
  precheckResult.value = null
  pendingDeployPayload.value = null
  deployError.value = ''
}

const returnToCreate = () => {
  precheckResult.value = null
  pendingDeployPayload.value = null
  activeView.value = 'create'
}

const submitCreate = async () => {
  if (precheckSubmitting.value) return
  precheckSubmitting.value = true
  precheckResult.value = null
  deployError.value = ''
  const groupId = createForm.groupId === 'custom' ? createForm.groupCustom : createForm.groupId
  const payload = {
    name: createForm.name || undefined,
    groupId: groupId || undefined,
    description: createForm.description || undefined,
    addr: createForm.addr || undefined,
    port: createForm.port || undefined,
    user: createForm.user || undefined,
    authMode: createForm.authMode || undefined,
    pwd: createForm.pwd || undefined,
    privateKey: createForm.privateKey || undefined,
    privateKeyPassphrase: createForm.privateKeyPassphrase || undefined,
    tags: createForm.tags
      ? createForm.tags
          .split(',')
          .map((item) => item.trim())
          .filter(Boolean)
      : undefined,
    installDir: createForm.installDir || undefined,
    veydeckUrl: createForm.veydeckUrl.trim() || undefined,
  }
  const precheckPayload = {
    name: createForm.name || undefined,
    addr: createForm.addr || undefined,
    port: createForm.port || undefined,
    user: createForm.user || undefined,
    authMode: createForm.authMode || undefined,
    pwd: createForm.authMode === 'password' ? createForm.pwd || undefined : undefined,
    privateKey: createForm.authMode === 'key' ? createForm.privateKey || undefined : undefined,
    privateKeyPassphrase:
      createForm.authMode === 'key' ? createForm.privateKeyPassphrase || undefined : undefined,
    installDir: createForm.installDir || undefined,
    veydeckUrl: createForm.veydeckUrl.trim() || undefined,
  }
  try {
    const res = await nodesApi.precheck(precheckPayload)
    if (!res.success || !res.data) {
      const message = res.message || t('app.nodes.precheck.failed')
      toastStore.error(message)
      precheckSubmitting.value = false
      return
    }
    precheckResult.value = res.data
    pendingDeployPayload.value = res.data.passed ? payload : null
    activeView.value = 'precheck'
    deployLogs.value = []
    deployError.value = ''
    deployTarget.value = {
      id: 'pending',
      name: createForm.name || createForm.addr || '-',
      groupId: undefined,
      address: createForm.addr || '-',
      status: 'unknown',
      tags: [],
    }
    if (!res.data.passed) {
      precheckSubmitting.value = false
      return
    }
  } catch {
    toastStore.error(t('app.nodes.precheck.failed'))
    precheckSubmitting.value = false
    return
  }
  precheckSubmitting.value = false
}

const parseAddress = (address: string) => {
  const trimmed = address.trim()
  const match = trimmed.match(/^(.*):(\d+)$/)
  if (match) {
    return { addr: match[1] ?? '', port: match[2] ?? '' }
  }
  return { addr: trimmed, port: '' }
}

const startEdit = async (node: NodeSummary) => {
  if (!node.id || node.id === 'local') return
  activeView.value = 'list'
  isEditActive.value = true
  editTarget.value = node
  const request = ++editRequest
  const parsed = parseAddress(node.address)

  // 默认初始占位
  editForm.name = node.name
  if (node.groupId === 'default') {
    editForm.groupId = 'default'
    editForm.groupCustom = ''
  } else {
    editForm.groupId = 'custom'
    editForm.groupCustom = node.groupId || ''
  }
  editForm.tags = node.tags ? node.tags.join(', ') : ''
  editForm.description = node.description || ''
  editForm.addr = parsed.addr
  editForm.port = parsed.port || '22'
  editForm.user = 'root'
  editForm.authMode = 'key'
  editForm.pwd = ''
  editForm.privateKey = ''
  editForm.privateKeyPassphrase = ''
  editForm.veydeckUrl = ''

  // 名称、分组和描述来自列表，等待连接配置期间允许编辑这些字段。
  const initial = {
    name: editForm.name,
    groupId: editForm.groupId,
    groupCustom: editForm.groupCustom,
    tags: editForm.tags,
    description: editForm.description,
  }
  editDetailLoading.value = true
  try {
    await Promise.all([
      (async () => {
        try {
          const res = await nodesApi.detail(node.id)
          if (request === editRequest && res.success && res.data) {
            const prov = res.data.provisioning
            if (prov) {
              editForm.addr = prov.sshAddr || parsed.addr
              editForm.port = prov.sshPort ? String(prov.sshPort) : parsed.port || '22'
              editForm.user = prov.sshUser || 'root'
              editForm.authMode = prov.sshAuthMode || 'password'
              if (prov.sshAuthMode === 'key') {
                editForm.privateKey = '~/.ssh/id_ed25519'
              }
            }
          }
        } catch {
          // 沿用列表中的节点信息。
        }
      })(),
      (async () => {
        try {
          const res = await nodesApi.about(node.id)
          if (request === editRequest && res.success && res.data) {
            editForm.veydeckUrl = res.data.veydeckUrl || ''
          }
        } catch {
          // 保留当前表单中的连接地址。
        }
      })(),
    ])
  } finally {
    if (request === editRequest) {
      editDetailLoading.value = false
      originalFormJson = JSON.stringify({ ...editForm, ...initial })
    }
  }
}

const cancelEdit = () => {
  editRequest++
  editSubmitting.value = false
  editDetailLoading.value = false
  editTarget.value = null
  isEditActive.value = false
}

const submitEdit = async () => {
  if (
    editSubmitting.value ||
    editDetailLoading.value ||
    !editTarget.value?.id ||
    editTarget.value.id === 'local'
  )
    return

  // 检查表单是否有改动。如果没有改动，直接关闭弹窗返回，不发送请求
  if (JSON.stringify(editForm) === originalFormJson) {
    cancelEdit()
    return
  }

  const originalForm = JSON.parse(originalFormJson)
  const isVeydeckUrlChanged = editForm.veydeckUrl !== originalForm.veydeckUrl

  const request = editRequest
  editSubmitting.value = true
  const payload = {
    name: editForm.name || undefined,
    groupId: editForm.groupId === 'custom' ? editForm.groupCustom || 'default' : 'default',
    tags: editForm.tags
      ? editForm.tags
          .split(',')
          .map((t) => t.trim())
          .filter(Boolean)
      : [],
    description: editForm.description || '',
    addr: editForm.addr || undefined,
    port: editForm.port || undefined,
    user: editForm.user || undefined,
    authMode: editForm.authMode || undefined,
    pwd: editForm.authMode === 'password' ? editForm.pwd || undefined : undefined,
    privateKey: editForm.authMode === 'key' ? editForm.privateKey || undefined : undefined,
    privateKeyPassphrase:
      editForm.authMode === 'key' ? editForm.privateKeyPassphrase || undefined : undefined,
    veydeckUrl: isVeydeckUrlChanged ? editForm.veydeckUrl || undefined : undefined,
  }
  try {
    const res = await nodesApi.update(editTarget.value.id, payload)
    if (request !== editRequest) return
    if (!res.success) {
      const msg = res.message || t('app.nodes.edit.failed')
      toastStore.error(msg)
      editSubmitting.value = false
      return
    }
  } catch {
    if (request !== editRequest) return
    const msg = t('app.nodes.edit.failed')
    toastStore.error(msg)
    editSubmitting.value = false
    return
  }
  editSubmitting.value = false
  cancelEdit()
  await fetchNodes()
}

const handleDeleteAction = async (node: NodeSummary) => {
  if (!node.id || node.id === 'local') return
  const useSimpleMessage = node.status === 'retired' || node.status === 'draft'
  const message = useSimpleMessage
    ? t('app.nodes.delete.confirmMessageSimple', { name: node.name })
    : t('app.nodes.delete.confirmMessage', { name: node.name })
  const confirmed = await showConfirmation(
    message,
    t('app.nodes.delete.confirmTitle'),
    t('app.nodes.delete.confirmAction'),
    t('confirmation.cancel'),
    'danger',
  )
  if (!confirmed) return
  if (isDeleting(node.id)) return
  setDeleting(node.id, true)
  try {
    const res = await nodesApi.remove(node.id)
    if (!res.success) {
      toastStore.error(res.message || t('app.nodes.delete.failed'))
      return
    }
    toastStore.success(t('app.nodes.delete.success'))
    await fetchNodes()
  } catch {
    toastStore.error(t('app.nodes.delete.failed'))
  } finally {
    setDeleting(node.id, false)
  }
}

/**
 * 根据节点的当前生命周期状态，动态计算其可用的操作菜单项。
 *
 * @param node 节点摘要信息
 * @returns 过滤并设置状态后的操作项数组
 */
const getNodeActions = (node: NodeSummary) => {
  const actions = []
  const status = node.status

  // 1. 检测 (Check) - 当节点非草稿、非部署中、且非退役时可用
  const canCheck = !['draft', 'deploying', 'retired'].includes(status)
  if (canCheck) {
    actions.push({
      label: isChecking(node.id) ? t('app.nodes.check.submitting') : t('app.nodes.check.action'),
      handler: () => checkNode(node),
      disabled: isChecking(node.id) || status === 'deploying',
    })
  }

  // 2. 编辑 (Edit) - 非部署中、且非退役状态下可用（已退役节点无法编辑，只能删除重新录入）
  const canEdit = !['deploying', 'retired'].includes(status)
  if (canEdit) {
    actions.push({
      label: t('app.nodes.actions.edit'),
      handler: () => startEdit(node),
    })
  }
  // 已有部署会话时保留其进度和结果，避免被另一次操作覆盖。
  if (!['retired', 'deploying'].includes(status)) {
    actions.push({
      label: t('app.nodes.actions.redeploy'),
      disabled: hasDeploySession.value || isChecking(node.id),
      handler: () => confirmRedeploy(node),
    })
  }

  // 4. 退役 (Retire) - 在非草稿、非部署中、且非退役的状态下可用
  const canRetire = !['draft', 'deploying', 'retired'].includes(status)
  if (canRetire) {
    actions.push({
      label: t('app.nodes.actions.retire'),
      handler: () => executeNodeAction(node, 'retire'),
      class: 'btn-stop',
    })
  }

  // 5. 卸载 (Uninstall) - 在非草稿、非部署中、且非退役的状态下可用
  const canUninstall = !['draft', 'deploying', 'retired'].includes(status)
  if (canUninstall) {
    actions.push({
      label: t('app.nodes.actions.uninstall'),
      handler: () => executeNodeAction(node, 'uninstall'),
      class: 'btn-delete',
    })
  }

  // 6. 删除 (Delete) 只用于清理主控侧记录。在线类节点必须先卸载或退役，
  // 避免远端 agent 继续运行并重新注册，形成孤儿节点或会话冲突。
  const canDelete = [
    'draft',
    'deploy_failed',
    'offline',
    'unknown',
    'conflict',
    'retired',
  ].includes(status)
  if (canDelete) {
    actions.push({
      label: isDeleting(node.id) ? t('app.nodes.delete.submitting') : t('app.nodes.actions.delete'),
      handler: () => handleDeleteAction(node),
      disabled: isDeleting(node.id),
      class: 'btn-delete',
    })
  }

  return actions
}

/** 释放当前窗口持有的操作守卫，后台执行时仍保留。 */
function stopPollingProgress() {
  if (deployPollInterval !== null) {
    window.clearInterval(deployPollInterval)
    deployPollInterval = null
  }
  if (deployOperationId) {
    windowStore.finishGlobalOperation(deployOperationId)
    deployOperationId = null
  }
}

/** 只在当前任务收到终态后显示结果，查询暂时失败时保留现有日志。 */
function startPollingProgress(nodeId: string, taskId: string) {
  let pending = false
  let disconnected = false
  const timer = window.setInterval(async () => {
    if (pending) return
    pending = true
    try {
      const res = await nodesApi.getDeployProgress(nodeId, taskId)
      if (deployPollInterval !== timer) return
      if (!res.success || !res.data) {
        if (res.code === 404) {
          showDeployFailure(t('app.nodes.deploy.notFound'))
          return
        }
        throw new Error()
      }
      disconnected = false
      deployLogs.value = res.data.logs
      deployProgressPercent.value = res.data.progressPercent
      if (!res.data.isFinished) return
      if (res.data.error) {
        showDeployFailure(res.data.error)
        return
      }
      stopPollingProgress()
      deployRunning.value = false
      deployFinished.value = true
      const name = deployTarget.value?.name || ''
      toastStore.success(
        redeploying.value
          ? t('app.nodes.deploy.redeploySuccess', { name })
          : t('app.nodes.deploy.success', { name }),
      )
      void fetchNodes()
    } catch {
      if (deployPollInterval === timer && !disconnected) {
        disconnected = true
        toastStore.error(t('app.nodes.deploy.progressUnavailable'))
      }
    } finally {
      pending = false
    }
  }, 1500)
  deployPollInterval = timer
}

/** 后台失败也要给出反馈，保留日志和错误供返回工作台排查。 */
function showDeployFailure(message: string) {
  stopPollingProgress()
  deployRunning.value = false
  deployFinished.value = true
  deployError.value = message
  toastStore.error(message)
  void fetchNodes()
}

/** 首次部署与重新部署共享任务进度，只有首次部署会提交创建表单。 */
async function startDeploy(request: { node: NodeSummary } | { payload: Record<string, unknown> }) {
  if (hasDeploySession.value) return
  const existing = 'node' in request ? request.node : undefined
  redeploying.value = !!existing
  deployLaunching.value = true
  deployError.value = ''
  deployLogs.value = []
  deployProgressPercent.value = 0
  deployTarget.value = existing || {
    id: 'pending',
    name: createForm.name || createForm.addr || '-',
    address: createForm.addr || '-',
    status: 'unknown',
    tags: [],
  }
  activeView.value = 'deploy'
  const failure = existing ? t('app.nodes.deploy.redeployFailed') : t('app.nodes.deploy.failed')
  try {
    const res =
      'node' in request
        ? await nodesApi.redeploy(request.node.id)
        : await nodesApi.deployCreate(request.payload)
    if (disposed) return
    const nodeId = existing?.id || res.data?.node?.nodeId
    if (!res.success || !nodeId || !res.data?.taskId) {
      showDeployFailure(res.success ? failure : res.message || failure)
      return
    }
    deployTarget.value = { ...deployTarget.value, id: nodeId }
    deployLogs.value = res.data.logs ?? []
    deployOperationId = `node-deploy:${res.data.taskId}`
    const name = deployTarget.value.name
    windowStore.registerGlobalOperation({
      operationId: deployOperationId,
      sourceAppId: 'node-manager',
      title: existing
        ? t('app.nodes.deploy.redeployTitle', { name })
        : t('app.nodes.deploy.operationTitle', { name }),
      cancellable: false,
      reason: t('app.nodes.deploy.operationBusy'),
    })
    deployRunning.value = true
    startPollingProgress(nodeId, res.data.taskId)
  } catch {
    if (!disposed) showDeployFailure(failure)
  } finally {
    deployLaunching.value = false
  }
}

const deployedNode = computed(() => nodes.value.find((node) => node.id === deployTarget.value?.id))
/** 仅在列表已确认目标后提供详情或切换，沿用窗口保护。 */
async function afterDeploy(action: 'detail' | 'switch' | 'another') {
  const node = deployedNode.value
  finishDeploy()
  // 列表视图会清理上一个阶段的详情和选择，等它完成后再打开新节点。
  await nextTick()
  if (action === 'another') startCreate()
  else if (node && action === 'detail') activateCard(node)
  else if (node?.status === 'online') void switchCurrentNode(node.id)
}
const showDeployProgress = () => {
  if (deployRunning.value || deployFinished.value) activeView.value = 'deploy'
}

const backgroundDeploy = () => {
  if (deployRunning.value && !deployLaunching.value) activeView.value = 'list'
}

const finishDeploy = () => {
  if (!deployFinished.value) return
  activeView.value = 'list'
  stopPollingProgress()
  deployLogs.value = []
  deployError.value = ''
  deployProgressPercent.value = 0
  deployTarget.value = null
  redeploying.value = false
  deployFinished.value = false
  pendingDeployPayload.value = null
  precheckResult.value = null
  Object.assign(createForm, createFormDefaults())
  void fetchNodes()
}

const handleProvisionBack = () => {
  if (activeView.value === 'deploy') {
    if (deployFinished.value) finishDeploy()
    else backgroundDeploy()
    return
  }
  cancelCreate()
}

const confirmDeploy = async () => {
  if (!pendingDeployPayload.value || !precheckResult.value?.passed) return
  isEditActive.value = false
  await startDeploy({ payload: pendingDeployPayload.value })
}

/** 重新部署会短暂中断连接，必须明确告知覆盖范围。 */
async function confirmRedeploy(node: NodeSummary) {
  if (hasDeploySession.value || node.id === 'local') return
  const confirmed = await showConfirmation(
    t('app.nodes.actions.confirmRedeploy', { name: node.name }),
    t('app.nodes.actions.redeploy'),
    t('app.nodes.actions.redeploy'),
    t('confirmation.cancel'),
    'danger',
  )
  if (confirmed) await startDeploy({ node })
}

const executeNodeAction = async (node: NodeSummary, action: 'retire' | 'uninstall') => {
  const actionLabel = t(`app.nodes.actions.${action}`)
  const isUninstallingCurrentNode = action === 'uninstall' && currentNodeId.value === node.id
  if (isUninstallingCurrentNode) {
    const guardMessage = buildNodeSwitchBlockMessage()
    if (guardMessage) {
      toastStore.error(guardMessage)
      return
    }
  }
  const confirmMessage = isUninstallingCurrentNode
    ? t('app.nodes.actions.confirmCurrentUninstallMessage', { name: node.name })
    : t('app.nodes.actions.confirmMessage', { action: actionLabel, name: node.name })
  const confirmed = await showConfirmation(
    confirmMessage,
    t('app.nodes.actions.confirmTitle'),
    actionLabel,
    t('confirmation.cancel'),
    'danger',
  )
  if (!confirmed) return

  try {
    const res =
      action === 'retire' ? await nodesApi.retire(node.id) : await nodesApi.uninstall(node.id)
    if (!res.success) {
      toastStore.error(res.message || t('app.nodes.actions.failed', { action: actionLabel }))
      return
    }
    if (isUninstallingCurrentNode) {
      const switchResult = nodeStore.requestSwitchCurrentNode('local')
      if (switchResult.switched) {
        toastStore.success(t('app.nodes.actions.currentUninstallSuccess'))
      } else {
        toastStore.error(switchResult.reason || t('app.nodes.switchFailed'))
      }
    } else {
      toastStore.success(t('app.nodes.actions.success', { action: actionLabel }))
    }
    await fetchNodes()
  } catch {
    toastStore.error(t('app.nodes.actions.failed', { action: actionLabel }))
  }
}

watch(
  refreshInterval,
  (value) => {
    nodeStore.startAutoRefresh(value)
  },
  { immediate: true },
)

watch(activeView, () => {
  menu.value = null
  closeNodeDetail()
  exitSelection()
})

watch(
  () => nodeStore.nodes,
  () => {
    selectedNodeIds.value = selectedNodeIds.value.filter((id) =>
      visibleNodes.value.some((node) => node.id === id && isNodeUpgradable(node)),
    )
    if (menu.value && !visibleNodes.value.some((node) => node.id === menu.value?.nodeId))
      menu.value = null
    if (detailNodeId.value && !detailNode.value) closeNodeDetail()
    else void loadSelectedNodeDetail(true)
  },
  { deep: true },
)

onUnmounted(() => {
  disposed = true
  refreshActive.value = false
  window.clearTimeout(feedbackTimer)
  editRequest++
  nodeStore.startAutoRefresh(10000)
  stopPollingProgress()
  closeNodeDetail()
})

const isUpgradeDialogOpen = ref(false)
const upgradeSubmitting = ref(false)
const releases = ref<UpgradeReleaseRecord[]>([])
const upgradeForm = reactive({
  targetVersion: '',
})

const releaseOptions = computed(() =>
  releases.value.map((r) => ({
    value: r.version,
    label: `${r.version} (${r.channel})`,
  })),
)

const getNodeNameById = (id: string) => {
  const node = nodes.value.find((n) => n.id === id)
  return node ? nodeDisplayName(node) : id
}

const openUpgradeDialog = async () => {
  if (selectedNodeIds.value.length === 0) return
  upgradeForm.targetVersion = ''
  releases.value = []
  isUpgradeDialogOpen.value = true
  try {
    const res = await upgradesApi.listReleases()
    if (res.success && res.data) {
      releases.value = res.data.releases.filter((r) => r.nodeSyncEligible)
      upgradeForm.targetVersion = releases.value[0]?.version ?? ''
    }
  } catch {
    toastStore.error(t('app.nodes.upgradeDialog.noReleases'))
  }
}

const submitUpgradePlan = async () => {
  if (!upgradeForm.targetVersion || selectedNodeIds.value.length === 0) return
  upgradeSubmitting.value = true
  try {
    const payload = {
      targetVersion: upgradeForm.targetVersion,
      component: 'agent' as const,
      nodeIds: selectedNodeIds.value,
    }
    const createResponse = await upgradesApi.createPlan(payload)
    if (!createResponse.success || !createResponse.data) {
      toastStore.error(createResponse.message || t('app.nodes.upgradeDialog.createPlanFailed'))
      return
    }
    const startResponse = await upgradesApi.startPlan(createResponse.data.plan.planId)
    if (!startResponse.success || !startResponse.data) {
      toastStore.error(startResponse.message || t('app.nodes.upgradeDialog.startPlanFailed'))
      return
    }

    exitSelection()
    isUpgradeDialogOpen.value = false

    // 缓存升级状态并跳转
    window.sessionStorage.setItem('veydeck.activeUpgradePlanId', startResponse.data.plan.planId)
    window.sessionStorage.setItem(
      'veydeck.activeUpgradePlanDetail',
      JSON.stringify(startResponse.data),
    )

    toastStore.success(t('app.nodes.upgradeDialog.startPlanSuccess') || '升级任务已成功启动')
    router.push({ path: '/upgrade-progress', query: { planId: startResponse.data.plan.planId } })
  } catch {
    toastStore.error(t('app.nodes.upgradeDialog.startPlanFailed'))
  } finally {
    upgradeSubmitting.value = false
  }
}

const nodeManagerBusy = computed(
  () =>
    precheckSubmitting.value ||
    deployLaunching.value ||
    deployRunning.value ||
    editSubmitting.value ||
    upgradeSubmitting.value,
)

watch(
  nodeManagerBusy,
  (busy) => {
    if (!props.windowId) return
    windowStore.updateWindowRuntimeState(props.windowId, {
      busy,
      allowsNodeSwitch: !busy,
      blockLevel: busy ? 'busy' : 'open',
      blockReason: busy ? t('app.nodes.guardBusy') : t('app.nodes.guardOpen'),
    })
  },
  { immediate: true },
)

// 通知只定位节点详情，不切换桌面当前节点或改变升级选择。
watch(
  () => props.payload,
  async (payload, _, onCleanup) => {
    const id = payload?.nodeId
    if (typeof id !== 'string' || !id) return
    let cancelled = false
    onCleanup(() => {
      cancelled = true
    })
    if (!nodes.value.some((node) => node.id === id)) await fetchNodes()
    if (cancelled) return
    if (
      activeView.value !== 'list' ||
      isEditActive.value ||
      selectionMode.value ||
      isUpgradeDialogOpen.value ||
      isCheckDrawerVisible.value
    ) {
      toastStore.warning(t('app.notificationCenter.targetBusy'))
      return
    }
    const node = nodes.value.find((node) => node.id === id)
    if (node) activateCard(node)
    else toastStore.error(t('app.nodes.detailLoadFailed'))
  },
  { immediate: true },
)

onMounted(() => {
  fetchNodes()
})
</script>

<template>
  <div class="node-manager" data-page="node-manager" data-veydeck-app="nodes">
    <!-- 升级引导 Alert 提示条 -->
    <VeyAlert
      v-if="showUpgradeGuide && activeView === 'list'"
      :title="t('app.nodes.upgradeGuideTitle')"
      type="info"
      closeable
      style="margin-bottom: 12px"
      @close="showUpgradeGuide = false"
    >
      {{ t('app.nodes.upgradeGuideDesc') }}
    </VeyAlert>

    <div v-if="activeView === 'list'" class="browser" data-ui="node-browser">
      <aside class="sidebar" data-ui="node-sidebar">
        <nav :aria-label="t('app.nodes.appName')">
          <h3>{{ t('app.nodes.appName') }}</h3>
          <button
            v-for="item in filters"
            :key="item.id"
            type="button"
            :data-slot="item.id"
            :aria-pressed="filter === item.id"
            @click="filter = item.id"
          >
            <VeyIcon :name="item.icon" :size="16" decorative /><span>{{ item.label }}</span
            ><small>{{ item.count }}</small>
          </button>
          <h3>{{ t('app.nodes.browser.groups') }}</h3>
          <button
            v-for="group in groups"
            :key="group.id"
            type="button"
            data-ui="node-group"
            :title="group.label"
            :aria-pressed="filter === group.id"
            @click="filter = group.id"
          >
            <VeyIcon name="folder" :size="16" decorative /><span>{{ group.label }}</span
            ><small>{{ group.count }}</small>
          </button>
        </nav>
        <div class="refresh-settings">
          <h3>
            <VeyIcon name="settings" :size="15" decorative />{{ t('app.nodes.browser.auto') }}
          </h3>
          <VeySelect
            v-model="refreshInterval"
            :options="refreshOptions"
            data-ui="node-refresh-interval"
            :aria-label="t('app.nodes.browser.auto')"
          />
        </div>
      </aside>
      <div class="content">
        <header class="toolbar" data-ui="toolbar">
          <VeyInput
            class="search"
            v-model="search"
            clearable
            :placeholder="t('app.nodes.browser.search')"
            :aria-label="t('app.nodes.browser.search')"
            data-ui="node-search"
          />
          <div class="toolbar-actions">
            <template v-if="!selectionMode">
              <VeyButton
                type="secondary"
                :title="t('app.nodes.refresh.manual')"
                :aria-label="t('app.nodes.refresh.manual')"
                :disabled="refreshDelayed"
                data-ui="node-refresh"
                @click="manualRefresh"
                ><VeyIcon
                  name="refresh"
                  :class="{ rotating: refreshDelayed }"
                  :size="16"
                  decorative
              /></VeyButton>
              <VeyButton
                v-if="hasDeploySession"
                type="secondary"
                data-ui="node-deploy-resume"
                @click="showDeployProgress"
                >{{
                  deployFinished
                    ? t('app.nodes.deploy.viewResult')
                    : t('app.nodes.deploy.viewProgress') + ' ' + deployProgressPercent + '%'
                }}</VeyButton
              >
              <VeyButton
                type="secondary"
                :class="{ 'upgrade-btn-highlight': showUpgradeGuide }"
                data-ui="node-select-mode"
                @click="selectionMode = true"
                >{{ t('app.nodes.batchUpgrade') }}</VeyButton
              >
              <VeyButton
                type="primary"
                :disabled="hasDeploySession"
                data-ui="node-create"
                @click="startCreate"
                >{{ t('app.nodes.create.action') }}</VeyButton
              >
            </template>
            <template v-else>
              <VeyCheckbox
                :model-value="isAllSelected"
                :disabled="visibleNodes.filter(isNodeUpgradable).length === 0"
                data-ui="node-select-all"
                @change="handleSelectAll"
                >{{ t('app.nodes.selectAll') }}</VeyCheckbox
              >
              <VeyButton
                type="primary"
                :disabled="selectedNodeIds.length === 0"
                data-ui="node-upgrade-selected"
                @click="openUpgradeDialog"
              >
                {{ t('app.nodes.upgradeSelected') }} ({{ selectedNodeIds.length }})
              </VeyButton>
              <VeyButton type="secondary" data-ui="node-exit-selection" @click="exitSelection">{{
                t('app.nodes.exitSelection')
              }}</VeyButton>
            </template>
          </div>
        </header>
        <div class="node-grid-scroll" data-ui="node-grid">
          <div class="node-grid">
            <article
              v-for="node in visibleNodes"
              :key="node.id"
              class="node-card"
              :class="{
                'is-current': node.id === currentNodeId,
                'is-selected': selectedNodeIds.includes(node.id),
              }"
              data-ui="node-card"
              :data-node-id="node.id"
              :data-current="node.id === currentNodeId"
              @click="activateCard(node)"
              @contextmenu="openNodeMenu($event, node)"
              @keydown="handleCardKeydown($event, node)"
              tabindex="0"
              role="button"
              :aria-label="
                [
                  nodeDisplayName(node),
                  statusLabel(node.status),
                  node.id === currentNodeId ? t('app.nodes.current') : '',
                ]
                  .filter(Boolean)
                  .join(' · ')
              "
              :aria-pressed="selectionMode ? selectedNodeIds.includes(node.id) : undefined"
              :aria-disabled="selectionMode && !isNodeUpgradable(node) ? true : undefined"
            >
              <div class="card-heading">
                <span class="device-icon"
                  ><VeyIcon
                    :name="node.id === 'local' ? 'desktop' : 'server'"
                    :size="23"
                    decorative
                /></span>
                <div class="identity">
                  <strong :title="nodeDisplayName(node)">{{ nodeDisplayName(node) }}</strong>
                  <div class="address">
                    <span :title="node.address">{{ node.address || '—' }}</span
                    ><button
                      v-if="node.address && !selectionMode"
                      data-ui="node-copy"
                      :title="t('app.nodes.browser.copy')"
                      :aria-label="t('app.nodes.browser.copy')"
                      @click.stop="copyAddress(node.address)"
                    >
                      <VeyIcon name="copy" :size="13" decorative />
                    </button>
                  </div>
                </div>
                <div v-if="selectionMode" @click.stop @keydown.stop>
                  <VeyCheckbox
                    :model-value="selectedNodeIds.includes(node.id)"
                    :disabled="!isNodeUpgradable(node)"
                    :aria-label="nodeDisplayName(node)"
                    @change="(value) => handleSelectChange(node.id, value)"
                  />
                </div>
                <button
                  v-else
                  class="more"
                  data-ui="node-more"
                  :title="t('app.nodes.browser.more')"
                  :aria-label="t('app.nodes.browser.more') + ' · ' + nodeDisplayName(node)"
                  aria-haspopup="menu"
                  @click.stop="openNodeMenu($event, node)"
                >
                  <VeyIcon name="more-horizontal" :size="18" decorative />
                </button>
              </div>
              <div class="card-main">
                <div v-if="node.id === deployTarget?.id && deployRunning" class="deployment">
                  {{
                    redeploying
                      ? t('app.nodes.deploy.redeployRunning')
                      : t('app.nodes.status.deploying')
                  }}
                  · {{ deployProgressPercent }}%<progress
                    max="100"
                    :value="deployProgressPercent"
                  />
                </div>
                <NodeMetrics
                  v-else-if="['online', 'degraded'].includes(node.status)"
                  :node="node"
                />
                <div
                  v-else-if="node.status === 'deploying' || node.status === 'awaiting_registration'"
                  class="deployment"
                >
                  {{ statusLabel(node.status) }}<progress :aria-label="statusLabel(node.status)" />
                </div>
                <div v-else class="last-seen">
                  {{ t('app.nodes.detail.lastSeenAt')
                  }}<strong>{{ formatDateTime(node.lastSeenAt) }}</strong>
                </div>
              </div>
              <div class="card-footer">
                <span class="state" :data-tone="statusTagType(node.status)">{{
                  statusLabel(node.status)
                }}</span>
                <span class="version" :title="agentVersion(node)">{{ agentVersion(node) }}</span>
                <VeyTag
                  v-if="node.id === currentNodeId"
                  type="primary"
                  effect="light"
                  data-ui="node-current"
                  >{{ t('app.nodes.current') }}</VeyTag
                >
                <button
                  v-else-if="node.status === 'online' && !selectionMode"
                  class="switch"
                  data-ui="node-switch"
                  @click.stop="switchCurrentNode(node.id)"
                >
                  {{ t('app.nodes.browser.switch') }}
                </button>
              </div>
            </article>
          </div>
          <VeyEmpty
            v-if="!visibleNodes.length"
            icon="server"
            :description="
              t(nodes.length ? 'app.nodes.browser.noMatch' : 'app.nodes.messages.empty')
            "
          >
            <template v-if="nodes.length" #extra
              ><VeyButton data-ui="node-reset" type="secondary" @click="resetFilters">{{
                t('app.nodes.browser.reset')
              }}</VeyButton>
            </template></VeyEmpty
          >
        </div>
      </div>
    </div>
    <ApplicationDialog
      :visible="detailNodeId !== null"
      :title="`${t('app.nodes.detail.title')} · ${selectedNodeName}`"
      width="640px"
      data-ui="node-detail-dialog"
      @close="closeNodeDetail"
    >
      <div
        :key="detailNodeId || 'closed'"
        class="detail-body node-detail"
        :aria-busy="nodeDetailLoading"
        data-slot="detail"
      >
        <div v-if="detailNode" class="node-overview" data-ui="node-detail-overview">
          <div class="node-overview-line">
            <VeyTag :type="statusTagType(detailNode.status)">{{
              statusLabel(detailNode.status)
            }}</VeyTag>
            <span class="node-overview-address">{{ detailNode.address || '--' }}</span>
            <span>{{ t('app.nodes.detail.agentVersion') }} {{ detailVersion }}</span>
          </div>
          <div
            v-if="detailNode.status === 'online' || detailNode.status === 'degraded'"
            class="node-overview-resource"
          >
            <NodeMetrics :node="detailNode" detailed />
          </div>
          <div v-if="detailLastSeen">
            {{ t('app.nodes.detail.lastSeenAt') }}: {{ detailLastSeen }}
          </div>
          <div v-if="detailGroup || detailNode.tags.length" class="node-overview-line">
            <span v-if="detailGroup">{{ t('app.nodes.detail.group') }}: {{ detailGroup }}</span>
            <VeyTag v-for="tag in detailNode.tags" :key="tag">{{ tag }}</VeyTag>
          </div>
          <p v-if="detailNode.description">{{ detailNode.description }}</p>
        </div>

        <VeyButton v-if="detailError" type="secondary" @click="loadSelectedNodeDetail()">{{
          t('common.retry')
        }}</VeyButton>
        <VeyAlert
          v-if="selectedNodeDetail?.node?.lifecycleStatus === 'conflict'"
          :title="t('app.nodes.detail.conflict')"
          type="error"
          show-icon
        />
        <details
          v-if="selectedNodeDetail?.provisioning"
          :open="deploymentFailed"
          class="node-detail-section"
          data-ui="node-deployment-details"
        >
          <summary>{{ t('app.nodes.detail.deployment') }}</summary>
          <div class="node-detail-section-body">
            <VeyAlert
              v-if="deploymentFailed"
              type="error"
              :title="
                selectedNodeDetail.provisioning.lastDeployErrorSummary ||
                t('app.nodes.status.deployFailed')
              "
              show-icon
              data-ui="node-deployment-error"
            />
            <VeyDescriptions :items="nodeDeployDetailItems" :column="1" />
          </div>
        </details>
        <details
          v-if="selectedNodeDetail"
          class="node-detail-section"
          data-ui="node-connection-diagnostics"
        >
          <summary>{{ t('app.nodes.detail.diagnostics') }}</summary>
          <div class="node-detail-section-body">
            <VeyDescriptions :items="nodeDiagnosticItems" :column="1" />
          </div>
        </details>
      </div>
    </ApplicationDialog>

    <ApplicationDialog
      :visible="isEditActive"
      :title="t('app.nodes.form.editNode')"
      width="720px"
      :close-on-click-overlay="false"
      :close-disabled="editSubmitting"
      initial-focus-selector="[data-ui='node-edit-name'] input"
      data-ui="node-edit-dialog"
      @close="cancelEdit"
    >
      <form class="node-edit-form" :aria-busy="editDetailLoading" @submit.prevent>
        <!-- 基础配置 -->
        <div class="form-section">
          <div class="form-section-title">{{ t('app.nodes.sections.basic') }}</div>
          <div class="form-grid-2col">
            <VeyFormItem :label="t('app.nodes.create.name')">
              <VeyInput v-model="editForm.name" data-ui="node-edit-name" />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.addr')">
              <VeyInput :disabled="editDetailLoading" v-model="editForm.addr" />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.port')">
              <VeyInput :disabled="editDetailLoading" v-model="editForm.port" />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.user')">
              <VeyInput
                :disabled="editDetailLoading"
                v-model="editForm.user"
                autocomplete="username"
              />
            </VeyFormItem>
          </div>
        </div>

        <!-- 认证配置 -->
        <div class="form-section" :inert="editDetailLoading">
          <div class="form-section-title">{{ t('app.nodes.sections.auth') }}</div>
          <div class="form-grid-2col">
            <VeyFormItem :label="t('app.nodes.create.authMode')">
              <VeySelect
                v-model="editForm.authMode"
                :options="[
                  { label: t('app.nodes.create.authPassword'), value: 'password' },
                  { label: t('app.nodes.create.authKey'), value: 'key' },
                ]"
              />
            </VeyFormItem>
            <VeyFormItem
              v-if="editForm.authMode === 'password'"
              :label="t('app.nodes.create.password')"
            >
              <input type="text" autocomplete="username" style="display: none" />
              <VeyInput
                v-model="editForm.pwd"
                type="password"
                showPassword
                autocomplete="new-password"
              />
            </VeyFormItem>
            <VeyFormItem v-else :label="t('app.nodes.create.privateKeyPassphrase')">
              <input type="text" autocomplete="username" style="display: none" />
              <VeyInput
                v-model="editForm.privateKeyPassphrase"
                type="password"
                showPassword
                autocomplete="new-password"
              />
            </VeyFormItem>

            <template v-if="editForm.authMode === 'key'">
              <div class="grid-col-2">
                <VeyFormItem :label="t('app.nodes.create.privateKey')">
                  <VeyInput
                    v-model="editForm.privateKey"
                    :placeholder="t('app.nodes.create.privateKeyPlaceholder')"
                  />
                </VeyFormItem>
              </div>
            </template>
          </div>
        </div>

        <!-- 分组与描述 -->
        <div class="form-section">
          <div class="form-section-title">{{ t('app.nodes.sections.group') }}</div>
          <div class="form-grid-2col">
            <VeyFormItem :label="t('app.nodes.create.groupId')">
              <VeySelect
                v-model="editForm.groupId"
                :options="[
                  { label: t('app.nodes.create.groupDefault'), value: 'default' },
                  { label: t('app.nodes.create.groupCustom'), value: 'custom' },
                ]"
              />
            </VeyFormItem>
            <VeyFormItem
              v-if="editForm.groupId === 'custom'"
              :label="t('app.nodes.create.groupCustomInput')"
            >
              <VeyInput v-model="editForm.groupCustom" />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.tags')">
              <VeyInput v-model="editForm.tags" />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.description')" class="grid-col-2">
              <VeyInput v-model="editForm.description" />
            </VeyFormItem>
          </div>
        </div>

        <!-- 部署配置 -->
        <div class="form-section">
          <div class="form-section-title">{{ t('app.nodes.sections.install') }}</div>
          <div class="form-grid-2col">
            <VeyFormItem class="grid-col-2" :label="t('app.nodes.create.veydeckUrl')">
              <VeyInput
                :disabled="editDetailLoading"
                v-model="editForm.veydeckUrl"
                :placeholder="t('app.nodes.create.veydeckUrlPlaceholder')"
              />
            </VeyFormItem>
          </div>
        </div>
      </form>

      <template #footer>
        <VeyButton :disabled="editSubmitting" @click="cancelEdit">
          {{ t('app.nodes.edit.cancel') }}
        </VeyButton>
        <VeyButton
          type="primary"
          :loading="editSubmitting"
          :disabled="editDetailLoading"
          @click="submitEdit"
        >
          {{ t('app.nodes.edit.submit') }}
        </VeyButton>
      </template>
    </ApplicationDialog>

    <NodeContextMenu
      v-if="menu && menuNode"
      :key="menu.nodeId"
      :x="menu.x"
      :y="menu.y"
      :label="nodeDisplayName(menuNode)"
      :actions="menuActions"
      @close="menu = null"
    />

    <ApplicationDialog
      :visible="isCheckDrawerVisible"
      :title="t('app.nodes.check.drawerTitle')"
      width="680px"
      data-ui="node-check-dialog"
      @close="closeCheckDrawer"
    >
      <VeyDescriptions
        :items="[
          { label: t('app.nodes.check.target'), slot: 'target' },
          { label: t('app.nodes.check.statusLabel'), slot: 'status' },
        ]"
        border
        class="drawer-meta"
      >
        <template #target>
          {{ checkDetailTarget?.name ?? '-' }}
        </template>
        <template #status>
          <VeyTag :type="checkDetail?.status?.toLowerCase() === 'online' ? 'success' : 'danger'">
            {{ checkStatusLabel }}
          </VeyTag>
        </template>
      </VeyDescriptions>

      <div class="drawer-list">
        <VeyCard
          v-for="detail in checkDetailItems"
          :key="detail.key"
          shadow="never"
          class="drawer-list-item"
        >
          <template #header>
            <div class="drawer-list-header">
              <span>{{ detail.label }}</span>
              <VeyTag :type="checkItemTagType(detail.item.status)">
                {{ checkItemStatusText(detail.item.status) }}
              </VeyTag>
            </div>
          </template>
          <div class="check-item-detail">{{ checkItemDetail(detail.item) || '-' }}</div>
        </VeyCard>
      </div>

      <template #footer>
        <VeyButton type="primary" @click="closeCheckDrawer">{{
          t('app.nodes.check.close')
        }}</VeyButton>
      </template>
    </ApplicationDialog>

    <NodeProvisionWorkspace
      v-if="activeView !== 'list'"
      :phase="activeView"
      :form="createForm"
      :precheck-result="precheckResult"
      :precheck-submitting="precheckSubmitting"
      :redeploying="redeploying"
      :deploy-launching="deployLaunching"
      :deploy-running="deployRunning"
      :deploy-finished="deployFinished"
      :deployed-node="deployedNode"
      @result="afterDeploy"
      :deploy-target-name="deployTarget?.name || ''"
      :deploy-progress-percent="deployProgressPercent"
      :deploy-logs="deployLogs"
      :deploy-error="deployError"
      @back="handleProvisionBack"
      @precheck="submitCreate"
      @edit="returnToCreate"
      @deploy="confirmDeploy"
      @background="backgroundDeploy"
    />

    <!-- 弹窗：同步节点至主控版本。 -->
    <ApplicationDialog
      :visible="isUpgradeDialogOpen"
      :title="t('app.nodes.upgradeDialog.title')"
      width="600px"
      :close-disabled="upgradeSubmitting"
      return-focus-selector="[data-ui='node-upgrade-selected']"
      data-ui="node-upgrade-dialog"
      @close="isUpgradeDialogOpen = false"
    >
      <div class="dialog-detail-content flex-column gap-layout">
        <VeyAlert
          :title="t('app.nodes.upgradeDialog.selectedCount', { count: selectedNodeIds.length })"
          type="info"
          show-icon
        />

        <div
          style="
            max-height: 100px;
            overflow-y: auto;
            display: flex;
            flex-wrap: wrap;
            gap: 6px;
            padding: 4px;
            border: 1px dashed var(--vdl-border-default);
            border-radius: 4px;
          "
        >
          <VeyTag v-for="id in selectedNodeIds" :key="id" type="default">
            {{ getNodeNameById(id) }}
          </VeyTag>
        </div>

        <VeyAlert
          v-if="releases.length === 0"
          :title="t('app.nodes.upgradeDialog.noReleases')"
          type="info"
          data-ui="node-sync-package-missing"
        />
        <div class="form-group" style="margin-top: 10px">
          <label style="display: block; margin-bottom: 6px; font-weight: 600">
            {{ t('app.nodes.upgradeDialog.targetVersion') }}
          </label>
          <VeySelect
            v-model="upgradeForm.targetVersion"
            :options="releaseOptions"
            :placeholder="t('app.nodes.upgradeDialog.versionPlaceholder')"
            style="width: 100%"
          />
        </div>
      </div>

      <template #footer>
        <VeyButton :disabled="upgradeSubmitting" @click="isUpgradeDialogOpen = false">
          {{ t('app.nodes.upgradeDialog.cancel') }}
        </VeyButton>
        <VeyButton
          type="primary"
          :loading="upgradeSubmitting"
          :disabled="!upgradeForm.targetVersion || selectedNodeIds.length === 0"
          @click="submitUpgradePlan"
        >
          {{ t('app.nodes.upgradeDialog.submit') }}
        </VeyButton>
      </template>
    </ApplicationDialog>

    <ApplicationConfirmationDialog
      :visible="confirmationState.visible"
      :title="confirmationState.title"
      :message="confirmationState.message"
      :confirm-text="confirmationState.confirmText"
      :cancel-text="confirmationState.cancelText"
      :type="confirmationState.type"
      dialog-ui="node-confirmation-dialog"
      @confirm="handleConfirmationResponse(true)"
      @cancel="handleConfirmationResponse(false)"
    />
  </div>
</template>

<style scoped src="./node-manager/nodeBrowser.css"></style>
<style scoped>
.node-manager {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3);
  background: var(--vdl-bg-canvas);
  box-sizing: border-box;
}

.node-detail {
  container-type: inline-size;
}

.node-overview {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-4);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-lg);
  background: var(--vdl-bg-card);
  overflow-wrap: anywhere;
}

html[data-theme='light'] .node-overview {
  background: color-mix(in srgb, var(--vdl-bg-muted) 38%, transparent);
}

.node-overview-line {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--vdl-space-2);
}

.node-overview-address {
  font-family: var(--vdl-font-mono);
}

.node-overview-resource {
  color: var(--vdl-text-secondary);
  font-size: var(--vdl-font-body-sm);
}

.node-overview p {
  margin: 0;
}

.node-detail-section {
  border-top: 1px solid var(--vdl-border-subtle);
}

.node-detail-section summary {
  padding: var(--vdl-space-3) 0;
  cursor: pointer;
  font-weight: 500;
}

.node-detail-section summary:focus-visible {
  outline: 2px solid var(--vdl-border-brand);
  outline-offset: -2px;
}

.node-detail-section-body {
  display: flex;
  flex-direction: column;
  gap: var(--vdl-space-3);
  padding-bottom: var(--vdl-space-3);
}

.node-detail :deep(.vl-descriptions-content) {
  overflow-wrap: anywhere;
  word-break: normal;
  white-space: normal;
}

@container (max-width: 480px) {
  .node-detail-section-body :deep(.vl-descriptions-item) {
    flex-direction: column;
  }

  .node-detail-section-body :deep(.vl-descriptions-label) {
    width: auto;
    padding: var(--vdl-space-2) 0 var(--vdl-space-1);
    background: transparent;
  }

  .node-detail-section-body :deep(.vl-descriptions-content) {
    padding: 0 0 var(--vdl-space-2);
  }
}

.tag-list {
  display: flex;
  flex-wrap: wrap;
  gap: var(--vdl-space-1);
}

.form-hint {
  margin-top: var(--vdl-space-1);
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-muted);
}

.detail-body {
  position: relative;
  min-height: 100px;
}

.drawer-meta {
  margin-bottom: var(--vdl-space-3);
}

.drawer-list {
  display: grid;
  gap: var(--vdl-space-2);
}

.drawer-list-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--vdl-space-2);
}

.check-item-detail {
  font-size: var(--vdl-font-body-sm);
  line-height: 1.5;
}

.empty-state {
  padding: var(--vdl-space-8);
  text-align: center;
  color: var(--vdl-text-muted);
}

.node-edit-form {
  display: grid;
  gap: var(--vdl-space-3);
}
.form-section {
  background-color: var(--vdl-bg-card);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-md);
  padding: var(--vdl-space-4);
}

.form-section[inert] {
  opacity: 0.6;
}
.form-section-title {
  font-size: var(--vdl-font-body);
  font-weight: 700;
  color: var(--vdl-text-primary);
  margin-bottom: var(--vdl-space-3);
  padding-left: var(--vdl-space-2);
  border-left: 3px solid var(--vdl-primary);
  line-height: 1.2;
}

.form-grid-2col {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--vdl-space-3) var(--vdl-space-4);
}

.grid-col-2 {
  grid-column: span 2;
}
</style>
