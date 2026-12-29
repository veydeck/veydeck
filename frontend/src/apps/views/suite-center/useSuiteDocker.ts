/** 套件中心按当前节点独立探测 Docker，不借用可能绑定在其他节点的 Docker 窗口状态。 */
import { computed, onBeforeUnmount, reactive, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { DockerServiceStatus } from '@/api/interface/docker'
import { dockerApi } from '@/api/modules/docker'
import { useToastStore } from '@/stores/toast'
import { useWindowManagerStore } from '@/stores/window-manager'

/** 只为节点视图探测运行环境。切换节点后即使回到原节点也不能沿用旧响应。 */
export function useSuiteDocker(nodeId: Ref<string>, offline: Ref<boolean>, library: Ref<boolean>) {
  const { t } = useI18n()
  const toast = useToastStore()
  const windows = useWindowManagerStore()
  const status = ref<DockerServiceStatus | 'checking'>('checking')
  const checking = ref(false)
  const starting = ref(false)
  const available = computed(() => !offline.value && status.value === 'available')
  let context = 0
  let failed = false
  let timer: ReturnType<typeof setTimeout> | undefined
  let disposed = false

  /** 自动探测不清空有效快照；请求失败时阻止写入，连续故障只提示一次。 */
  async function recheck(manual = false) {
    if (disposed || offline.value || library.value || checking.value || starting.value) return
    clearTimeout(timer)
    const ticket = context
    checking.value = true
    try {
      const result = await dockerApi.forNode(nodeId.value).fetchStatus()
      if (ticket !== context) return
      const data = result.data
      if (
        !result.success ||
        !data ||
        data.dockerAvailable !== (data.dockerStatus === 'available')
      ) {
        throw new Error()
      }
      status.value = data.dockerStatus
      failed = false
    } catch {
      if (ticket !== context) return
      status.value = 'unknown'
      if (!failed || manual) toast.error(t('app.suiteCenter.checkError'))
      failed = true
    } finally {
      if (ticket === context) {
        checking.value = false
        timer = setTimeout(() => void recheck(), 30_000)
      }
    }
  }

  /** 只在用户明确操作后启动服务，保留目标节点原有的开机自启策略。 */
  async function start() {
    if (
      disposed ||
      offline.value ||
      library.value ||
      status.value !== 'notRunning' ||
      checking.value ||
      starting.value
    )
      return
    const ticket = context
    clearTimeout(timer)
    starting.value = true
    try {
      const result = await dockerApi.forNode(nodeId.value).startService()
      if (!result.success) throw new Error()
    } catch {
      if (ticket === context) toast.error(t('app.suiteCenter.dockerStartFailed'))
    } finally {
      if (ticket === context) {
        starting.value = false
        await recheck()
      }
    }
  }

  /** 安装仍由 Docker 应用确认并跟踪，不从套件中心直接执行。 */
  function openDocker() {
    if (!disposed && !offline.value && !library.value && status.value === 'notInstalled') {
      windows.openWindowWithPayload('docker-manager', { nodeId: nodeId.value })
    }
  }

  watch(
    [nodeId, offline, library],
    () => {
      context++
      clearTimeout(timer)
      status.value = 'checking'
      checking.value = starting.value = failed = false
      void recheck()
    },
    { immediate: true, flush: 'sync' },
  )

  onBeforeUnmount(() => {
    disposed = true
    context++
    clearTimeout(timer)
  })

  return reactive({ status, available, checking, starting, recheck, start, openDocker })
}

/** 目录、详情和套件数据共用同一份探测结果与恢复操作。 */
export type SuiteDocker = ReturnType<typeof useSuiteDocker>
