/**
 * 外部打开通道：系统「打开方式」双击、命令行参数、第二实例与 macOS open-file 共用。
 *
 * 冷启动时渲染进程还没订阅 IPC 事件，直接推送会丢；而如果只是打开不推送，
 * 渲染进程 hydrate 时会把上次会话的文稿排在前面，用户双击的文件就被顶掉了。
 * 因此这里先把文稿打开并持有快照，等渲染进程就绪后补发（打开本身是幂等的）。
 */

import { stat } from 'node:fs/promises'
import { isAbsolute, resolve } from 'node:path'
import type { DocumentSnapshot } from '@shared/types'
import type { DocumentService } from '../documents/service'

const LAUNCH_EXT = /\.(md|markdown|mdx|txt)$/i

/** 从进程参数中取出第一个真实存在的 Markdown/文本文件。 */
export async function resolveLaunchFile(argv: string[], cwd = process.cwd()): Promise<string | null> {
  for (const raw of argv.slice(1)) {
    if (!raw || raw.startsWith('-') || raw === '.') continue
    if (!LAUNCH_EXT.test(raw)) continue
    // 文件关联传入的是绝对路径；命令行里也可能是相对路径，按启动目录解析
    const candidate = isAbsolute(raw) ? raw : resolve(cwd, raw)
    const info = await stat(candidate).catch(() => null)
    if (info?.isFile()) return candidate
  }
  return null
}

/** 描述外部打开队列需要的服务与回调。 */
export interface LaunchQueueOptions {
  /** 文稿服务；冷启动早期还没装配时返回 null，队列会等待下次 flush */
  documents(): DocumentService | null
  /** 把快照交给渲染进程；返回 false 表示窗口还不能接收，快照继续留在队列里 */
  deliver(snapshot: DocumentSnapshot): boolean
  /** 打开成功后的收尾，例如刷新「上次打开」列表 */
  afterOpen?(snapshot: DocumentSnapshot): Promise<void> | void
  /** 打开失败的旁路记录，避免队列被坏路径卡死 */
  onError?(path: string, error: unknown): void
}

/** 外部打开队列：保证同一路径只开一次，并且一定送达渲染进程。 */
export interface LaunchQueue {
  /** 排队打开一个文件；重复路径会被忽略 */
  offer(path: string): void
  /** 从进程参数里解析并排队（第二实例走这条） */
  offerArgv(argv: string[]): Promise<void>
  /** 渲染进程已订阅打开事件，可以开始投递 */
  markReady(): void
  /** 服务或窗口就绪后重试队列 */
  flush(): void
}

interface QueueItem {
  path: string
  /** 已打开的快照；为 null 表示还没打开 */
  snapshot: DocumentSnapshot | null
}

/** 创建外部打开队列；调用方只需在启动参数到达和渲染进程就绪时各调用一次。 */
export function createLaunchQueue(options: LaunchQueueOptions): LaunchQueue {
  const items: QueueItem[] = []
  let pumping = false
  /** 渲染进程未订阅之前投递会被静默丢弃，先把快照留在队列里 */
  let ready = false

  async function pump(): Promise<void> {
    if (pumping) return
    pumping = true
    try {
      while (items.length) {
        const item = items[0]
        if (!item.snapshot) {
          const documents = options.documents()
          if (!documents) break
          try {
            item.snapshot = await documents.openPath(item.path, true)
            await options.afterOpen?.(item.snapshot)
          } catch (error) {
            // 打不开的路径（被删除、无权限、超出格式限制）直接丢弃，避免反复失败
            options.onError?.(item.path, error)
            items.shift()
            continue
          }
        }
        if (!ready) break
        if (!options.deliver(item.snapshot)) break
        items.shift()
      }
    } finally {
      pumping = false
    }
  }

  function offer(path: string): void {
    if (!path) return
    if (items.some((item) => item.path === path)) return
    items.push({ path, snapshot: null })
    void pump()
  }

  return {
    offer,
    async offerArgv(argv: string[]): Promise<void> {
      const file = await resolveLaunchFile(argv)
      if (file) offer(file)
    },
    markReady(): void {
      ready = true
      void pump()
    },
    flush(): void {
      void pump()
    }
  }
}
