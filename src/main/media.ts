/**
 * 文稿图片解析：把 mdres:// 地址安全地映射到工作区或文档目录内的真实文件。
 * 允许相对路径与 ../，但真实路径必须仍在授权根目录内。
 */

import { readFile, realpath, stat } from 'node:fs/promises'
import { dirname, extname, resolve } from 'node:path'
import { nativeImage, net, protocol, type NativeImage } from 'electron'
import { AppError } from '@shared/errors'
import { collectImageRefs } from '@shared/markdown/images'
import type { DocumentService } from './documents/service'
import type { WorkspaceService } from './workspace/service'
import { isPathInside } from './utils/fs'

const MIME: Record<string, string> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.gif': 'image/gif',
  '.webp': 'image/webp',
  '.svg': 'image/svg+xml',
  '.bmp': 'image/bmp',
  '.avif': 'image/avif'
}

/** 在 Electron 就绪前注册文稿与主题资源协议的权限属性。 */
export function registerMediaScheme(): void {
  protocol.registerSchemesAsPrivileged([
    { scheme: 'mdres', privileges: { standard: true, secure: true, supportFetchAPI: true, stream: true } },
    { scheme: 'mdtheme', privileges: { standard: true, secure: true, supportFetchAPI: true, stream: true } }
  ])
}

/** 为文稿图片提供协议解析和导出内嵌入口，使渲染进程无需直接访问磁盘。 */
export class MediaService {
  /** 注入文稿和工作区服务，用于确定图片路径解析的边界。 */
  constructor(
    private readonly documents: DocumentService,
    private readonly workspace: WorkspaceService
  ) {}

  /** 注册 mdres 与 mdtheme 协议处理器 */
  registerProtocols(themeDir: () => string): void {
    protocol.handle('mdres', async (request) => {
      try {
        const url = new URL(request.url)
        const documentId = url.hostname
        const relativePath = decodeURIComponent(url.pathname.replace(/^\/+/, ''))
        const abs = await this.resolveForDocument(documentId, relativePath)
        const data = await readFile(abs)
        return new Response(data, {
          headers: {
            'content-type': MIME[extname(abs).toLowerCase()] ?? 'application/octet-stream',
            'cache-control': 'no-cache'
          }
        })
      } catch {
        return new Response('Not found', { status: 404 })
      }
    })

    protocol.handle('mdtheme', async (request) => {
      try {
        const url = new URL(request.url)
        const themeId = url.hostname
        if (!/^theme_[a-z0-9]+$/i.test(themeId)) return new Response('Forbidden', { status: 403 })
        const root = themeDir()
        const abs = resolve(root, themeId, decodeURIComponent(url.pathname.replace(/^\/+/, '')))
        if (!isPathInside(resolve(root, themeId), abs)) return new Response('Forbidden', { status: 403 })
        const data = await readFile(abs)
        return new Response(data, {
          headers: { 'content-type': MIME[extname(abs).toLowerCase()] ?? 'application/octet-stream' }
        })
      } catch {
        return new Response('Not found', { status: 404 })
      }
    })
  }

  /** 把文稿中的图片引用解析为主进程可读取的资源位置。 */
  async resolveForDocument(documentId: string, relativePath: string): Promise<string> {
    const session = this.documents.getSession(documentId)
    if (!session.absPath) throw new AppError('FILE_NOT_FOUND', '文档尚未保存，无法解析相对图片。')
    const docDir = dirname(session.absPath)
    // 文稿可能位于任意一个工作目录，按它所属的目录判断授权范围
    const owner = this.workspace.findRoot(session.absPath)
    const root = owner ? owner.rootPath : docDir
    const target = resolve(docDir, relativePath)
    if (!isPathInside(root, target)) throw new AppError('OUT_OF_SCOPE', '图片路径超出授权目录。')
    const real = await realpath(target).catch(() => null)
    if (!real) throw new AppError('FILE_NOT_FOUND', '图片不存在。')
    const realRoot = await realpath(root).catch(() => root)
    if (!isPathInside(realRoot, real)) throw new AppError('OUT_OF_SCOPE', '图片路径超出授权目录。')
    if (!MIME[extname(real).toLowerCase()]) throw new AppError('INVALID_INPUT', '不支持的图片类型。')
    return real
  }

