import { beforeEach, describe, expect, it, vi } from 'vitest'

const http = vi.hoisted(() => ({
  get: vi.fn(),
  post: vi.fn(),
}))

vi.mock('@/api', () => ({ default: http }))

import { dockerApi } from '../docker'

describe('Compose 存储请求', () => {
  it('将目录和文件名作为顶层 GET 查询参数传给 HTTP 封装', async () => {
    const composeDir = '/srv/project files'
    const fileName = 'docker-compose.yaml'
    const client = dockerApi.forNode('node-1')

    await client.inspectComposeStorage(composeDir)
    await client.importComposeStorageFile(composeDir, fileName)

    expect(http.get).toHaveBeenCalledWith('/node/node-1/agent/docker/compose/storage/inspect', {
      composeDir,
    })
    expect(http.get).toHaveBeenCalledWith('/node/node-1/agent/docker/compose/storage/import', {
      composeDir,
      fileName,
    })
  })
})

describe('Docker 批量容器操作请求', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('本地节点和外部节点均使用长请求超时', async () => {
    const payload = { ids: ['container-1'], action: 'stop' as const }

    await dockerApi.batchContainerAction(payload)
    await dockerApi.forNode('node-1').batchContainerAction(payload)

    expect(http.post).toHaveBeenNthCalledWith(1, '/agent/docker/containers/actions', payload, {
      timeout: 610_000,
    })
    expect(http.post).toHaveBeenNthCalledWith(
      2,
      '/node/node-1/agent/docker/containers/actions',
      payload,
      { timeout: 610_000 },
    )
  })

  it('安装请求为 Agent 返回执行结果预留时间', async () => {
    await dockerApi.installDocker(600)
    await dockerApi.forNode('node-1').installDocker(600)
    expect(http.post).toHaveBeenNthCalledWith(
      1,
      '/agent/docker/install',
      { mirror: 'official', timeoutSecs: 600 },
      { timeout: 610_000 },
    )
    expect(http.post).toHaveBeenNthCalledWith(
      2,
      '/node/node-1/agent/docker/install',
      { mirror: 'official', timeoutSecs: 600 },
      { timeout: 610_000 },
    )
  })
})
