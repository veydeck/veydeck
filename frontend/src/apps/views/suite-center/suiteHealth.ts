/** 将实例的生命周期状态和目标节点上一次容器快照合并用于展示。 */
import type { SuiteHealth, SuiteInstanceSummary } from '@/api/interface/suites'

/** 服务缺失优先于单个容器的健康状态，未配置探针时只报告运行状态。 */
export function suiteRuntimeStatus(instance: SuiteInstanceSummary, snapshot?: SuiteHealth) {
  if (
    !snapshot ||
    snapshot.instanceId !== instance.instanceId ||
    snapshot.project !== instance.composeProjectName
  )
    return 'unobserved'
  const { containers, expected } = snapshot
  const stopped = containers.every((c) => ['created', 'exited', 'dead'].includes(c.state))
  if (instance.status !== 'enabled') return stopped ? 'stopped' : 'abnormal'
  if (
    !containers.length ||
    expected.some((service) => !containers.some((c) => c.service === service))
  )
    return 'abnormal'
  if (
    containers.some((c) => !['running', 'restarting'].includes(c.state) || c.health === 'unhealthy')
  )
    return 'abnormal'
  if (containers.some((c) => c.state === 'restarting' || c.health === 'starting')) return 'starting'
  return containers.every((c) => c.health === 'healthy') ? 'healthy' : 'active'
}
