import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http'
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest'
import { WebService } from '../../src/main/agent/web'
import type { WebSettings } from '../../src/shared/types'

/** 记录最后一次请求，用于断言各服务商收到的参数与鉴权头。 */
interface Captured {
  path: string
  method: string
  authorization: string
  body: string
}

let server: Server
let base = ''
let captured: Captured | null = null

const TAVILY_BODY = {
  results: [
    { title: '示例文章', url: 'https://example.com/a#part', content: ' 第一段   摘要 内容 ', score: 0.9 },
    { title: '重复链接', url: 'https://example.com/a', content: '同一篇' },
    { title: '内网地址', url: 'http://127.0.0.1/secret', content: '应被过滤' },
    { title: '', url: 'https://example.com/b', content: '没有标题时退回链接', published_date: '2026-11-30' }
  ]
}

const BOCHA_BODY = {
  code: 200,
  data: {
    webPages: {
      value: [
        { name: '中文结果', url: 'https://example.cn/1', snippet: '摘要', summary: '更完整的摘要', datePublished: '2026-11-29' }
      ]
    }
  }
}

const SEARX_BODY = {
  results: [{ title: '自建结果', url: 'https://example.org/x', content: '内容', publishedDate: null }]
}

/** 元宝搜索把每条结果再序列化成字符串，这里连同一个损坏项一起返回。 */
const YUANBAO_BODY = {
  Response: {
    RequestId: 'req-1',
    Query: '大模型',
    Version: 'standard',
    Pages: [
      JSON.stringify({
        title: '元宝结果一',
        url: 'https://example.com.cn/a',
        site: '示例站点',
        date: '2026/11/28 09:00:00',
        passage: '标准摘要',
        content: '动态摘要'
      }),
      '{ 这不是合法 JSON',
      JSON.stringify({ title: '元宝结果二', url: 'https://example.com.cn/b', passage: '', content: '只有动态摘要' })
    ]
  }
}

const YUANBAO_ERROR_BODY = {
  Response: { Error: { Code: 'ResourceNotFound', Message: '用户资源未开通。' }, RequestId: 'req-2' }
}

function readBody(request: IncomingMessage): Promise<string> {
  return new Promise((resolve) => {
    let raw = ''
    request.on('data', (chunk) => {
      raw += String(chunk)
    })
    request.on('end', () => resolve(raw))
  })
}

beforeAll(async () => {
  server = createServer(async (request: IncomingMessage, response: ServerResponse) => {
    const body = await readBody(request)
    captured = {
      path: request.url ?? '',
      method: request.method ?? '',
      authorization: String(request.headers.authorization ?? ''),
      body
    }
    response.setHeader('content-type', 'application/json')
    if (request.url?.startsWith('/search') && request.method === 'POST' && !request.url.includes('bocha')) {
      response.end(JSON.stringify(TAVILY_BODY))
      return
    }
    if (request.url?.startsWith('/v1/web-search')) {
      response.end(JSON.stringify(BOCHA_BODY))
      return
    }
    if (request.url?.startsWith('/searx/search')) {
      response.end(JSON.stringify(SEARX_BODY))
      return
    }
    if (request.url?.startsWith('/SearchPro')) {
      response.end(JSON.stringify(YUANBAO_BODY))
      return
    }
    if (request.url?.startsWith('/yuanbao-denied')) {
      response.end(JSON.stringify(YUANBAO_ERROR_BODY))
      return
    }
    if (request.url?.startsWith('/denied')) {
      response.statusCode = 401
      response.end(JSON.stringify({ error: 'invalid api key' }))
      return
    }
    response.statusCode = 404
    response.end('{}')
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  const address = server.address()
  const port = typeof address === 'object' && address ? address.port : 0
  base = `http://127.0.0.1:${port}`
})

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()))
})

beforeEach(() => {
  captured = null
})

const BASE_SETTINGS: WebSettings = {
  enabled: true,
  provider: 'tavily',
  endpoint: '',
  maxResults: 5,
  allowFetch: true,
  allowBrowser: true,
  maxCallsPerTask: 8
}

function serviceOf(web: Partial<WebSettings>, secret: string | null = 'test-key'): WebService {
  const settings = { get: () => ({ web: { ...BASE_SETTINGS, ...web } }) }
  const secrets = { get: () => secret }
  return new WebService(settings as never, secrets as never)
}

