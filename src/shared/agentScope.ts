import type { AgentApprovalMode, AgentTaskScope, StartTaskInput } from './types'

/**
 * 解析任务作用范围：自动模式在有多份文稿打开、且审批模式不是「请求批准」时，
 * 使用「标签栏中的全部文件」；否则只使用当前文稿。
 */
export function resolveAgentScope(
  scope: StartTaskInput['scope'],
  approvalMode: AgentApprovalMode,
  openTabCount: number
): AgentTaskScope {
  if (scope !== 'auto') return scope
  return approvalMode !== 'ask' && openTabCount > 1 ? 'tabs' : 'document'
}
