<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { NodeSummary } from '@/stores/node'
import type { NodePrecheckResponse } from '@/api/modules/nodes'
import {
  VeyAlert,
  VeyButton,
  VeyDescriptions,
  VeyFormItem,
  VeyInput,
  VeySelect,
  VeyTag,
} from '@/components/ui'

export type NodeProvisionPhase = 'create' | 'precheck' | 'deploy'

export interface NodeCreateFormModel {
  name: string
  groupId: string
  groupCustom: string
  description: string
  addr: string
  port: string
  user: string
  authMode: string
  pwd: string
  privateKey: string
  privateKeyPassphrase: string
  tags: string
  installDir: string
  veydeckUrl: string
}

interface Props {
  phase: NodeProvisionPhase
  form: NodeCreateFormModel
  precheckResult: NodePrecheckResponse | null
  precheckSubmitting: boolean
  redeploying: boolean
  deployLaunching: boolean
  deployRunning: boolean
  deployFinished: boolean
  deployedNode?: NodeSummary
  deployTargetName: string
  deployProgressPercent: number
  deployLogs: string[]
  deployError: string
}

const props = defineProps<Props>()

const emit = defineEmits<{
  back: []
  precheck: []
  edit: []
  deploy: []
  result: [action: 'detail' | 'switch' | 'another']
  background: []
}>()

const { t } = useI18n()
const step = computed(() =>
  props.phase === 'create'
    ? 0
    : props.phase === 'precheck'
      ? 1
      : props.deployFinished && !props.deployError
        ? 3
        : 2,
)
const stages = computed(() => [
  t('app.nodes.browser.connect'),
  t('app.nodes.browser.precheck'),
  t('app.nodes.browser.deploy'),
  t('app.nodes.browser.finish'),
])
const targetLabel = computed(() =>
  [
    ...new Set(
      [
        props.deployedNode?.name || props.deployTargetName,
        props.deployedNode?.address || (props.redeploying ? '' : props.form.addr),
      ].filter(Boolean),
    ),
  ].join(' · '),
)
const form = computed(() => props.form)
const validationId = useId()
const attempted = ref(false)
/** 只校验当前认证方式可见的字段，输入修正后立即解除错误。 */
const errors = computed(() => {
  const result: Partial<Record<keyof NodeCreateFormModel, string>> = {}
  if (!attempted.value) return result
  const data = form.value
  if (!data.addr.trim()) result.addr = t('app.nodes.create.addrRequired')
  if (!data.user.trim()) result.user = t('app.nodes.create.userRequired')
  if (data.authMode === 'password' && !data.pwd.trim())
    result.pwd = t('app.nodes.create.passwordRequired')
  if (data.authMode === 'key' && !data.privateKey.trim())
    result.privateKey = t('app.nodes.create.privateKeyRequired')
  if (data.veydeckUrl.trim()) {
    try {
      const url = new URL(data.veydeckUrl.trim())
      if (url.protocol !== 'https:')
        result.veydeckUrl = t('app.nodes.create.veydeckUrlHttpsRequired')
      else if (url.pathname !== '/' || url.search || url.hash)
        result.veydeckUrl = t('app.nodes.create.veydeckUrlBaseRequired')
    } catch {
      result.veydeckUrl = t('app.nodes.create.veydeckUrlInvalid')
    }
  }
  return result
})

/** 仅在用户提交时聚焦首个无效输入，日常编辑不抢焦点。 */
async function requestPrecheck() {
  attempted.value = true
  if (Object.keys(errors.value).length) {
    await nextTick()
    body.value?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus()
    return
  }
  attempted.value = false
  emit('precheck')
}
const titleElement = ref<HTMLHeadingElement | null>(null)

/** 阶段切换后将键盘焦点移动到工作台标题。 */
async function focusTitle() {
  await nextTick()
  titleElement.value?.focus({ preventScroll: true })
}

onMounted(() => void focusTitle())
const body = ref<HTMLElement | null>(null)
watch(
  () => props.phase,
  async () => {
    await focusTitle()
    if (body.value) body.value.scrollTop = 0
  },
)

