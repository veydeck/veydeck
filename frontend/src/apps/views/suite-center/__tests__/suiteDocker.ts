/** 构造与节点引擎探测结果一致的套件中心视图，恢复操作由测试独立断言。 */
import { vi } from 'vitest'
import type { SuiteDocker } from '../useSuiteDocker'

/** 默认模拟可用的运行环境，调用方可显式传入故障状态。 */
export function suiteDocker(status: SuiteDocker['status'] = 'available'): SuiteDocker {
  return {
    status,
    available: status === 'available',
    checking: status === 'checking',
    starting: false,
    recheck: vi.fn().mockResolvedValue(undefined),
    start: vi.fn().mockResolvedValue(undefined),
    openDocker: vi.fn(),
  }
}
