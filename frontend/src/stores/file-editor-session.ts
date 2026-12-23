/** 在文件窗口与编辑器之间共享已打开的路径，正文不进全局状态或持久化存储。 */
import { defineStore } from 'pinia'
import { onScopeDispose } from 'vue'
import type { FileDocument } from '@/api/generated'

export const useFileEditorSession = defineStore('file-editor-session', () => {
  const editors = new Map<string, (path: string) => boolean>()

  /** 仅在编辑器存活期间查询标签，避免关闭或切换账号后命中旧路径。 */
  function register(nodeId: string, hasTab: (path: string) => boolean) {
    editors.set(nodeId, hasTab)
    onScopeDispose(() => {
      if (editors.get(nodeId) === hasTab) editors.delete(nodeId)
    })
  }

  /** 以节点和逻辑路径定位标签，避免重新加载有本地修改的文件。 */
  function isOpen(nodeId: string, path: string) {
    return editors.get(nodeId)?.(path) ?? false
  }

  return { register, isOpen }
})

/** 仅桌面内部可交接已校验的文档，窗口载荷消费一次后即释放正文。 */
export function createDocumentHandoff(document: FileDocument) {
  let pending: FileDocument | undefined = document
  return () => {
    const result = pending
    pending = undefined
    return result
  }
}