/** 离开工作台后将焦点恢复到列表中的对应入口。 */
onBeforeUnmount(() => {
  const selector =
    props.phase === 'deploy' ? '[data-ui="node-deploy-resume"]' : '[data-ui="node-create"]'
  void nextTick(() => document.querySelector<HTMLElement>(selector)?.focus({ preventScroll: true }))
})

type PrecheckItemStatus = 'passed' | 'warning' | 'failed' | 'skipped'

interface PrecheckItem {
  key: string
  label: string
  status: PrecheckItemStatus
  message: string
  slot: string
}

const title = computed(() => {
  if (props.phase === 'precheck') return t('app.nodes.precheck.title')
  if (props.redeploying) return t('app.nodes.actions.redeploy')
  if (props.phase === 'deploy') return t('app.nodes.deploy.drawerTitle')
  return t('app.nodes.create.title')
})

const precheckItems = computed<PrecheckItem[]>(() => {
  if (!props.precheckResult) return []
  return [
    {
      key: 'ssh',
      label: t('app.nodes.precheck.indicators.ssh'),
      status: props.precheckResult.ssh.status,
      message: props.precheckResult.ssh.message,
      slot: 'ssh',
    },
    {
      key: 'callback',
      label: t('app.nodes.precheck.indicators.callback'),
      status: props.precheckResult.callback.status,
      message: props.precheckResult.callback.message,
      slot: 'callback',
    },
    {
      key: 'agentStatus',
      label: t('app.nodes.precheck.indicators.agentStatus'),
      status: props.precheckResult.agentStatus.blocking ? 'failed' : 'passed',
      message: props.precheckResult.agentStatus.message,
      slot: 'agentStatus',
    },
    {
      key: 'os',
      label: t('app.nodes.precheck.indicators.os'),
      status: props.precheckResult.os.status,
      message: props.precheckResult.os.message,
      slot: 'os',
    },
    {
      key: 'permission',
      label: t('app.nodes.precheck.indicators.permission'),
      status: props.precheckResult.permission.status,
      message: props.precheckResult.permission.message,
      slot: 'permission',
    },
    {
      key: 'service',
      label: t('app.nodes.precheck.indicators.service'),
      status: props.precheckResult.service.status,
      message: props.precheckResult.service.message,
      slot: 'service',
    },
    {
      key: 'systemd',
      label: t('app.nodes.precheck.indicators.systemd'),
      status: props.precheckResult.systemd.status,
      message: props.precheckResult.systemd.message,
      slot: 'systemd',
    },
    {
      key: 'directory',
      label: t('app.nodes.precheck.indicators.directory'),
      status: props.precheckResult.directory.status,
      message: props.precheckResult.directory.message,
      slot: 'directory',
    },
    {
      key: 'docker',
      label: t('app.nodes.precheck.indicators.docker'),
      status: props.precheckResult.docker.status,
      message: props.precheckResult.docker.message,
      slot: 'docker',
    },
  ]
})

/** 只把服务端明确给出的处置方式转换为提示，避免根据错误文本猜测。 */
const agentAdvice = computed(() => {
  const agent = props.precheckResult?.agentStatus
  if (!agent?.blocking) return ''
  switch (agent.requiredAction) {
    case 'view_existing_node':
      return t('app.nodes.browser.existing')
    case 'repair':
      return t('app.nodes.browser.repair')
    case 'uninstall':
      return t('app.nodes.browser.residual')
    case 'abort':
      return t('app.nodes.browser.conflict')
    default:
      return ''
  }
})
const precheckPrimaryFailureMessage = computed(() => {
  if (props.precheckResult?.passed) return ''
  const serviceMessage = props.precheckResult?.service?.message || ''
  if (props.precheckResult?.service.status === 'failed' && serviceMessage) return serviceMessage
  return (
    precheckItems.value.find((item) => item.status === 'failed')?.message ||
    t('app.nodes.precheck.failed')
  )
})

const deployStatusType = computed(() => {
  if (props.deployError) return 'danger'
  if (props.deployFinished) return 'success'
  return 'warning'
})

