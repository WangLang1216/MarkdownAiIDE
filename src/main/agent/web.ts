/**
 * 联网服务：检索公开网页、抓取网页正文。
 * 只有用户在设置里显式开启后才可用；所有出站请求都复用 references/web 的地址校验、
 * 重定向上限与体积限制，不携带 Cookie 或站点登录凭据，也不执行页面脚本。
 */

import { isIP } from 'node:net'
import { fetch as httpFetch } from 'undici'
import { AppError } from '@shared/errors'
import type {
  WebFreshness,
  WebSearchHit,
  WebSearchProvider,
  WebSearchResponse,
  WebSettings,
  WebStatusView
} from '@shared/types'
import { fetchPage, isBlockedAddress, type FetchedPage } from '../references/web'
import type { SettingsStore } from '../settings/store'
import type { SecretService } from '../secrets/service'

/** 搜索密钥在凭据服务中的引用名，与模型 Provider 的密钥互不复用。 */
export const WEB_SECRET_REF = 'web:search'

const SEARCH_TIMEOUT_MS = 15_000
const MAX_JSON_BYTES = 512 * 1024
const SNIPPET_LIMIT = 400

const DEFAULT_ENDPOINTS: Record<WebSearchProvider, string> = {
  tavily: 'https://api.tavily.com/search',
  bocha: 'https://api.bochaai.com/v1/web-search',
  searxng: '',
  yuanbao: 'https://api.wsa.cloud.tencent.com/SearchPro'
}

const FRESHNESS_DAYS: Record<Exclude<WebFreshness, 'any'>, number> = {
  day: 1,
  week: 7,
  month: 30,
  year: 365
}

const BOCHA_FRESHNESS: Record<WebFreshness, string> = {
  any: 'noLimit',
  day: 'oneDay',
  week: 'oneWeek',
  month: 'oneMonth',
  year: 'oneYear'
}

const SEARX_TIME_RANGE: Record<Exclude<WebFreshness, 'any'>, string> = {
  day: 'day',
  week: 'week',
  month: 'month',
  year: 'year'
}

/** 元宝搜索的时效语法是 d[N]/m[N]/y[N]，不接受枚举词。 */
const YUANBAO_FRESHNESS: Record<Exclude<WebFreshness, 'any'>, string> = {
  day: 'd1',
  week: 'd7',
  month: 'm1',
  year: 'y1'
}

/** 把未知值收窄为普通对象，避免直接对响应做索引访问。 */
function recordOf(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {}
}

function listOf(value: unknown): unknown[] {
  return Array.isArray(value) ? value : []
}

function textOf(value: unknown): string {
  return typeof value === 'string' ? value.trim() : ''
}

function compact(value: string, limit = SNIPPET_LIMIT): string {
  const normalized = value.replace(/\s+/g, ' ').trim()
  return normalized.length > limit ? `${normalized.slice(0, limit)}…` : normalized
}

/** 判断检索结果是否可以交给模型；本机与内网链接一律丢弃。 */
function isPublicResultUrl(raw: string): boolean {
  let url: URL
  try {
    url = new URL(raw)
  } catch {
    return false
  }
  if (!['http:', 'https:'].includes(url.protocol)) return false
  const host = url.hostname.replace(/^\[|\]$/g, '')
  if (!host) return false
  if (host === 'localhost' || host.endsWith('.localhost')) return false
  return !(isIP(host) && isBlockedAddress(host))
}

