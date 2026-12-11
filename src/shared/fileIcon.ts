/**
 * Markdown 文稿图标：只决定资源管理器里 .md / .markdown 文件显示哪张图标，
 * 与应用自身图标（白底 A）完全分开，默认也不用应用图标。
 * 图标源文件在 resources/md-icons/*.svg，打包成多尺寸 .ico 由 scripts/generate-md-icons.cjs 生成。
 */

/** 一款可选的文稿图标；id 同时是资源文件名（`<id>.ico`）。 */
export interface MdFileIconOption {
  /** 稳定标识，写入设置并映射到 resources/md-icons/<id>.ico */
  id: string
  /** 界面上显示的名字 */
  name: string
  /** 一句话说明这款图标的取舍，帮助用户挑选 */
  hint: string
}

/** 设置里可选的文稿图标，顺序即展示顺序。 */
export const MD_FILE_ICONS: MdFileIconOption[] = [
  {
    id: 'page-markdown',
    name: '折角文稿',
    hint: '折角纸 + M↓，最像 Markdown 本身，默认使用'
  },
  {
    id: 'page-lines',
    name: '三行文稿',
    hint: '纸张 + 三行正文，任务栏和列表里最小尺寸也最清楚'
  },
  {
    id: 'page-heading',
    name: '标题文稿',
    hint: '纸张 + # 标题符，笔记和技术文档一眼可分'
  },
  {
    id: 'badge-m',
    name: '墨绿徽章',
    hint: '深色圆角底 + 白色 M↓，深色壁纸下更醒目'
  },
  {
    id: 'page-outline',
    name: '线性文稿',
    hint: '细描边纸张 + 绿色 M↓，最轻的一款'
  }
]

/** 默认文稿图标：与软件图标（白底 A）刻意不同。 */
export const DEFAULT_MD_FILE_ICON = 'page-markdown'

/** 判断一个值是不是已登记的文稿图标 id，用于设置读取时收敛外部输入。 */
export function isMdFileIconId(value: unknown): value is string {
  return typeof value === 'string' && MD_FILE_ICONS.some((option) => option.id === value)
}