const deployStatusText = computed(() => {
  if (props.deployError)
    return props.redeploying
      ? t('app.nodes.deploy.redeployFailed')
      : t('app.nodes.deploy.statusFailed')
  if (props.deployFinished)
    return props.redeploying
      ? t('app.nodes.deploy.redeployComplete')
      : t('app.nodes.deploy.statusSuccess')
  const progress = props.deployProgressPercent > 0 ? ` (${props.deployProgressPercent}%)` : ''
  const running = props.redeploying
    ? t('app.nodes.deploy.redeployRunning')
    : t('app.nodes.deploy.statusRunning')
  return running + progress
})

function precheckStatusTagType(status: PrecheckItemStatus) {
  if (status === 'passed') return 'success'
  if (status === 'warning') return 'warning'
  if (status === 'skipped') return 'info'
  return 'danger'
}

function precheckStatusText(status: PrecheckItemStatus) {
  return t(`app.nodes.precheck.status.${status}Short`)
}
</script>

<template>
  <section class="node-provision-workspace" :data-ui="`node-${phase}-view`" :data-phase="phase">
    <header class="workspace-header" data-slot="header">
      <VeyButton
        type="secondary"
        :disabled="precheckSubmitting || deployLaunching"
        :data-ui="
          phase === 'deploy' && deployFinished ? 'node-deploy-finish' : 'node-provision-back'
        "
        @click="emit('back')"
      >
        {{ t('common.back') }}
      </VeyButton>
      <h2 ref="titleElement" tabindex="-1">{{ title }}</h2>
      <ol v-if="!redeploying" class="steps" data-ui="node-deploy-steps">
        <li
          v-for="(stage, index) in stages"
          :key="stage"
          :aria-current="index === step ? 'step' : undefined"
          :class="{ passed: index < step }"
        >
          <span>{{ index < step ? '✓' : index + 1 }}</span
          >{{ stage }}
        </li>
      </ol>
    </header>

    <div ref="body" class="workspace-body" data-slot="body">
      <form
        v-if="phase === 'create'"
        class="node-create-form"
        :inert="precheckSubmitting"
        @submit.prevent="requestPrecheck"
      >
        <section class="form-section">
          <h3>{{ t('app.nodes.sections.basic') }}</h3>
          <div class="form-grid-2col">
            <VeyFormItem :label="t('app.nodes.create.name')">
              <VeyInput v-model="form.name" data-ui="node-create-name" />
            </VeyFormItem>
            <VeyFormItem
              :for="validationId + '-addr-input'"
              :error="errors.addr"
              :error-id="validationId + '-addr'"
              :label="t('app.nodes.create.addr')"
            >
              <VeyInput
                :id="validationId + '-addr-input'"
                :invalid="!!errors.addr"
                :aria-describedby="errors.addr ? validationId + '-addr' : undefined"
                v-model="form.addr"
                data-ui="node-create-address"
              />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.port')">
              <VeyInput v-model="form.port" />
            </VeyFormItem>
            <VeyFormItem
              :for="validationId + '-user-input'"
              :error="errors.user"
              :error-id="validationId + '-user'"
              :label="t('app.nodes.create.user')"
            >
              <VeyInput
                :id="validationId + '-user-input'"
                :invalid="!!errors.user"
                :aria-describedby="errors.user ? validationId + '-user' : undefined"
                v-model="form.user"
                autocomplete="username"
              />
            </VeyFormItem>
          </div>
        </section>

        <section class="form-section">
          <h3>{{ t('app.nodes.sections.auth') }}</h3>
          <div class="form-grid-2col">
            <VeyFormItem :label="t('app.nodes.create.authMode')">
              <VeySelect
                v-model="form.authMode"
                :options="[
                  { label: t('app.nodes.create.authPassword'), value: 'password' },
                  { label: t('app.nodes.create.authKey'), value: 'key' },
                ]"
              />
            </VeyFormItem>
            <VeyFormItem
              :for="validationId + '-pwd-input'"
              :error="errors.pwd"
              :error-id="validationId + '-pwd'"
              v-if="form.authMode === 'password'"
              :label="t('app.nodes.create.password')"
            >
              <input type="text" autocomplete="username" hidden />
              <VeyInput
                :id="validationId + '-pwd-input'"
                :invalid="!!errors.pwd"
                :aria-describedby="errors.pwd ? validationId + '-pwd' : undefined"
                v-model="form.pwd"
                type="password"
                show-password
                autocomplete="new-password"
              />
            </VeyFormItem>
            <VeyFormItem v-else :label="t('app.nodes.create.privateKeyPassphrase')">
              <input type="text" autocomplete="username" hidden />
              <VeyInput
                v-model="form.privateKeyPassphrase"
                type="password"
                show-password
                autocomplete="new-password"
              />
            </VeyFormItem>
            <VeyFormItem
              :for="validationId + '-privateKey-input'"
              :error="errors.privateKey"
              :error-id="validationId + '-privateKey'"
              v-if="form.authMode === 'key'"
              :label="t('app.nodes.create.privateKey')"
              class="grid-col-2"
            >
              <VeyInput
                :id="validationId + '-privateKey-input'"
                :invalid="!!errors.privateKey"
                :aria-describedby="errors.privateKey ? validationId + '-privateKey' : undefined"
                v-model="form.privateKey"
                :placeholder="t('app.nodes.create.privateKeyPlaceholder')"
              />
              <div class="form-hint">{{ t('app.nodes.create.privateKeyHint') }}</div>
            </VeyFormItem>
          </div>
        </section>

        <details class="form-section">
          <summary>{{ t('app.nodes.sections.group') }}</summary>
          <div class="form-grid-2col">
            <VeyFormItem :label="t('app.nodes.create.groupId')">
              <VeySelect
                v-model="form.groupId"
                :options="[
                  { label: t('app.nodes.create.groupDefault'), value: 'default' },
                  { label: t('app.nodes.create.groupCustom'), value: 'custom' },
                ]"
              />
            </VeyFormItem>
            <VeyFormItem
              v-if="form.groupId === 'custom'"
              :label="t('app.nodes.create.groupCustomInput')"
            >
              <VeyInput v-model="form.groupCustom" />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.tags')">
              <VeyInput v-model="form.tags" />
            </VeyFormItem>
            <VeyFormItem :label="t('app.nodes.create.description')" class="grid-col-2">
              <VeyInput v-model="form.description" />
            </VeyFormItem>
          </div>
        </details>

        <section class="form-section">
          <h3>{{ t('app.nodes.sections.install') }}</h3>
          <div class="form-grid-2col">
            <VeyFormItem :label="t('app.nodes.create.installDir')">
              <VeyInput
                v-model="form.installDir"
                :placeholder="t('app.nodes.create.installDirPlaceholder')"
              />
            </VeyFormItem>
            <VeyFormItem
              :for="validationId + '-veydeckUrl-input'"
              :error="errors.veydeckUrl"
              :error-id="validationId + '-veydeckUrl'"
              :label="t('app.nodes.create.veydeckUrl')"
              class="grid-col-2"
            >
              <VeyInput
                :id="validationId + '-veydeckUrl-input'"
                :invalid="!!errors.veydeckUrl"
                :aria-describedby="errors.veydeckUrl ? validationId + '-veydeckUrl' : undefined"
                v-model="form.veydeckUrl"
                :placeholder="t('app.nodes.create.veydeckUrlPlaceholder')"
              />
              <div class="form-hint">{{ t('app.nodes.create.veydeckUrlHint') }}</div>
            </VeyFormItem>
          </div>
        </section>
      </form>

      <div v-else-if="phase === 'precheck'" class="precheck-content">
        <div class="section-heading">
          <span>{{ form.user }}@{{ form.addr }} · SSH {{ form.port }}</span>
          <VeyTag :type="precheckResult?.passed ? 'success' : 'danger'">
            {{
              precheckResult?.passed
                ? t('app.nodes.precheck.statusPassed')
                : t('app.nodes.precheck.statusFailed')
            }}
          </VeyTag>
        </div>
        <VeyAlert
          v-if="!precheckResult?.passed"
          :title="t('app.nodes.precheck.conflictTitle')"
          :description="precheckPrimaryFailureMessage"
          type="error"
          show-icon
        />
        <VeyDescriptions :items="precheckItems" border>
          <template v-for="detail in precheckItems" :key="detail.key" #[detail.slot]>
            <div class="precheck-item-row" :data-status="detail.status">
              <VeyTag :type="precheckStatusTagType(detail.status)">
                {{ precheckStatusText(detail.status) }}
              </VeyTag>
              <span
                >{{ detail.message || '-'
                }}<strong
                  v-if="detail.key === 'agentStatus' && agentAdvice"
                  class="advice"
                  data-ui="node-precheck-advice"
                  >{{ agentAdvice }}</strong
                ></span
              >
            </div>
          </template>
        </VeyDescriptions>
      </div>

      <div v-else class="deploy-content">
        <progress
          v-if="deployLaunching || deployRunning"
          :aria-label="title"
          :value="deployProgressPercent || undefined"
          max="100"
        />

        <VeyDescriptions
          :items="[
            { label: t('app.nodes.deploy.target'), slot: 'target' },
            { label: t('app.nodes.deploy.statusLabel'), slot: 'status' },
          ]"
          border
        >
          <template #target>{{ targetLabel }}</template>
          <template #status>
            <VeyTag :type="deployStatusType">{{ deployStatusText }}</VeyTag>
          </template>
        </VeyDescriptions>
        <VeyAlert
          v-if="deployError"
          data-ui="node-deploy-error"
          :title="deployError"
          type="error"
          show-icon
        />
        <div
          v-if="deployLogs.length || !deployFinished"
          class="logs-container"
          data-ui="node-deploy-logs"
        >
          <div v-if="!deployFinished && deployLogs.length === 0" class="deploy-empty">
            {{ deployError ? t('app.nodes.deploy.noLogs') : t('app.nodes.deploy.deploying') }}
          </div>
          <div v-for="(line, index) in deployLogs" :key="index" class="deploy-line">
            {{ line }}
          </div>
        </div>
      </div>
    </div>

    <footer
      v-if="
        phase !== 'deploy' ||
        (deployRunning && !deployLaunching) ||
        (deployFinished && !deployError)
      "
      class="workspace-footer"
      data-slot="footer"
    >
      <template v-if="phase === 'create'">
        <VeyButton
          type="primary"
          :loading="precheckSubmitting"
          data-ui="node-run-precheck"
          @click="requestPrecheck"
        >
          {{ t('app.nodes.create.submit') }}
        </VeyButton>
      </template>
      <template v-else-if="phase === 'precheck'">
        <VeyButton data-ui="node-precheck-edit" @click="emit('edit')">
          {{ t('app.nodes.precheck.backToEdit') }}
        </VeyButton>
        <VeyButton
          v-if="precheckResult?.passed"
          type="primary"
          data-ui="node-start-deploy"
          @click="emit('deploy')"
        >
          {{ t('app.nodes.precheck.confirmDeploy') }}
        </VeyButton>
      </template>
      <template v-else-if="deployFinished && !deployError">
        <VeyButton
          v-if="!redeploying"
          type="secondary"
          data-ui="node-add-another"
          @click="emit('result', 'another')"
          >{{ t('app.nodes.browser.another') }}</VeyButton
        >
        <VeyButton
          v-if="deployedNode"
          type="secondary"
          data-ui="node-view-created"
          @click="emit('result', 'detail')"
          >{{ t('app.nodes.browser.detail') }}</VeyButton
        >
        <VeyButton
          v-if="!redeploying && deployedNode?.status === 'online'"
          type="primary"
          data-ui="node-switch-created"
          @click="emit('result', 'switch')"
          >{{ t('app.nodes.switchToNode') }}</VeyButton
        >
      </template>
      <template v-else>
        <VeyButton
          v-if="deployRunning && !deployLaunching"
          type="secondary"
          data-ui="node-deploy-background"
          @click="emit('background')"
        >
          {{ t('app.nodes.deploy.runInBackground') }}
        </VeyButton>
      </template>
    </footer>
  </section>
