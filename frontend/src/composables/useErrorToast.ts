import { watch, type WatchSource } from 'vue'
import { useToastStore } from '@/stores/toast'

interface ErrorToastOptions {
  /** 轮询按资源和异常类型区分故障，变化的时间、计数等文案不触发重复提醒。 */
  incident?: () => string
  level?: 'warning' | 'error'
  title?: () => string
  /** 父组件在当前页面挂载前就已完成首次请求时，处理首个结果。 */
  immediate?: boolean
}

/**
 * 在当前组件生命周期内展示请求错误。手动重试前清空错误，轮询仅在成功后清空。
 * undefined 表示尚无新结果，null 或空串表示已恢复。卸载时 Vue 自动停止监听。
 */
export function useErrorToast(
  source: WatchSource<string | null | undefined>,
  options: ErrorToastOptions = {},
) {
  const toast = useToastStore()
  let reported: string | undefined
  watch(
    source,
    (message) => {
      if (message === undefined) return
      if (!message) {
        reported = undefined
        return
      }
      const incident = options.incident?.()
      if (incident !== undefined && reported === incident) return
      reported = incident
      const title = options.title?.()
      toast.showToast(
        options.level ?? 'error',
        message,
        undefined,
        title === message ? undefined : title,
      )
    },
    { immediate: options.immediate },
  )
}