function hitsOf(items: unknown[], map: (item: Record<string, unknown>) => WebSearchHit | null): WebSearchHit[] {
  const seen = new Set<string>()
  const hits: WebSearchHit[] = []
  for (const raw of items) {
    const hit = map(recordOf(raw))
    if (!hit || !hit.url || !isPublicResultUrl(hit.url)) continue
    const key = hit.url.replace(/#.*$/, '')
    if (seen.has(key)) continue
    seen.add(key)
    hits.push({ ...hit, url: key })
  }
  return hits
}

function mapHttpError(status: number, provider: WebSearchProvider): AppError {
  if (status === 401 || status === 403) {
    return new AppError('PROVIDER_AUTH', '搜索服务认证失败，请在联网设置里检查密钥。')
  }
  if (status === 429) {
    return new AppError('PROVIDER_RATE_LIMIT', '搜索服务限流，请稍后重试。', { retryable: true })
  }
  if (status >= 500) {
    return new AppError('PROVIDER_ERROR', '搜索服务暂时不可用，请稍后重试。', { retryable: true })
  }
  return new AppError('PROVIDER_ERROR', `搜索服务返回 ${status}（${provider}）。`)
}

/** 读取受限长度的响应正文，避免异常服务端推送超大内容。 */
async function readLimited(response: Awaited<ReturnType<typeof httpFetch>>): Promise<string> {
  const reader = response.body?.getReader()
  if (!reader) return ''
  const decoder = new TextDecoder('utf-8')
  let received = 0
  let text = ''
  while (true) {
    const { done, value } = await reader.read()
    if (done) break
    received += value.byteLength
    if (received > MAX_JSON_BYTES) {
      await reader.cancel().catch(() => undefined)
      throw new AppError('PROVIDER_ERROR', '搜索服务返回内容过大，已中止。')
    }
    text += decoder.decode(value, { stream: true })
  }
  return text
}

/**
 * 校验目标地址后发起一次 JSON 请求。
 *
 * 与网页抓取不同，搜索地址来自用户在设置里填写的固定配置，模型只能提供关键词、
 * 无法指定请求目标，因此允许 self-hosted SearXNG 常见的本机与局域网地址；
 * 由模型给出的 URL 一律走 fetchPage 的公网校验。
 */
async function requestJson(
  target: string,
  init: { method: 'GET' | 'POST'; headers: Record<string, string>; body?: string; provider: WebSearchProvider }
): Promise<unknown> {
  let url: URL
  try {
    url = new URL(target)
  } catch {
    throw new AppError('INVALID_INPUT', '搜索服务地址不是合法链接。')
  }
  if (!['http:', 'https:'].includes(url.protocol)) {
    throw new AppError('INVALID_INPUT', '搜索服务地址需要以 http:// 或 https:// 开头。')
  }
  if (url.username || url.password) {
    throw new AppError('INVALID_INPUT', '搜索服务地址不能包含账号密码。')
  }

  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), SEARCH_TIMEOUT_MS)
  try {
    const response = await httpFetch(url, {
      method: init.method,
      headers: init.headers,
      body: init.body,
      signal: controller.signal
    })
    if (!response.ok) {
      await readLimited(response).catch(() => '')
      throw mapHttpError(response.status, init.provider)
    }
    const text = await readLimited(response)
    try {
      return JSON.parse(text) as unknown
    } catch {
      throw new AppError('PROVIDER_ERROR', '搜索服务返回的不是 JSON，请检查服务地址。')
    }
  } catch (error) {
    if (error instanceof AppError) throw error
    if ((error as Error).name === 'AbortError') {
      throw new AppError('PROVIDER_TIMEOUT', '搜索请求超时，请检查网络或稍后重试。')
    }
    throw new AppError('PROVIDER_ERROR', '联网检索失败，请检查网络连接。', {
      details: error instanceof Error ? error.message : String(error)
    })
  } finally {
    clearTimeout(timer)
  }
}

/** 负责按用户配置调用搜索服务并抓取网页正文。 */
export class WebService {
  /** 注入设置与凭据服务，检索时不缓存配置以便改动立即生效。 */
  constructor(
    private readonly settings: SettingsStore,
    private readonly secrets: SecretService
  ) {}

  private config(): WebSettings {
    return this.settings.get().web
  }

  private secret(): string {
    return this.secrets.get(WEB_SECRET_REF)?.trim() ?? ''
  }

