/** 监控只连接当前 Master，节点路由和管理凭据由服务端处理。 */
export function openMonitorStream(nodeId: string) {
  const url = new URL(
    `/api/v1/node/${encodeURIComponent(nodeId)}/system-monitoring/ws`,
    location.origin,
  )
  url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:'
  return new WebSocket(url)
}