  async documentVisionImages(documentId: string, markdown: string, limit: number): Promise<string[]> {
    const images: string[] = []
    let budget = 8 * 1024 * 1024
    for (const ref of collectImageRefs(markdown).slice(0, 24)) {
      if (images.length >= limit) break
      try {
        const path = await this.resolveForDocument(documentId, decodeURIComponent(ref.replace(/^<|>$/g, '')))
        if ((await stat(path)).size > 12 * 1024 * 1024) continue
        const mime = MIME[extname(path).toLowerCase()]
        const bytes = await readFile(path)
        const nativeFormat = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'].includes(mime)
        if (nativeFormat && bytes.length <= Math.min(budget, 2 * 1024 * 1024)) {
          images.push('data:' + mime + ';base64,' + bytes.toString('base64'))
          budget -= bytes.length
          continue
        }
        const image = nativeImage.createFromBuffer(bytes)
        if (image.isEmpty()) continue
        const size = image.getSize()
        const dimensions = size.width >= size.height
          ? { width: Math.min(1600, size.width) }
          : { height: Math.min(1600, size.height) }
        const resized = image.resize(dimensions).toJPEG(88)
        if (resized.length > budget) continue
        images.push('data:image/jpeg;base64,' + resized.toString('base64'))
        budget -= resized.length
      } catch {
        // 无法读取的文稿图片不影响任务继续。
      }
    }
    return images
  }

  /**
   * 把正文或预览里的图片地址读成原生图片，供「复制图片」写入系统剪贴板。
   * data: 直接解析；mdres:// 走文稿授权目录读取；http(s) 由主进程代为抓取。
   */
  async imageForClipboard(src: string): Promise<NativeImage> {
    const value = src.trim()
    if (/^data:image\//i.test(value)) {
      const image = nativeImage.createFromDataURL(value)
      if (image.isEmpty()) throw new AppError('INVALID_INPUT', '图片数据无法解析。')
      return image
    }
    if (value.startsWith('mdres://')) {
      const url = new URL(value)
      const relativePath = decodeURIComponent(url.pathname.replace(/^\/+/, ''))
      const abs = await this.resolveForDocument(url.hostname, relativePath)
      const image = nativeImage.createFromBuffer(await readFile(abs))
      if (image.isEmpty()) throw new AppError('INVALID_INPUT', '图片格式不受支持。')
      return image
    }
    if (/^https?:\/\//i.test(value)) {
      const response = await net.fetch(value).catch(() => null)
      if (!response?.ok) throw new AppError('FILE_NOT_FOUND', '远程图片读取失败。')
      const image = nativeImage.createFromBuffer(Buffer.from(await response.arrayBuffer()))
      if (image.isEmpty()) throw new AppError('INVALID_INPUT', '图片格式不受支持。')
      return image
    }
    throw new AppError('INVALID_INPUT', '暂不支持复制这种图片地址。')
  }

  /** 导出 HTML 前把本地图片内联为 data URL，保证文件可离线打开 */
  async inlineImages(documentId: string, urls: string[]): Promise<Record<string, string>> {
    const result: Record<string, string> = {}
    for (const url of urls.slice(0, 60)) {
      try {
        if (!url.startsWith('mdres://')) continue
        const parsed = new URL(url)
        const relativePath = decodeURIComponent(parsed.pathname.replace(/^\/+/, ''))
        const abs = await this.resolveForDocument(documentId, relativePath)
        const data = await readFile(abs)
        result[url] = `data:${MIME[extname(abs).toLowerCase()]};base64,${data.toString('base64')}`
      } catch {
        // 单张图片失败不影响整体导出
      }
    }
    return result
  }
}
