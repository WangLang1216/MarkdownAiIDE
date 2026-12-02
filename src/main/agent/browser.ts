/**
 * 浏览器渲染层：给需要脚本执行的页面一次机会。
 *
 * 只在 fetch_url 拿不到正文时才该用它——开一个隐藏窗口比发一次 HTTP 请求贵两个数量级。
 * 窗口使用独立的内存会话（不落 Cookie、不共享登录态），关闭 Node 能力，禁用弹窗、
 * 下载与权限申请，并在网络层拦截非 http(s)、本机与内网目标。
 */

import { isIP } from 'node:net'
import { BrowserWindow, session, type Session } from 'electron'
import { AppError } from '@shared/errors'
import { assertPublicHost, isBlockedAddress, type FetchedPage } from '../references/web'
import type { SettingsStore } from '../settings/store'

const LOAD_TIMEOUT_MS = 20_000
const EXTRACT_TIMEOUT_MS = 8_000
const SETTLE_MS = 600
/** 正文少于这个长度视为没抓到内容，多半是登录墙或纯图页面。 */
const MIN_TEXT_LENGTH = 24
const MAX_TEXT_LENGTH = 400_000

const EXTRACT_SCRIPT = `(() => {
  const DROP = 'script,style,noscript,svg,iframe,form,button,canvas,template,nav,footer,header,aside,select,input,textarea';
  const root = document.querySelector('article') || document.querySelector('main') || document.body;
  if (!root) return { title: document.title || '', text: '' };
  const clone = root.cloneNode(true);
  clone.querySelectorAll(DROP).forEach((el) => el.remove());
  const raw = clone.innerText || clone.textContent || '';
  const text = raw
    .replace(/[ \\t\\u00a0]+/g, ' ')
    .split('\\n')
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .join('\\n')
    .replace(/\\n{3,}/g, '\\n\\n')
    .trim();
  return { title: (document.title || '').trim(), text };
})()`

const delay = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms))

/** 给异步步骤套一层超时，避免页面卡住整个任务。 */
function withTimeout<T>(work: Promise<T>, ms: number, message: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new AppError('PROVIDER_TIMEOUT', message)), ms)
    work.then(
      (value) => {
        clearTimeout(timer)
        resolve(value)
      },
      (error) => {
        clearTimeout(timer)
        reject(error)
      }
    )
  })
}

/** 判断主机名是否明显指向本机或内网，用于逐条拦截子资源请求。 */
function hostLooksInternal(hostname: string): boolean {
  const host = hostname.replace(/^\[|\]$/g, '').toLowerCase()
  if (!host) return true
  if (host === 'localhost' || host.endsWith('.localhost')) return true
  return isIP(host) !== 0 && isBlockedAddress(host)
}

/** 用隐藏窗口加载并提取网页正文，供 Agent 的 browse_page 工具调用。 */
export class BrowserService {
  private activeSession: Session | null = null
  /** 串行执行渲染：共用同一个会话，同时开两个窗口会互相污染 Cookie。 */
  private queue: Promise<unknown> = Promise.resolve()

  /** 注入设置服务，用来检查浏览器渲染是否被允许。 */
  constructor(private readonly settings: SettingsStore) {}

  private session(): Session {
    if (this.activeSession) return this.activeSession
    const shared = session.fromPartition('browse-ephemeral')
    shared.setPermissionRequestHandler((_contents, _permission, callback) => callback(false))
    shared.setPermissionCheckHandler(() => false)
    shared.on('will-download', (event) => event.preventDefault())
    shared.webRequest.onBeforeRequest((details, callback) => {
      let target: URL
      try {
        target = new URL(details.url)
      } catch {
        callback({ cancel: true })
        return
      }
      if (!['http:', 'https:'].includes(target.protocol) || hostLooksInternal(target.hostname)) {
        callback({ cancel: true })
        return
      }
      // 主文档额外做一次 DNS 校验，防止域名解析到内网；子资源只做字面量判断以控制开销。
      if (details.resourceType !== 'mainFrame') {
        callback({})
        return
      }
      void assertPublicHost(target).then(
        () => callback({}),
        () => callback({ cancel: true })
      )
    })
    this.activeSession = shared
    return shared
  }

