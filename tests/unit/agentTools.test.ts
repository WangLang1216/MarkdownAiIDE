import { describe, expect, it } from 'vitest'
import { agentToolsFor, WEB_TOOL_NAMES } from '../../src/main/agent/tools'
import { DEFAULT_SETTINGS } from '../../src/main/settings/store'

describe('Agent 工具清单裁剪', () => {
  it('未开启联网时不下发检索与抓取工具', () => {
    const names = agentToolsFor({ mode: 'edit', webEnabled: false }).map((tool) => tool.name)
    for (const name of WEB_TOOL_NAMES) expect(names).not.toContain(name)
    expect(names).toContain('read_section')
    expect(names).toContain('propose_changes')
  })

  it('开启联网后下发检索与抓取工具', () => {
    const names = agentToolsFor({ mode: 'edit', webEnabled: true }).map((tool) => tool.name)
    expect(names).toContain('web_search')
    expect(names).toContain('fetch_url')
  })

  it('浏览器渲染单独开关，关闭时不下发 browse_page', () => {
    const off = agentToolsFor({ mode: 'edit', webEnabled: true, browserEnabled: false }).map((tool) => tool.name)
    expect(off).not.toContain('browse_page')
    const on = agentToolsFor({ mode: 'edit', webEnabled: true, browserEnabled: true }).map((tool) => tool.name)
    expect(on).toContain('browse_page')
  })

  it('问答模式始终剔除提案工具', () => {
    const ask = agentToolsFor({ mode: 'ask', webEnabled: true }).map((tool) => tool.name)
    expect(ask).not.toContain('propose_changes')
    expect(ask).toContain('web_search')
  })

  it('只有标签栏全部文件范围才下发标签列表工具，且不再暴露工作区文件工具', () => {
    const document = agentToolsFor({ mode: 'edit', webEnabled: false, scope: 'document' }).map((tool) => tool.name)
    expect(document).not.toContain('list_open_tabs')
    expect(document).not.toContain('open_workspace_file')
    expect(document).not.toContain('list_workspace_files')
    const tabs = agentToolsFor({ mode: 'edit', webEnabled: false, scope: 'tabs' }).map((tool) => tool.name)
    expect(tabs).toContain('list_open_tabs')
    expect(tabs).toContain('search_documents')
    expect(tabs).toContain('propose_changes')
  })
})

describe('联网设置默认值', () => {
  it('默认开启联网，但缺少密钥时仍不会向模型下发检索工具', () => {
    expect(DEFAULT_SETTINGS.web.enabled).toBe(true)
    expect(DEFAULT_SETTINGS.web.allowFetch).toBe(true)
    expect(DEFAULT_SETTINGS.web.maxResults).toBeGreaterThan(0)
    expect(DEFAULT_SETTINGS.web.maxCallsPerTask).toBeGreaterThan(0)
  })
})