describe('联网检索归一化', () => {
  it('解析 Tavily 响应并去重、过滤非公网链接', async () => {
    const result = await serviceOf({ provider: 'tavily', endpoint: `${base}/search` }).search('测试', { limit: 5 })
    expect(result.provider).toBe('tavily')
    expect(result.results).toHaveLength(2)
    expect(result.results[0]).toMatchObject({ title: '示例文章', url: 'https://example.com/a' })
    expect(result.results[0].snippet).toBe('第一段 摘要 内容')
    expect(result.results[1]).toMatchObject({ title: 'https://example.com/b', publishedAt: '2026-11-30' })
    expect(result.elapsedMs).toBeGreaterThanOrEqual(0)
  })

  it('按服务商要求提交鉴权头与检索参数', async () => {
    await serviceOf({ provider: 'tavily', endpoint: `${base}/search` }).search('量子计算', { limit: 3, freshness: 'week' })
    expect(captured?.method).toBe('POST')
    expect(captured?.authorization).toBe('Bearer test-key')
    const payload = JSON.parse(captured?.body ?? '{}') as Record<string, unknown>
    expect(payload).toMatchObject({ query: '量子计算', max_results: 3, topic: 'news', days: 7 })
  })

  it('解析博查的嵌套响应结构', async () => {
    const result = await serviceOf({ provider: 'bocha', endpoint: `${base}/v1/web-search` }).search('融资')
    expect(result.results).toHaveLength(1)
    expect(result.results[0]).toMatchObject({
      title: '中文结果',
      url: 'https://example.cn/1',
      snippet: '更完整的摘要',
      publishedAt: '2026-11-29'
    })
    const payload = JSON.parse(captured?.body ?? '{}') as Record<string, unknown>
    expect(payload).toMatchObject({ query: '融资', freshness: 'noLimit' })
  })

  it('SearXNG 走 GET 并拼出时间范围参数', async () => {
    const result = await serviceOf({ provider: 'searxng', endpoint: `${base}/searx` }, null).search('笔记软件', {
      freshness: 'month'
    })
    expect(result.results[0]).toMatchObject({ title: '自建结果', url: 'https://example.org/x' })
    expect(captured?.method).toBe('GET')
    expect(captured?.path).toContain('format=json')
    expect(captured?.path).toContain('time_range=month')
  })

  it('解析元宝搜索的 Pages 二次序列化结构', async () => {
    const result = await serviceOf({ provider: 'yuanbao', endpoint: `${base}/SearchPro` }).search('大模型')
    expect(result.results).toHaveLength(2)
    expect(result.results[0]).toMatchObject({
      title: '元宝结果一',
      url: 'https://example.com.cn/a',
      snippet: '标准摘要',
      publishedAt: '2026-11-28'
    })
    // passage 为空时退回 content
    expect(result.results[1].snippet).toBe('只有动态摘要')
    expect(result.results[1].publishedAt).toBeNull()
  })

  it('元宝搜索按 SearchPro 契约提交参数，且不发送极速版不支持的 Cnt/Mode', async () => {
    await serviceOf({ provider: 'yuanbao', endpoint: `${base}/SearchPro` }).search('货币政策', { freshness: 'month' })
    expect(captured?.authorization).toBe('Bearer test-key')
    const payload = JSON.parse(captured?.body ?? '{}') as Record<string, unknown>
    expect(payload).toMatchObject({ Action: 'SearchPro', Version: '2025-05-08', Query: '货币政策', Freshness: 'm1' })
    expect(payload.Cnt).toBeUndefined()
    expect(payload.Mode).toBeUndefined()
  })

  it('元宝搜索的业务错误不会被当成空结果', async () => {
    await expect(
      serviceOf({ provider: 'yuanbao', endpoint: `${base}/yuanbao-denied` }).search('测试')
    ).rejects.toThrowError(/ResourceNotFound/)
  })
})

describe('联网检索的前置校验', () => {
  it('未开启联网时拒绝检索', async () => {
    await expect(serviceOf({ enabled: false }).search('测试')).rejects.toThrowError(/联网未开启/)
  })

  it('缺少密钥时提示补全配置', async () => {
    await expect(serviceOf({ provider: 'tavily' }, null).search('测试')).rejects.toThrowError(/尚未配置搜索服务密钥/)
  })

  it('空关键词不会发出请求', async () => {
    await expect(serviceOf({ endpoint: `${base}/search` }).search('   ')).rejects.toThrowError(/不能为空/)
  })

  it('鉴权失败映射为可读错误', async () => {
    await expect(serviceOf({ provider: 'tavily', endpoint: `${base}/denied` }).search('测试')).rejects.toThrowError(
      /认证失败/
    )
  })

  it('关闭抓取后不允许抓取正文', async () => {
    await expect(serviceOf({ allowFetch: false }).fetch('https://example.com/a')).rejects.toThrowError(/已关闭网页抓取/)
  })
})