</template>

<style scoped>
.node-provision-workspace {
  display: flex;
  min-height: 0;
  flex: 1;
  flex-direction: column;
  overflow: hidden;
  container-type: inline-size;
  gap: var(--vdl-space-3);
  color: var(--vdl-text-primary);
}

.workspace-header,
.workspace-footer {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  gap: var(--vdl-space-3);
  padding: var(--vdl-space-3) var(--vdl-space-4);
}

.workspace-header {
  background: var(--vdl-bg-panel);
  border: 1px solid var(--vdl-border-default);
  border-radius: var(--vdl-radius-lg);
  flex-wrap: wrap;
}

.workspace-header h2,
.form-section h3 {
  margin: 0;
  color: var(--vdl-text-primary);
}

.workspace-header h2 {
  font-size: var(--vdl-font-subtitle);
}

.workspace-body {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 0 var(--vdl-space-1);
}

.workspace-footer {
  justify-content: flex-end;
  border-top: 1px solid var(--vdl-border-subtle);
}

.node-create-form {
  display: grid;
  max-width: 960px;
  margin: 0 auto;
  gap: var(--vdl-space-3);
}

.form-section,
.precheck-content,
.deploy-content {
  display: grid;
  gap: var(--vdl-space-3);
}

.form-section,
.precheck-content,
.deploy-content {
  border-radius: var(--vdl-radius-lg);
  padding: var(--vdl-space-4);
  border: 1px solid var(--vdl-border-default);
  background: var(--vdl-bg-card);
}
.form-section summary {
  cursor: pointer;
  font-weight: 600;
}
details[open] summary {
  margin-bottom: var(--vdl-space-3);
}
.form-section h3 {
  border-left: 3px solid var(--vdl-primary);
  padding-left: var(--vdl-space-2);
  font-size: var(--vdl-font-body);
}

