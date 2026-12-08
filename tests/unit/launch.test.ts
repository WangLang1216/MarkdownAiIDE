import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'
import { createLaunchQueue, resolveLaunchFile } from '../../src/main/app/launch'
import type { DocumentService } from '../../src/main/documents/service'
import type { DocumentSnapshot } from '@shared/types'

let dir = ''

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), 'moye-launch-'))
  await writeFile(join(dir, '笔记.md'), '# 笔记\n', 'utf8')
  await writeFile(join(dir, '草稿.mdx'), '# 草稿\n', 'utf8')
  await writeFile(join(dir, 'readme.txt'), 'plain\n', 'utf8')
  await writeFile(join(dir, 'cover.png'), 'png', 'utf8')
})

afterAll(async () => {
  await rm(dir, { recursive: true, force: true })
})

/** 只实现队列用到的 openPath，其余能力不参与测试 */
function fakeDocuments(openPath: (path: string) => Promise<DocumentSnapshot>): DocumentService {
  return { openPath } as unknown as DocumentService
}

function snapshotFor(path: string): DocumentSnapshot {
  return { documentId: `doc:${path}`, title: path, text: '', dirty: false } as unknown as DocumentSnapshot
}

describe('resolveLaunchFile', () => {
  it('取出绝对路径的 Markdown 文稿', async () => {
    const file = join(dir, '笔记.md')
    expect(await resolveLaunchFile(['C:\\App\\小彭友.exe', file])).toBe(file)
  })

  it('忽略开关参数与不可打开的类型', async () => {
    expect(await resolveLaunchFile(['app.exe', '--inspect', '--no-sandbox'])).toBeNull()
    expect(await resolveLaunchFile(['app.exe', join(dir, 'cover.png')])).toBeNull()
  })

  it('跳过不存在的文件，继续找下一个参数', async () => {
    const file = join(dir, 'readme.txt')
    expect(await resolveLaunchFile(['app.exe', join(dir, '已删除.md'), file])).toBe(file)
  })

  it('相对路径按启动目录解析', async () => {
    expect(await resolveLaunchFile(['app.exe', '笔记.md'], dir)).toBe(join(dir, '笔记.md'))
  })

  it('支持 mdx 后缀', async () => {
    expect(await resolveLaunchFile(['app.exe', join(dir, '草稿.mdx')])).toBe(join(dir, '草稿.mdx'))
  })

  it('没有文稿参数时返回 null', async () => {
    expect(await resolveLaunchFile(['app.exe', '.'])).toBeNull()
    expect(await resolveLaunchFile([])).toBeNull()
  })
})

describe('createLaunchQueue', () => {
  it('渲染进程未就绪时先打开，就绪后再投递', async () => {
    const opened: string[] = []
    const delivered: DocumentSnapshot[] = []
    const queue = createLaunchQueue({
      documents: () =>
        fakeDocuments(async (path) => {
          opened.push(path)
          return snapshotFor(path)
        }),
      deliver: (snapshot) => {
        delivered.push(snapshot)
        return true
      }
    })

    queue.offer('/docs/桌面双击.md')
    await vi.waitFor(() => expect(opened).toEqual(['/docs/桌面双击.md']))
    // 未调用 markReady，快照必须留在队列里等
    expect(delivered).toHaveLength(0)

    queue.markReady()
    await vi.waitFor(() => expect(delivered).toHaveLength(1))
    expect(delivered[0].documentId).toBe('doc:/docs/桌面双击.md')
  })

  it('文稿服务尚未装配时等待 flush 再打开', async () => {
    let service: DocumentService | null = null
    const opened: string[] = []
    const queue = createLaunchQueue({
      documents: () => service,
      deliver: () => true
    })
    queue.offer('/docs/第二实例.md')
    queue.markReady()
    await Promise.resolve()
    expect(opened).toHaveLength(0)

    service = fakeDocuments(async (path) => {
      opened.push(path)
      return snapshotFor(path)
    })
    queue.flush()
    await vi.waitFor(() => expect(opened).toEqual(['/docs/第二实例.md']))
  })

  it('同一路径重复到达只打开一次', async () => {
    const opened: string[] = []
    const delivered: DocumentSnapshot[] = []
    const queue = createLaunchQueue({
      documents: () =>
        fakeDocuments(async (path) => {
          opened.push(path)
          return snapshotFor(path)
        }),
      deliver: (snapshot) => {
        delivered.push(snapshot)
        return true
      }
    })
    queue.markReady()
    queue.offer('/docs/同一篇.md')
    queue.offer('/docs/同一篇.md')
    await vi.waitFor(() => expect(delivered).toHaveLength(1))
    expect(opened).toEqual(['/docs/同一篇.md'])
  })

  it('打不开的路径不会卡住后面的文稿', async () => {
    const errors: string[] = []
    const delivered: DocumentSnapshot[] = []
    const queue = createLaunchQueue({
      documents: () =>
        fakeDocuments(async (path) => {
          if (path.endsWith('损坏.md')) throw new Error('读取失败')
          return snapshotFor(path)
        }),
      deliver: (snapshot) => {
        delivered.push(snapshot)
        return true
      },
      onError: (path) => errors.push(path)
    })
    queue.markReady()
    queue.offer('/docs/损坏.md')
    queue.offer('/docs/正常.md')

    await vi.waitFor(() => expect(delivered).toHaveLength(1))
    expect(errors).toEqual(['/docs/损坏.md'])
    expect(delivered[0].documentId).toBe('doc:/docs/正常.md')
  })

  it('投递失败时保留快照，下一轮重试', async () => {
    let attempts = 0
    const delivered: DocumentSnapshot[] = []
    const queue = createLaunchQueue({
      documents: () => fakeDocuments(async (path) => snapshotFor(path)),
      deliver: (snapshot) => {
        attempts += 1
        if (attempts === 1) return false
        delivered.push(snapshot)
        return true
      }
    })
    queue.markReady()
    queue.offer('/docs/重试.md')
    await vi.waitFor(() => expect(attempts).toBe(1))
    expect(delivered).toHaveLength(0)

    queue.flush()
    await vi.waitFor(() => expect(delivered).toHaveLength(1))
  })
})
