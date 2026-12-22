/** Docker 安装任务只展示请求、返回的真实输出和服务探测结果。 */
import { nextTick, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { dockerApi } from '@/api/modules/docker'
import { useConfirmationModalStore } from '@/stores/confirmation-modal'
import { useNodeStore } from '@/stores/node'
import { useWindowManagerStore } from '@/stores/window-manager'

/** composable 入参 */
export interface UseDockerInstallOptions {
  /**
   * Docker 可用性检测回调，安装完成后用于探活。
   * 返回 true 表示 Docker 已可用。
   */
  fetchDockerAvailability: () => Promise<boolean>
}

/**
 * Docker 一键安装 composable。
 *
 * 封装从用户确认 → 脚本执行 → 健康检查的完整流程，
 * 供 DockerInstallConsole 组件消费。
 */
export function useDockerInstall(options: UseDockerInstallOptions) {
  const { fetchDockerAvailability } = options

  const { t } = useI18n()
  const modalStore = useConfirmationModalStore()
  const nodeStore = useNodeStore()
  const windowStore = useWindowManagerStore()

  // --------------- 状态 ---------------

  /** 是否正在安装中 */
  const isInstallingDocker = ref(false)
  /** 是否显示安装控制台 */
  const showInstallConsole = ref(false)
  /** 安装日志行 */
  const installLogs = ref<string[]>([])
  /** 安装结果：null=进行中, true=成功, false=失败 */
  const installSuccess = ref<boolean | null>(null)
  const elapsed = ref(0)
  const consoleElement = ref<HTMLElement>()

  // --------------- 内部工具 ---------------

  /**
   * 滚动终端控制台到底部。
   */
  const scrollToTerminalBottom = () => {
    nextTick(() => {
      const el = consoleElement.value
      if (el) {
        el.scrollTop = el.scrollHeight
      }
    })
  }

  // --------------- 核心流程 ---------------

  /** 用户确认后锁定目标节点，执行安装并验证服务是否可用。 */
  const startInstallDocker = async (): Promise<boolean> => {
    const targetNodeId = nodeStore.currentNodeId || 'local'
    const confirmed = await modalStore.showConfirmation(
      t('app.docker.install.confirmMessage'),
      t('app.docker.install.confirmTitle'),
      t('app.docker.install.confirmOk'),
      t('app.docker.install.confirmCancel'),
    )
    if (
      !confirmed ||
      isInstallingDocker.value ||
      targetNodeId !== (nodeStore.currentNodeId || 'local')
    )
      return false
    const operationId = `docker-install:${targetNodeId}:${Date.now()}`
    showInstallConsole.value = true
    isInstallingDocker.value = true
    windowStore.registerGlobalOperation({
      operationId,
      nodeId: targetNodeId,
      sourceAppId: 'docker-manager',
      title: t('app.docker.install.operationTitle'),
      cancellable: false,
      reason: t('app.docker.install.operationBusy'),
    })
    installSuccess.value = null
    installLogs.value = [
      t('app.docker.install.console.initChannel'),
      t('app.docker.install.console.delivering'),
    ]
    scrollToTerminalBottom()

    elapsed.value = 0
    const started = Date.now()
    const timer = window.setInterval(() => {
      elapsed.value = Math.floor((Date.now() - started) / 1000)
    }, 1000)
    let success = false

    try {
      const res = await dockerApi.forNode(targetNodeId).installDocker(600)

      if (!res.success) {
        throw new Error(res.message || t('app.docker.install.console.missingResult'))
      }
      if (!res.data) {
        throw new Error(t('app.docker.install.console.missingResult'))
      }
      const payload = res.data

      installLogs.value.push(t('app.docker.install.console.realOutput'))

      if (payload.stdout) {
        payload.stdout.split('\n').forEach((l) => {
          if (l.trim()) installLogs.value.push(`[STDOUT] ${l}`)
        })
      }
      if (payload.stderr) {
        payload.stderr.split('\n').forEach((l) => {
          if (l.trim()) installLogs.value.push(`[STDERR] ${l}`)
        })
      }
      scrollToTerminalBottom()

      if (payload.exitCode === 0 && !payload.timedOut) {
        installLogs.value.push(t('app.docker.install.console.socketWait'))
        scrollToTerminalBottom()

        // A. 静默缓冲等待 3.5 秒
        await new Promise((resolve) => setTimeout(resolve, 3500))

        // B. 启动最大 5 轮，每次间隔 1.5 秒的渐进式可用性探活
        let checkSuccess = false
        for (let attempt = 1; attempt <= 5; attempt++) {
          installLogs.value.push(t('app.docker.install.console.healthCheck', { attempt }))
          scrollToTerminalBottom()
          const available = await fetchDockerAvailability()
          if (available) {
            checkSuccess = true
            installLogs.value.push(t('app.docker.install.console.healthSuccess'))
            scrollToTerminalBottom()
            break
          }
          await new Promise((resolve) => setTimeout(resolve, 1500))
        }

        if (checkSuccess) {
          installSuccess.value = true
          success = true
          installLogs.value.push(t('app.docker.install.console.execDone'))
          scrollToTerminalBottom()
        } else {
          installSuccess.value = false
          installLogs.value.push(t('app.docker.install.console.healthFailed'))
          scrollToTerminalBottom()
        }
      } else {
        installSuccess.value = false
        if (payload.timedOut) {
          installLogs.value.push(t('app.docker.install.console.timeout'))
        }
        installLogs.value.push(
          t('app.docker.install.console.exitCode', { code: String(payload.exitCode) }),
        )
        scrollToTerminalBottom()
      }
    } catch (err) {
      installSuccess.value = false
      const errMsg =
        err instanceof Error ? err.message : t('app.docker.install.console.networkError')
      installLogs.value.push(t('app.docker.install.console.commError', { error: errMsg }))
      scrollToTerminalBottom()
    } finally {
      window.clearInterval(timer)
      isInstallingDocker.value = false
      windowStore.finishGlobalOperation(operationId)
    }

    return success
  }

  return {
    elapsed,
    consoleElement,
    /** 是否正在安装 */
    isInstallingDocker,
    /** 是否显示控制台 */
    showInstallConsole,
    /** 安装日志行 */
    installLogs,
    /** 安装结果 */
    installSuccess,
    /** 启动安装 */
    startInstallDocker,
  }
}