  /** 打开页面并返回提取后的正文；调用方负责后续的引用登记。 */
  async render(rawUrl: string): Promise<FetchedPage> {
    const task = this.queue.then(
      () => this.renderOnce(rawUrl),
      () => this.renderOnce(rawUrl)
    )
    this.queue = task.catch(() => undefined)
    return task
  }

  private async renderOnce(rawUrl: string): Promise<FetchedPage> {
    const config = this.settings.get().web
    if (!config.enabled) {
      throw new AppError('OUT_OF_SCOPE', '联网未开启：请在「联网与搜索」设置中打开总开关。')
    }
    if (!config.allowBrowser) {
      throw new AppError('OUT_OF_SCOPE', '联网设置中已关闭浏览器渲染，只能使用普通抓取。')
    }
    const requested = rawUrl.trim()
    let url: URL
    try {
      url = new URL(requested)
    } catch {
      throw new AppError('INVALID_INPUT', '链接格式不正确。')
    }
    if (!['http:', 'https:'].includes(url.protocol)) {
      throw new AppError('SOURCE_UNREADABLE', '只支持 http/https 链接。')
    }
    if (url.username || url.password) {
      throw new AppError('SOURCE_UNREADABLE', '链接中不能包含账号密码。')
    }
    await assertPublicHost(url)

    const window = new BrowserWindow({
      show: false,
      width: 1280,
      height: 960,
      backgroundColor: '#ffffff',
      webPreferences: {
        session: this.session(),
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        nodeIntegrationInWorker: false,
        webviewTag: false,
        devTools: false,
        spellcheck: false,
        backgroundThrottling: false
      }
    })
    // 页面不能自己开新窗口；导航到非 http(s) 一律拒绝
    window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
    window.webContents.on('will-navigate', (event, target) => {
      let next: URL
      try {
        next = new URL(target)
      } catch {
        event.preventDefault()
        return
      }
      if (!['http:', 'https:'].includes(next.protocol) || hostLooksInternal(next.hostname)) {
        event.preventDefault()
      }
    })

    try {
      await withTimeout(window.loadURL(url.toString()), LOAD_TIMEOUT_MS, '页面渲染超时（20 秒）。')
      await delay(SETTLE_MS)

      let extracted = await this.extract(window)
      if (extracted.text.length < MIN_TEXT_LENGTH) {
        // 单页应用常常在 load 之后才渲染正文，再等一轮
        await delay(900)
        extracted = await this.extract(window)
      }

      const finalUrl = window.webContents.getURL() || url.toString()
      const text = extracted.text.slice(0, MAX_TEXT_LENGTH)
      if (text.length < MIN_TEXT_LENGTH) {
        throw new AppError(
          'SOURCE_UNREADABLE',
          '页面没有可提取的正文：可能需要登录，或内容全部由图片/画布渲染。'
        )
      }
      return {
        requestedUrl: requested,
        finalUrl,
        title: extracted.title || new URL(finalUrl).hostname,
        text,
        fetchedAt: new Date().toISOString(),
        contentType: 'text/html'
      }
    } catch (error) {
      if (error instanceof AppError) throw error
      const message = error instanceof Error ? error.message : String(error)
      if (/ERR_BLOCKED_BY_CLIENT/i.test(message)) {
        throw new AppError('SOURCE_UNREADABLE', '该页面试图访问被阻止的地址（本机或内网），已中止。')
      }
      throw new AppError('SOURCE_UNREADABLE', '页面加载失败，请检查链接或稍后重试。', { details: message })
    } finally {
      if (!window.isDestroyed()) window.destroy()
      // 会话是共享的，每次用完清掉站点数据，避免上一个站点的登录态影响下一次抓取
      await this.activeSession?.clearStorageData().catch(() => undefined)
    }
  }

  private async extract(window: BrowserWindow): Promise<{ title: string; text: string }> {
    const raw = (await withTimeout(
      window.webContents.executeJavaScript(EXTRACT_SCRIPT, true),
      EXTRACT_TIMEOUT_MS,
      '页面正文提取超时。'
    )) as { title?: unknown; text?: unknown } | null
    return {
      title: typeof raw?.title === 'string' ? raw.title.trim() : '',
      text: typeof raw?.text === 'string' ? raw.text.trim() : ''
    }
  }
}
