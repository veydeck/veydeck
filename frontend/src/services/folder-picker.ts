import type { FileUploadSelection } from './file-upload'

/** 只请求读取权限，保留浏览器原生方法所需的 Window 上下文。 */
export function getFolderPicker() {
  const browser = window as Window & {
    showDirectoryPicker?: (options: { mode: 'read' }) => Promise<FileSystemDirectoryHandle>
  }
  return browser.showDirectoryPicker?.bind(browser)
}

/** 递归收集文件并保留顶层目录，窗口关闭后停止读取。 */
export async function readUploadFolder(root: FileSystemDirectoryHandle, cancelled: () => boolean) {
  const files: FileUploadSelection['files'] = []
  /** 逐项读取，任一文件不可读时放弃整个批次，避免静默漏传。 */
  async function visit(directory: FileSystemDirectoryHandle, prefix: string) {
    for await (const handle of directory.values()) {
      if (cancelled()) return
      const relativePath = prefix + '/' + handle.name
      if (handle.kind === 'directory') {
        await visit(handle as FileSystemDirectoryHandle, relativePath)
      } else {
        files.push({ file: await (handle as FileSystemFileHandle).getFile(), relativePath })
      }
    }
  }
  await visit(root, root.name)
  return files
}