.form-grid-2col {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--vdl-space-3) var(--vdl-space-5);
}

.grid-col-2 {
  grid-column: span 2;
}

.form-hint,
.deploy-empty {
  color: var(--vdl-text-muted);
  font-size: var(--vdl-font-caption);
}

.form-hint {
  margin-top: var(--vdl-space-1);
}

.section-heading,
.precheck-item-row {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
}

.section-heading {
  overflow-wrap: anywhere;
  justify-content: space-between;
  color: var(--vdl-text-primary);
  font-weight: 600;
}

.precheck-item-row span:last-child {
  min-width: 0;
  overflow-wrap: anywhere;
}

.logs-container {
  min-height: 240px;
  max-height: 24rem;
  overflow: auto;
  padding: var(--vdl-space-3);
  border: 1px solid var(--vdl-border-subtle);
  border-radius: var(--vdl-radius-md);
  background: var(--vdl-bg-muted);
  color: var(--vdl-text-secondary);
  font-family: var(--vdl-font-mono), var(--vdl-font-family);
  font-size: var(--vdl-font-caption);
  line-height: 1.6;
}

.deploy-line {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.steps,
.steps li,
.steps span {
  display: flex;
  align-items: center;
  gap: var(--vdl-space-2);
}
.steps {
  margin: 0 0 0 auto;
  padding: 0;
  list-style: none;
  font-size: var(--vdl-font-caption);
  color: var(--vdl-text-secondary);
  flex-wrap: wrap;
}
.steps li + li:before {
  content: '';
  width: 1.5rem;
  height: 1px;
  background: var(--vdl-border-default);
}
.steps span {
  justify-content: center;
  width: 1.5rem;
  height: 1.5rem;
  background: var(--vdl-bg-muted);
  border-radius: 50%;
}
.steps [aria-current] {
  color: var(--vdl-primary);
  font-weight: 600;
}
.steps [aria-current] span {
  background: var(--vdl-bg-active);
}
.steps .passed span {
  color: var(--vdl-success);
}
.advice {
  display: block;
  font-weight: 500;
  margin-top: var(--vdl-space-1);
  color: var(--vdl-text-primary);
}
.precheck-item-row[data-status='failed'] {
  color: var(--vdl-danger);
}
.deploy-content progress {
  width: 100%;
  accent-color: var(--vdl-primary);
}
@container (max-width: 620px) {
  .form-grid-2col {
    grid-template-columns: 1fr;
  }

  .grid-col-2 {
    grid-column: auto;
  }
}
</style>