  private endpointOf(config: WebSettings): string {
    const custom = config.endpoint.trim()
    if (custom) {
      if (config.provider === 'searxng') return custom.replace(/\/+$/, '')
      return custom
    }
    return DEFAULT_ENDPOINTS[config.provider]
  }

  /** 汇总当前联网配置，供界面显示状态与是否可测试。 */
  status(): WebStatusView {
    const config = this.config()
    const hasSecret = Boolean(this.secret())
    const endpoint = this.endpointOf(config)
    const credentialReady = config.provider === 'searxng' ? Boolean(endpoint) : hasSecret
    return {
      enabled: config.enabled,
      provider: config.provider,
      hasSecret,
      endpoint,
      allowFetch: config.allowFetch,
      allowBrowser: config.allowBrowser,
      ready: config.enabled && credentialReady
    }
  }

  private assertEnabled(): WebSettings {
    const config = this.config()
    if (!config.enabled) {
      throw new AppError('OUT_OF_SCOPE', '联网未开启：请在「联网与搜索」设置中打开总开关。')
    }
    return config
  }

  private async tavily(config: WebSettings, query: string, limit: number, freshness: WebFreshness): Promise<WebSearchHit[]> {
    const payload: Record<string, unknown> = {
      query,
      max_results: limit,
      search_depth: 'basic',
      include_answer: false,
      include_raw_content: false,
      topic: freshness === 'any' ? 'general' : 'news'
    }
    if (freshness !== 'any') payload.days = FRESHNESS_DAYS[freshness]
    const data = recordOf(
      await requestJson(this.endpointOf(config), {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          authorization: `Bearer ${this.secret()}`
        },
        body: JSON.stringify(payload),
        provider: 'tavily'
      })
    )
    return hitsOf(listOf(data.results), (item) => ({
      title: compact(textOf(item.title) || textOf(item.url), 160),
      url: textOf(item.url),
      snippet: compact(textOf(item.content)),
      publishedAt: textOf(item.published_date) || null
    }))
  }

  private async bocha(config: WebSettings, query: string, limit: number, freshness: WebFreshness): Promise<WebSearchHit[]> {
    const data = recordOf(
      await requestJson(this.endpointOf(config), {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          authorization: `Bearer ${this.secret()}`
        },
        body: JSON.stringify({
          query,
          summary: true,
          count: limit,
          freshness: BOCHA_FRESHNESS[freshness]
        }),
        provider: 'bocha'
      })
    )
    if (typeof data.code === 'number' && data.code !== 200) {
      throw new AppError('PROVIDER_ERROR', `博查搜索返回错误：${textOf(data.msg) || data.code}`)
    }
    const pages = recordOf(recordOf(data.data).webPages)
    return hitsOf(listOf(pages.value), (item) => ({
      title: compact(textOf(item.name) || textOf(item.url), 160),
      url: textOf(item.url),
      snippet: compact(textOf(item.summary) || textOf(item.snippet)),
      publishedAt: textOf(item.datePublished) || null
    }))
  }

  private async searxng(config: WebSettings, query: string, _limit: number, freshness: WebFreshness): Promise<WebSearchHit[]> {
    const base = this.endpointOf(config)
    if (!base) throw new AppError('PROVIDER_NOT_CONFIGURED', '请先填写 SearXNG 实例地址。')
    const url = new URL(`${base}/search`)
    url.searchParams.set('q', query)
    url.searchParams.set('format', 'json')
    url.searchParams.set('safesearch', '1')
    if (freshness !== 'any') url.searchParams.set('time_range', SEARX_TIME_RANGE[freshness])
    const data = recordOf(
      await requestJson(url.toString(), {
        method: 'GET',
        headers: { accept: 'application/json' },
        provider: 'searxng'
      })
    )
    return hitsOf(listOf(data.results), (item) => ({
      title: compact(textOf(item.title) || textOf(item.url), 160),
      url: textOf(item.url),
      snippet: compact(textOf(item.content)),
      publishedAt: textOf(item.publishedDate) || null
    }))
  }

  /**
   * 元宝搜索：Pages 是「元素本身为 JSON 字符串」的数组，需要再解析一次。
   * 不传 Mode / Cnt —— 极速版不支持这两个参数，传了会直接报 InvalidParameter，
   * 条数改在本地裁剪。
   */
  private async yuanbao(config: WebSettings, query: string, _limit: number, freshness: WebFreshness): Promise<WebSearchHit[]> {
    const body: Record<string, unknown> = {
      Action: 'SearchPro',
      Version: '2025-05-08',
      Query: query
    }
    if (freshness !== 'any') body.Freshness = YUANBAO_FRESHNESS[freshness]
    const root = recordOf(
      await requestJson(this.endpointOf(config), {
        method: 'POST',
        headers: {
          'content-type': 'application/json; charset=utf-8',
          authorization: `Bearer ${this.secret()}`
        },
        body: JSON.stringify(body),
        provider: 'yuanbao'
      })
    )
    // 标准云 API 会把结果包在 Response 里；直连 API Key 端点同样返回 Response。
    const payload = root.Response ? recordOf(root.Response) : root
    const error = recordOf(payload.Error)
    const errorCode = textOf(error.Code)
    if (errorCode) {
      const message = `元宝搜索返回 ${errorCode}：${textOf(error.Message) || '未知错误'}`
      throw errorCode === 'RequestLimitExceeded'
        ? new AppError('PROVIDER_RATE_LIMIT', message, { retryable: true })
        : new AppError('PROVIDER_ERROR', message)
    }
    const pages = listOf(payload.Pages)
      .map((item) => {
        if (typeof item !== 'string') return item
        try {
          return JSON.parse(item) as unknown
        } catch {
          return null
        }
      })
      .filter((item) => Boolean(item))
    return hitsOf(pages, (item) => ({
      title: compact(textOf(item.title) || textOf(item.url), 160),
      url: textOf(item.url),
      snippet: compact(textOf(item.passage) || textOf(item.content)),
      // 元宝返回 "2025/02/26 09:37:00"，只保留日期部分并统一分隔符
      publishedAt: textOf(item.date).split(' ')[0].replace(/\//g, '-') || null
    }))
  }

  /** 按当前配置检索公网内容，返回去重并归一化后的结果。 */
  async search(
    query: string,
    options: { limit?: number; freshness?: WebFreshness } = {}
  ): Promise<WebSearchResponse> {
    const config = this.assertEnabled()
    const trimmed = query.trim()
    if (!trimmed) throw new AppError('INVALID_INPUT', '搜索关键词不能为空。')
    if (config.provider !== 'searxng' && !this.secret()) {
      throw new AppError('PROVIDER_NOT_CONFIGURED', '尚未配置搜索服务密钥，请在「联网与搜索」中填写。')
    }
    const limit = Math.max(1, Math.min(options.limit ?? config.maxResults, 10))
    const freshness = options.freshness ?? 'any'
    const startedAt = Date.now()

    const results =
      config.provider === 'bocha'
        ? await this.bocha(config, trimmed, limit, freshness)
        : config.provider === 'searxng'
          ? await this.searxng(config, trimmed, limit, freshness)
          : config.provider === 'yuanbao'
            ? await this.yuanbao(config, trimmed, limit, freshness)
            : await this.tavily(config, trimmed, limit, freshness)

    if (!results.length) {
      throw new AppError('SOURCE_UNREADABLE', '没有检索到结果，请更换关键词或时间范围。')
    }
    return {
      provider: config.provider,
      query: trimmed,
      results: results.slice(0, limit),
      answer: null,
      elapsedMs: Date.now() - startedAt
    }
  }

  /** 抓取单个公开网页正文，沿用参考材料读取的安全策略。 */
  async fetch(url: string): Promise<FetchedPage> {
    const config = this.assertEnabled()
    if (!config.allowFetch) {
      throw new AppError('OUT_OF_SCOPE', '联网设置中已关闭网页抓取，只能使用搜索摘要。')
    }
    return fetchPage(url)
  }
}
